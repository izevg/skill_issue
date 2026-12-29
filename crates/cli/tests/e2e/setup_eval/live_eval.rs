use std::{
    io::ErrorKind,
    net::{Ipv4Addr, TcpListener},
    path::PathBuf,
    process::Command,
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
