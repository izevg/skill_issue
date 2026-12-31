use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener},
    num::NonZeroU32,
    path::Path,
    thread,
};

use serde_json::json;
use skill_issue_adapters::config::CentralConfig;
use skill_issue_application::{
    ports::ScorerChunkResult, scoring::key_builder::encode_choice_wire_body,
};
use skill_issue_domain::governor::CachedObservation;

use super::super::test_support::{TestResult, candidate, error_code, require};
use super::*;

#[test]
fn an_online_case_rejects_a_paired_stub_by_itself() {
    // Arrange
    let row = json!({"scorer_stub":{"mode":"parity_pair"},"events":[]});

    // Act
    let code = error_code(validate_online_case(&row));

    // Assert
    assert_eq!(code, "INVALID_ARGS");
}

#[test]
fn an_online_case_rejects_a_fixture_ranker_by_itself() {
    // Arrange
    let row = json!({"runtime_config":{"retrieval_fixture_boundary":"fts"},"events":[]});

    // Act
    let code = error_code(validate_online_case(&row));

    // Assert
    assert_eq!(code, "INVALID_ARGS");
}

#[test]
fn an_online_case_rejects_a_literal_wire_request_by_itself() {
    // Arrange
    let row = json!({"events":[{"type":"hook_event","payload":{"input_request_body":{}}}]});

    // Act
    let code = error_code(validate_online_case(&row));

    // Assert
    assert_eq!(code, "INVALID_ARGS");
}

#[test]
fn a_case_without_hook_events_needs_no_turn_budget() -> TestResult {
    // Arrange
    let row = json!({"skill_catalog":[{}],"events":[]});
    let cap = PostLimit::AtMost(NonZeroU32::MIN);

    // Act
    let posts = require(planned_case_posts(&row, ReplayMode::BaselineSearch, 8, cap))?;

    // Assert
    assert_eq!(posts, 0);
    Ok(())
}

#[test]
fn the_session_post_cap_allows_the_exact_preflight_estimate() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let mut global = CentralConfig::new(dir.path().join("config.toml")).load_global_config()?;
    global.invocation.max_posts_per_turn = PostLimit::Unlimited;
    global.invocation.max_posts_per_session =
        PostLimit::AtMost(NonZeroU32::new(2).ok_or("A single skill requires two POST slots")?);
    let rows = [json!({"skill_catalog":[{}],"events":[{"type":"hook_event"}]})];

    // Act
    let result = check_session_budget(&global, &rows, ReplayMode::BaselineSearch);

    // Assert
    assert_eq!(error_code(result), Value::Null);
    Ok(())
}

#[test]
fn admission_skip_reasons_preserve_the_public_diagnosis() -> TestResult {
    // Arrange
    let reasons = [
        SkipReason::AuthFailed,
        SkipReason::DeadlineExpired,
        SkipReason::DurableUnavailable,
        SkipReason::PreflightDenied,
    ];

    // Act
    let labels = require(
        reasons
            .map(skip_reason)
            .into_iter()
            .collect::<Result<Vec<_>, _>>(),
    )?;

    // Assert
    assert_eq!(
        labels,
        [
            Some("auth"),
            Some("timeout"),
            Some("store_unavailable"),
            Some("preflight_denied")
        ]
    );
    Ok(())
}

#[test]
fn attempted_posts_accumulate_tokens_and_elapsed_milliseconds() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let scorer = scorer(dir.path(), "http://127.0.0.1:1/v1/systemone")?;
    let wire = ScorerWireOutcome::Timeout;

    // Act
    scorer.record("noul", &[], "abcde", &wire, Duration::from_micros(2_500));
    scorer.record(
        "choice",
        &[],
        "123456789",
        &wire,
        Duration::from_micros(4_750),
    );
    let trace = scorer.trace();

    // Assert
    assert_eq!(trace.tokens, 5);
    assert_eq!(trace.latency, 7.25);
    Ok(())
}

#[test]
fn score_recording_resolves_the_observation_handle_to_the_right_skill() -> TestResult {
    // Arrange
    let candidates = [candidate(1, "unscored"), candidate(2, "scored")];
    let observations = [CachedObservation {
        handle: 2,
        group_id: 0,
        none_bps: None,
        score_bps: 7900,
    }];
    let mut trace = Trace::default();

    // Act
    record_scores(&mut trace, &candidates, &observations);
    let names = trace.scores.keys().map(String::as_str).collect::<Vec<_>>();
    let score = trace
        .scores
        .get("scored")
        .ok_or("Missing scored candidate")?
        .raw;

    // Assert
    assert_eq!(names, ["scored"]);
    assert_eq!(score, Probability::from_bps(7900));
    Ok(())
}

#[test]
fn a_choice_dispatch_decodes_the_group_observation() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let address = listener.local_addr()?;
    let scorer = scorer(dir.path(), &format!("http://{address}/v1/systemone"))?;
    let candidates = [candidate(0, "scored")];
    let body = encode_choice_wire_body("fixture-v1", "review code", &candidates);
    let body_len = body.len();
    let server = thread::spawn(move || answer_choice(listener, body_len));

    // Act
    scorer.begin();
    let wire = scorer.send("choice", &candidates, 7, &body);
    server
        .join()
        .map_err(|_| "Choice fixture server panicked")??;

    // Assert
    assert_eq!(
        wire,
        ScorerWireOutcome::Scores(ScorerChunkResult {
            observations: vec![CachedObservation {
                handle: 0,
                group_id: 7,
                none_bps: Some(2000),
                score_bps: 8000,
            }],
        })
    );
    Ok(())
}

fn scorer(base: &Path, url: &str) -> TestResult<LiveScorer> {
    let mut effective = CentralConfig::new(base.join("config.toml")).load_global_config()?;
    effective.invocation.max_posts_per_turn = PostLimit::Unlimited;
    effective.invocation.max_posts_per_minute = PostLimit::Unlimited;
    effective.invocation.max_posts_per_session = PostLimit::Unlimited;
    let budget = OnlineBudget {
        store: SqliteStore::open(base.join("budget.db"))?,
        run_id: "test-run".into(),
        endpoint: SystemOneEndpointConfig::validate_new(url, "fixture-v1", None)?,
        effective,
        timeout_ms: 1_000,
        allow_auth: false,
        counter: AtomicU64::new(1),
    };
    Ok(LiveScorer::new(
        Arc::new(ReplayClock::default()),
        Arc::new(budget),
    ))
}

fn answer_choice(listener: TcpListener, body_len: usize) -> std::io::Result<()> {
    listener.set_nonblocking(true)?;
    let stop = Instant::now() + Duration::from_secs(1);
    let stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < stop =>
            {
                thread::sleep(Duration::from_millis(1));
            }
            Err(error) => return Err(error),
        }
    };
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(1)))?;
    let mut reader = BufReader::new(stream);
    let mut header = String::new();
    while reader.read_line(&mut header)? > 0 && header != "\r\n" {
        header.clear();
    }
    let mut body = vec![0; body_len];
    reader.read_exact(&mut body)?;
    let response =
        r#"{"answers":{"skills":{"type":"choice","probabilities":{"s0":0.8,"__none__":0.2}}}}"#;
    write!(
        reader.get_mut(),
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
        response.len()
    )
}
