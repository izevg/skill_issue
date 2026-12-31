use std::{
    io::{self, ErrorKind},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

use serde_json::{Value, json};

use skill_issue_adapters::{clock::SystemClock, sqlite_store::SqliteStore};
use skill_issue_application::ports::{ClockPort, StateStorePort, SystemOneEndpointConfig};

use crate::support::{Sandbox, TestResult, answer_probe};

const REPLAY_CASES: &str = include_str!("../../../../../docs/benchmarks/fixtures/replay-v1.jsonl");

pub(super) fn listener() -> TestResult<TcpListener> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

#[test]
fn replay_jsonl_finishes_with_one_error_and_no_summary_after_a_passed_case() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let case = REPLAY_CASES
        .lines()
        .find(|line| line.contains("\"scenario_id\":\"R07\""))
        .ok_or("Missing replay case")?;
    let fixtures = sandbox.write("duplicate.jsonl", format!("{case}\n{case}\n"))?;
    let mut command = sandbox.command();
    command.args(["eval", "--cases"]).arg(fixtures).args([
        "--mode",
        "hybrid",
        "--offline",
        "--jsonl",
    ]);

    // Act
    let output = command.output()?;
    let lines = std::str::from_utf8(&output.stdout)?
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let case = lines.first().ok_or("Missing replay result")?;
    let failure = lines.get(1).ok_or("Missing terminal error")?;

    // Assert
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stderr.is_empty());
    assert_eq!(lines.len(), 2);
    assert_eq!(case["type"], "case");
    assert_eq!(case["passed"], true);
    assert_eq!(failure["schema_version"], "1");
    assert_eq!(failure["error"]["code"], "INVALID_ARGS");
    Ok(())
}

const HTTP_500: &str = "500 Internal Server Error";

fn with_server<T>(status: &str, run: impl FnOnce(&str) -> TestResult<T>) -> TestResult<(T, usize)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let address = listener.local_addr()?;
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        let handle = scope.spawn(|| {
            listener
                .incoming()
                .take_while(|_| !stop.load(Ordering::Acquire))
                .try_fold(0, |count, stream| {
                    let stream = stream?;
                    stream.set_read_timeout(Some(Duration::from_secs(4)))?;
                    let reply = br#"{"answers":{"s0":{"type":"noul","noul":0.8}}}"#;
                    let request = answer_probe(stream, status, reply)?;
                    request
                        .starts_with("POST /api/v1/decisions ")
                        .then_some(count + 1)
                        .ok_or_else(|| io::Error::other("Unexpected scorer request"))
                })
        });
        let result = run(&format!("http://{address}/api/v1/decisions"));
        stop.store(true, Ordering::Release);
        TcpStream::connect(address)?;
        let count = handle.join().map_err(|_| "Counting listener failed")??;
        Ok((result?, count))
    })
}

fn r14a_case() -> TestResult<&'static str> {
    REPLAY_CASES
        .lines()
        .find(|line| line.contains("\"scenario_id\":\"R14a\""))
        .ok_or_else(|| "Missing R14a replay case".into())
}

fn run_online_r14a(
    sandbox: &Sandbox,
    url: &str,
    mode: &str,
) -> TestResult<(std::process::Output, Vec<Value>)> {
    let fixtures = sandbox.write("r14a.jsonl", format!("{}\n", r14a_case()?))?;
    let mut command = sandbox.command();
    command
        .env("SYSTEMONE_MODEL_URL", url)
        .args(["eval", "--cases"])
        .arg(fixtures)
        .args(["--mode", mode, "--jsonl"]);
    let output = command.output()?;
    let lines = std::str::from_utf8(&output.stdout)?
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    Ok((output, lines))
}

