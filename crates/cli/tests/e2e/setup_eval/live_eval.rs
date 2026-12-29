use std::{
    io::{ErrorKind, Read, Write},
    net::{Ipv4Addr, TcpListener},
    path::PathBuf,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use serde_json::{Value, json};

use crate::support::{Sandbox, TestResult, json_response};

const PARITY_CASES: &str =
    include_str!("../../../../../docs/benchmarks/fixtures/parity-smoke-v1.jsonl");
const REPLAY_CASES: &str = include_str!("../../../../../docs/benchmarks/fixtures/replay-v1.jsonl");

struct LiveParity {
    sandbox: Sandbox,
    fixtures: PathBuf,
    revisions: PathBuf,
    arms: [TcpListener; 2],
}

impl LiveParity {
    fn new() -> TestResult<Self> {
        let sandbox = Sandbox::new()?;
        let first = PARITY_CASES
            .lines()
            .next()
            .ok_or("Missing parity fixture")?;
        let fixtures = sandbox.write(
            "holdout.jsonl",
            first.replacen("\"smoke\"", "\"holdout\"", 1),
        )?;
        let revisions = sandbox.write(
            "revisions.json",
            json!({"fixture@1.0.0":"fixture@1.0.0"}).to_string(),
        )?;
        let arms = [listener()?, listener()?];
        Ok(Self {
            sandbox,
            fixtures,
            revisions,
            arms,
        })
    }

    fn command(&self, pin: &str) -> TestResult<Command> {
        let [a, b] = &self.arms;
        let mut command = self.sandbox.command();
        command
            .args(["eval", "parity", "--fixtures"])
            .arg(&self.fixtures)
            .args([
                "--endpoint-a",
                &format!("name=A,url=http://{},pin={pin}", a.local_addr()?),
            ])
            .args([
                "--endpoint-b",
                &format!("name=B,url=http://{},pin=fixture@1.0.0", b.local_addr()?),
            ])
            .arg("--revision-map")
            .arg(&self.revisions)
            .args(["--modes", "noul", "--cost-report-only"]);
        Ok(command)
    }

    fn connection_errors(&self) -> [Option<ErrorKind>; 2] {
        std::array::from_fn(|index| self.arms[index].accept().err().map(|error| error.kind()))
    }
}

fn listener() -> TestResult<TcpListener> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

#[test]
fn live_parity_rejects_missing_attestation_before_any_network_post() -> TestResult {
    // Arrange
    let live = LiveParity::new()?;
    let thresholds = "required=0.65,optional=0.35,none_max=0.70";

    // Act
    let output = live
        .command("fixture@1.0.0")?
        .args(["--thresholds-a", thresholds, "--thresholds-b", thresholds])
        .output()?;
    let report = json_response(&output)?;
    let errors = live.connection_errors();

    // Assert
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(report["verdict"], "REJECT_UNSAFE");
    assert_eq!(
        report["reason"],
        "missing_authoritative_revision_attestation_channel"
    );
    assert_eq!(report["planned_posts_per_endpoint"], 6);
    assert_eq!(report["posts_sent"], 0);
    assert_eq!(errors, [Some(ErrorKind::WouldBlock); 2]);
    Ok(())
}

#[test]
fn live_parity_preflight_rejects_a_tight_budget_before_attestation() -> TestResult {
    // Arrange
    let live = LiveParity::new()?;
    live.sandbox.write(
        "config/skill-issue/config.toml",
        "[scorer.invocation]\nmax_posts_per_session=1\n",
    )?;

    // Act
    let output = live.command("fixture@1.0.0")?.output()?;
    let errors = live.connection_errors();

    // Assert
    assert_eq!(output.status.code(), Some(7));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8(output.stderr)?.contains("SCORER_UNAVAILABLE"));
    assert_eq!(errors, [Some(ErrorKind::WouldBlock); 2]);
    Ok(())
}

#[test]
fn live_parity_validates_conflicting_flags_pins_revision_map_and_thresholds() -> TestResult {
    // Arrange
    let live = LiveParity::new()?;

    // Act
    let flags = live
        .command("fixture@1.0.0")?
        .arg("--offline-stub")
        .output()?;
    let pin = live.command("fixture-latest")?.output()?;
    let threshold = live
        .command("fixture@1.0.0")?
        .args(["--thresholds-b", "required=0.3,optional=0.6,none_max=0.7"])
        .output()?;
    std::fs::write(&live.revisions, br#"{"fixture@1.0.0":false}"#)?;
    let map = live.command("fixture@1.0.0")?.output()?;
    let errors = live.connection_errors();

    // Assert
    assert_eq!(flags.status.code(), Some(2));
    assert_eq!(pin.status.code(), Some(3));
    assert!(String::from_utf8(pin.stderr)?.contains("SCORER_MODEL_PIN_MISSING"));
    assert_eq!(threshold.status.code(), Some(2));
    assert_eq!(map.status.code(), Some(2));
    assert_eq!(errors, [Some(ErrorKind::WouldBlock); 2]);
    Ok(())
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

struct CountingServer {
    url: String,
    hits: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl CountingServer {
    fn start_http_500() -> TestResult<Self> {
        let listener = listener()?;
        let url = format!("http://{}", listener.local_addr()?);
        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let count = Arc::clone(&hits);
        let done = Arc::clone(&stop);
        let handle = thread::spawn(move || serve_500(listener, count, done));
        Ok(Self {
            url,
            hits,
            stop,
            handle: Some(handle),
        })
    }

    fn finish(mut self) -> usize {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take()
            && handle.join().is_err()
        {
            return usize::MAX;
        }
        self.hits.load(Ordering::SeqCst)
    }
}

fn serve_500(listener: TcpListener, hits: Arc<AtomicUsize>, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((mut stream, _)) => {
                let mut buf = [0_u8; 4096];
                if stream.set_nonblocking(false).is_ok()
                    && stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .is_ok()
                    && stream.read(&mut buf).is_ok()
                {
                    hits.fetch_add(1, Ordering::SeqCst);
                    let reply = b"HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
                    if stream.write_all(reply).is_err() {
                        break;
                    }
                }
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(_) => break,
        }
    }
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
    let baseline_server = CountingServer::start_http_500()?;
    let hybrid_server = CountingServer::start_http_500()?;

    // Act
    let (base_out, base_lines) =
        run_online_r14a(&baseline_sandbox, &baseline_server.url, "baseline_push")?;
    let base_hits = baseline_server.finish();
    let (hyb_out, hyb_lines) = run_online_r14a(&hybrid_sandbox, &hybrid_server.url, "hybrid")?;
    let hyb_hits = hybrid_server.finish();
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
    let server = CountingServer::start_http_500()?;

    // Act
    let (budget_out, budget_lines) = run_online_r14a(&budget_sandbox, &server.url, "hybrid")?;
    let offline_out = offline_sandbox
        .command()
        .env("SYSTEMONE_MODEL_URL", &server.url)
        .args(["eval", "--cases"])
        .arg(r12_path)
        .args(["--mode", "hybrid"])
        .output()?;
    let hits = server.finish();
    let budget_err = budget_lines.first().ok_or("Missing budget error JSON")?;

    // Assert
    assert_eq!(hits, 0);
    assert_eq!(budget_out.status.code(), Some(7));
    assert_eq!(budget_err["error"]["code"], "SCORER_UNAVAILABLE");
    assert_eq!(offline_out.status.code(), Some(2));
    assert!(String::from_utf8(offline_out.stderr)?.contains("INVALID_ARGS"));
    Ok(())
}
