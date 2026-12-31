use std::{
    ffi::OsString,
    io::{self, Write},
    process::ExitCode,
};

use serde_json::{Value, json};
use skill_issue_application::ApplicationError;
use skill_issue_harness::mcp::error_envelope;
use skill_issue_setup::SetupError;

#[cfg(test)]
#[path = "output/tests.rs"]
mod tests;

#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub(crate) enum Carrier {
    Human,
    Json,
    EvalJsonl,
    Hook,
    StderrJson,
    Background,
}

#[cfg_attr(test, derive(Debug))]
pub(crate) struct Failure {
    pub exit: u8,
    pub envelope: Value,
}

impl Failure {
    pub fn new(exit: u8, code: &str, message: &str) -> Self {
        let envelope = json!({
            "schema_version": "1",
            "error": { "code": code, "message": message, "retryable": false, "details": {} }
        });
        Self { exit, envelope }
    }

    pub fn usage(message: &str) -> Self {
        Self::new(2, "INVALID_ARGS", message)
    }

    pub fn unavailable(message: &str) -> Self {
        Self::new(1, "INTERNAL_ERROR", message)
    }

    fn human(&self) -> String {
        let error = &self.envelope["error"];
        let code = error["code"].as_str().unwrap_or("INTERNAL_ERROR");
        let message = error["message"].as_str().unwrap_or("Operation failed");
        format!("skill-issue: {code}: {message}\n")
    }
}

fn app_exit(code: &str) -> u8 {
    match code {
        "INVALID_ARGS" => 2,
        "SCORER_CONFIG_INVALID" | "SCORER_MODEL_PIN_MISSING" => 3,
        "SKILL_NOT_FOUND" | "RESOURCE_NOT_FOUND" => 4,
        "PATH_TRAVERSAL"
        | "SYMLINK_ESCAPE"
        | "SYMLINK_LOOP"
        | "DEPTH_EXCEEDED"
        | "PERMISSION_DENIED"
        | "PRIVACY_POLICY_BLOCKED"
        | "SCORER_TRANSPORT_POLICY_DENIED" => 5,
        "FINGERPRINT_MISMATCH"
        | "PRE_IMAGE_MISMATCH"
        | "POST_IMAGE_MISMATCH"
        | "GUARDED_WRITE_REQUIRED"
        | "INVALID_FILE_TYPE" => 6,
        "SCORER_UNAVAILABLE" | "SCORER_AUTH_FAILED" => 7,
        "STORE_BUSY" | "STORE_CORRUPT" => 8,
        "SESSION_BINDING_CONFLICT" | "AMBIGUOUS_RESOURCE" => 9,
        _ => 1,
    }
}

impl From<ApplicationError> for Failure {
    fn from(error: ApplicationError) -> Self {
        let envelope = error_envelope(&error);
        let exit = app_exit(envelope["error"]["code"].as_str().unwrap_or_default());
        Self { exit, envelope }
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::PermissionDenied {
            return Self::new(5, "PERMISSION_DENIED", "Operation denied");
        }
        Self::unavailable("I/O operation failed")
    }
}

impl From<SetupError> for Failure {
    fn from(error: SetupError) -> Self {
        match error {
            SetupError::InvalidPath(_) => Self::new(5, "PATH_TRAVERSAL", "Invalid setup path"),
            SetupError::InvalidFileType(_) => {
                Self::new(6, "INVALID_FILE_TYPE", "Invalid setup file type")
            }
            SetupError::Parse { .. } => {
                Self::new(6, "CONFIG_PARSE_FAILED", "Invalid host configuration")
            }
            SetupError::PreImage { .. } | SetupError::ConflictArchive { .. } => {
                Self::new(6, "PRE_IMAGE_MISMATCH", "Host configuration changed")
            }
            SetupError::PostImage(_) => Self::new(
                6,
                "POST_IMAGE_MISMATCH",
                "Written configuration failed verification",
            ),
            error => setup_guard_error(error),
        }
    }
}