#[test]
fn online_eval_historical_r14a_sends_real_posts_and_isolates_arm_breakers() -> TestResult {
    // Arrange
    let baseline_sandbox = Sandbox::new()?;
    let hybrid_sandbox = Sandbox::new()?;
    // Keep the shared endpoint available long enough to observe both simulated policies.
    let settings = "[scorer]\nbreaker_failure_threshold=8\n";
    baseline_sandbox.write("config/skill-issue/config.toml", settings)?;
    hybrid_sandbox.write("config/skill-issue/config.toml", settings)?;

    // Act
    let ((base_out, base_lines), base_hits) = with_server(HTTP_500, |url| {
        run_online_r14a(&baseline_sandbox, url, "baseline_push")
    })?;
    let ((hyb_out, hyb_lines), hyb_hits) = with_server(HTTP_500, |url| {
        run_online_r14a(&hybrid_sandbox, url, "hybrid")
    })?;
    let base_case = base_lines.first().ok_or("Missing baseline_push case")?;
    let hyb_case = hyb_lines.first().ok_or("Missing hybrid case")?;
    let reported_hybrid: u64 = ["E1", "E2", "E3", "E5"]
        .iter()
        .flat_map(|arm| {
            [
                hyb_case["events"][0][arm]["scorer_calls_delta"].as_u64(),
                hyb_case["events"][1][arm]["scorer_calls_delta"].as_u64(),
            ]
        })
        .flatten()
        .sum();

    // Assert
    assert_eq!(base_out.status.code(), Some(0));
    assert_eq!(base_hits, 2);
    assert_eq!(base_case["events"][0]["E1"]["scorer_calls_delta"], 1);
    assert_eq!(base_case["events"][1]["E1"]["scorer_calls_delta"], 1);
    assert_eq!(
        base_case["events"][1]["E1"]["call_sequence"],
        json!(["noul_500"])
    );
    assert_eq!(base_case["events"][0]["E1"]["breaker_open"], false);
    assert_eq!(
        base_case["events"][1]["E1"]["degraded_reason"],
        "bad_response"
    );
    assert_eq!(hyb_out.status.code(), Some(0));
    assert_eq!(hyb_hits, 7);
    assert_eq!(reported_hybrid, 7);
    assert_eq!(hyb_case["events"][0]["E1"]["breaker_open"], false);
    assert_eq!(hyb_case["events"][1]["E1"]["scorer_calls_delta"], 1);
    assert_eq!(
        hyb_case["events"][1]["E1"]["call_sequence"],
        json!(["noul_500"])
    );
    assert_eq!(hyb_case["events"][0]["E5"]["degraded_reason"], "http_5xx");
    assert_eq!(hyb_case["events"][0]["E5"]["breaker_open"], true);
    assert_eq!(hyb_case["events"][0]["E5"]["scorer_calls_delta"], 1);
    assert_eq!(
        hyb_case["events"][1]["E5"]["degraded_reason"],
        "breaker_open"
    );
    assert_eq!(hyb_case["events"][1]["E5"]["scorer_calls_delta"], 0);
    Ok(())
}

#[test]
fn online_eval_rejects_tight_budget_and_offline_only_cases_before_sending() -> TestResult {
    // Arrange
    let budget_sandbox = Sandbox::new()?;
    budget_sandbox.write(
        "config/skill-issue/config.toml",
        "[scorer.invocation]\nmax_posts_per_session=3\n",
    )?;
    let offline_sandbox = Sandbox::new()?;
    let r12 = REPLAY_CASES
        .lines()
        .find(|line| line.contains("\"scenario_id\":\"R12\""))
        .ok_or("Missing R12 replay case")?;
    let r12_path = offline_sandbox.write("r12.jsonl", format!("{r12}\n"))?;

    // Act
    let ((budget_out, budget_lines), budget_hits) = with_server(HTTP_500, |url| {
        run_online_r14a(&budget_sandbox, url, "hybrid")
    })?;
    let (offline_out, offline_hits) = with_server(HTTP_500, |url| {
        Ok(offline_sandbox
            .command()
            .env("SYSTEMONE_MODEL_URL", url)
            .args(["eval", "--cases"])
            .arg(r12_path)
            .args(["--mode", "hybrid"])
            .output()?)
    })?;
    let budget_err = budget_lines.first().ok_or("Missing budget error JSON")?;

    // Assert
    assert_eq!((budget_hits, offline_hits), (0, 0));
    assert_eq!(budget_out.status.code(), Some(7));
    assert_eq!(budget_err["error"]["code"], "SCORER_UNAVAILABLE");
    assert_eq!(offline_out.status.code(), Some(2));
    assert!(String::from_utf8(offline_out.stderr)?.contains("INVALID_ARGS"));
    Ok(())
}

#[test]
fn online_eval_applies_project_session_limit_before_any_arm_runs() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    std::fs::create_dir(sandbox.project().join(".git"))?;
    let project = serde_json::to_string(&dunce::canonicalize(sandbox.project())?)?;
    sandbox.write("config/skill-issue/config.toml", format!(
        "[scorer.invocation]\nmax_posts_per_session=\"unlimited\"\n[projects.{project}.scorer.invocation]\nmax_posts_per_session=3\n"
    ))?;

    // Act
    let ((output, rows), hits) =
        with_server(HTTP_500, |url| run_online_r14a(&sandbox, url, "hybrid"))?;

    // Assert
    assert_eq!(hits, 0);
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["error"]["code"], "SCORER_UNAVAILABLE");
    assert_eq!(rows[0]["error"]["details"]["reason"], "invocation_budget");
    Ok(())
}

#[test]
fn online_eval_stops_at_the_rolling_minute_limit_with_a_budget_error() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.write(
        "config/skill-issue/config.toml",
        "[scorer.invocation]\nmax_posts_per_minute=3\n",
    )?;

    // Act
    let ((output, rows), hits) =
        with_server("200 OK", |url| run_online_r14a(&sandbox, url, "hybrid"))?;

    // Assert
    assert_eq!(hits, 3);
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["error"]["code"], "SCORER_UNAVAILABLE");
    assert_eq!(rows[0]["error"]["details"]["reason"], "invocation_budget");
    Ok(())
}

#[test]
fn online_eval_counts_redirect_responses_without_following_location() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let target = listener()?;
    let status = format!(
        "302 Found\r\nLocation: http://{}/redirected",
        target.local_addr()?
    );

    // Act
    let ((_, rows), hits) = with_server(&status, |url| run_online_r14a(&sandbox, url, "hybrid"))?;
    let redirected = target.accept().err().map(|error| error.kind());
    let events = rows[0]["events"].as_array().ok_or("No replay events")?;
    let calls: Vec<_> = events
        .iter()
        .flat_map(|event| {
            ["E1", "E2", "E3", "E5"].map(|arm| {
                (
                    event[arm]["scorer_calls_delta"].clone(),
                    event[arm]["call_sequence"].clone(),
                    event[arm]["degraded_reason"].clone(),
                )
            })
        })
        .collect();

    // Assert
    assert_eq!(redirected, Some(ErrorKind::WouldBlock));
    assert_eq!(hits, 8);
    assert_eq!(
        calls,
        vec![
            (
                json!(1),
                json!(["noul_302"]),
                json!("transport_policy_denied")
            );
            8
        ]
    );
    Ok(())
}

#[test]
fn online_eval_plaintext_hostname_refusal_has_no_posts_or_trace_calls() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;

    // Act
    let ((_, rows), hits) = with_server(HTTP_500, |url| {
        run_online_r14a(&sandbox, &url.replace("127.0.0.1", "localhost"), "hybrid")
    })?;
    let first = &rows[0]["events"][0];

    // Assert
    assert_eq!(hits, 0);
    assert_eq!(first["E1"]["degraded_reason"], "transport_policy_denied");
    assert_eq!(first["E1"]["scorer_calls_delta"], 0);
    assert_eq!(first["E5"]["scorer_calls_delta"], 0);
    assert_eq!(first["E5"]["call_sequence"], json!([]));
    Ok(())
}

#[test]
fn online_eval_persists_retry_after_across_turns_arms_and_processes() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let status = "429 Too Many Requests\r\nRetry-After: 120";
    let start = i64::try_from(SystemClock.now_ms())?;

    // Act
    let ((first, breaker, second), hits) = with_server(status, |url| {
        let (_, first) = run_online_r14a(&sandbox, url, "hybrid")?;
        let endpoint = SystemOneEndpointConfig::validate_new(url, "fixture@1.0.0", None)?;
        let store = SqliteStore::open(sandbox.path().join("data/state.db"))?;
        let breaker = store.load_breaker(endpoint.canonical_identity())?;
        let (_, second) = run_online_r14a(&sandbox, url, "baseline_push")?;
        Ok((first, breaker, second))
    })?;
    let opened = breaker
        .opened_at_ms
        .ok_or("Missing physical breaker trip")?;
    let events = &first[0]["events"];

    // Assert
    assert_eq!(hits, 1);
    assert!(opened >= start);
    assert_eq!(breaker.retry_until_ms, opened + 120_000);
    assert_eq!(events[0]["E1"]["call_sequence"], json!(["noul_429"]));
    assert_eq!(events[0]["E1"]["breaker_open"], false);
    assert_eq!(events[1]["E1"]["scorer_calls_delta"], 0);
    assert_eq!(events[0]["E2"]["scorer_calls_delta"], 0);
    assert_eq!(events[0]["E5"]["scorer_calls_delta"], 0);
    assert_eq!(
        second[0]["events"][0]["E1"]["degraded_reason"],
        "rate_limited"
    );
    assert_eq!(second[0]["events"][0]["E1"]["scorer_calls_delta"], 0);
    Ok(())
}

#[test]
fn online_eval_physical_breaker_stops_500s_even_when_baseline_stays_closed() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;

    // Act
    let ((_, rows), hits) = with_server(HTTP_500, |url| run_online_r14a(&sandbox, url, "hybrid"))?;
    let events = &rows[0]["events"];

    // Assert
    assert_eq!(hits, 1);
    assert_eq!(events[0]["E1"]["call_sequence"], json!(["noul_500"]));
    assert_eq!(events[0]["E1"]["breaker_open"], false);
    assert_eq!(events[1]["E1"]["degraded_reason"], "breaker_open");
    assert_eq!(events[1]["E1"]["scorer_calls_delta"], 0);
    assert_eq!(events[0]["E5"]["degraded_reason"], "breaker_open");
    assert_eq!(events[0]["E5"]["scorer_calls_delta"], 0);
    Ok(())
}

#[test]
fn online_eval_applies_the_project_minute_cap_in_the_production_arm() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let project = serde_json::to_string(&dunce::canonicalize(sandbox.project())?)?;
    sandbox.write(
        "config/skill-issue/config.toml",
        format!("[projects.{project}.scorer.invocation]\nmax_posts_per_minute=6\n"),
    )?;

    // Act
    let ((output, rows), hits) =
        with_server("200 OK", |url| run_online_r14a(&sandbox, url, "hybrid"))?;

    // Assert
    assert_eq!(hits, 6);
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["error"]["code"], "SCORER_UNAVAILABLE");
    assert_eq!(rows[0]["error"]["details"]["reason"], "invocation_budget");
    Ok(())
}