fn setup_guard_error(error: SetupError) -> Failure {
    match error {
        SetupError::GuardRequired
        | SetupError::PlanMismatch
        | SetupError::Conflict(_)
        | SetupError::ModifiedPlugin(_) => Failure::new(
            6,
            "GUARDED_WRITE_REQUIRED",
            "Review and confirm the maintenance plan",
        ),
        SetupError::BackupNotFound(_) => {
            Failure::new(4, "BACKUP_NOT_FOUND", "Backup was not found")
        }
        SetupError::UserScopeOnly(_) | SetupError::InvalidPort | SetupError::InvalidProgram => {
            Failure::usage("Invalid scope, port, or program")
        }
        SetupError::Io { source, .. } => Failure::from(source),
        _ => Failure::unavailable("Setup operation failed"),
    }
}

pub(crate) enum ResultOutput {
    Report(Value),
    Content(Value),
    Silent,
    Text(String),
}

impl From<Value> for ResultOutput {
    fn from(value: Value) -> Self {
        Self::Report(value)
    }
}

fn supports_json(command: &str, action: &str) -> bool {
    matches!(
        (command, action),
        ("setup" | "uninstall" | "doctor", _)
            | ("index", "refresh" | "status")
            | ("library", "audit" | "aliases" | "overlay")
            | (
                "skills",
                "lookup" | "load" | "resource" | "validate" | "repair"
            )
            | ("session", "status")
    )
}

impl Carrier {
    pub fn detect(argv: &[OsString]) -> Self {
        let mut args = argv.iter().map(|value| value.to_str().unwrap_or_default());
        let command = args.next().unwrap_or_default();
        let action = args.clone().next().unwrap_or_default();
        match command {
            "mcp" => Self::StderrJson,
            _ => flagged_carrier(command, action, args),
        }
    }

    pub fn emit(self, output: ResultOutput) -> Result<(), Failure> {
        self.emit_to(output, io::stdout().lock())
    }

    fn emit_to(self, output: ResultOutput, mut stdout: impl Write) -> Result<(), Failure> {
        match output {
            ResultOutput::Silent => Ok(()),
            ResultOutput::Text(text) => write(stdout, &text).map_err(Failure::from),
            ResultOutput::Content(value) if self == Self::Human => {
                write(stdout, value["content"].as_str().unwrap_or_default()).map_err(Failure::from)
            }
            ResultOutput::Content(value) | ResultOutput::Report(value) => {
                write_json(&mut stdout, &value).map_err(Failure::from)
            }
        }
    }

    pub fn report(self, error: &Failure) -> ExitCode {
        let emitted = match self {
            Self::Json | Self::EvalJsonl => write_json(io::stdout().lock(), &error.envelope),
            Self::StderrJson => write_json(io::stderr().lock(), &error.envelope),
            Self::Human | Self::Background => write(io::stderr().lock(), &error.human()),
            Self::Hook => return hook_failure(error),
        };
        if emitted.is_err() {
            diagnostic("Could not write command error");
            return ExitCode::FAILURE;
        }
        ExitCode::from(error.exit)
    }
}

fn flagged_carrier<'a>(
    command: &str,
    action: &str,
    args: impl Iterator<Item = &'a str>,
) -> Carrier {
    let (flag, carrier) = match command {
        "ui" => ("--json-ready", Carrier::StderrJson),
        "eval" if action != "parity" => ("--jsonl", Carrier::EvalJsonl),
        "update" => ("--background", Carrier::Background),
        _ if supports_json(command, action) => ("--json", Carrier::Json),
        _ => return Carrier::Human,
    };
    if args
        .take_while(|value| *value != "--")
        .any(|value| value == flag)
    {
        return carrier;
    }
    Carrier::Human
}

fn hook_failure(error: &Failure) -> ExitCode {
    diagnostic(error.human().trim_end());
    if write(io::stdout().lock(), "{}\n").is_err() {
        diagnostic("Could not write hook acknowledgment");
    }
    ExitCode::SUCCESS
}

pub(crate) fn diagnostic(message: &str) {
    if write(io::stderr().lock(), &format!("{message}\n")).is_err() {
        // There is no alternate diagnostic carrier when stderr is unavailable.
    }
}

pub(crate) fn write(mut output: impl Write, text: &str) -> io::Result<()> {
    output.write_all(text.as_bytes())?;
    output.flush()
}

pub(crate) fn write_json(mut output: impl Write, value: &Value) -> io::Result<()> {
    serde_json::to_writer(&mut output, value)?;
    write(output, "\n")
}
