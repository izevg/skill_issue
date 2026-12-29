use std::borrow::Cow;

use crate::{HarnessId, Result, SetupError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program(String);

impl Default for Program {
    fn default() -> Self {
        Self("skill-issue".into())
    }
}

impl Program {
    pub fn new(executable: impl Into<String>) -> Result<Self> {
        let executable = executable.into();
        if !is_skill_issue_binary(&executable) || executable.contains(['\0', '\r', '\n']) {
            return Err(SetupError::InvalidProgram);
        }
        Ok(Self(executable))
    }

    pub fn executable(&self) -> &str {
        &self.0
    }

    pub fn shell_executable(&self) -> Cow<'_, str> {
        if self
            .0
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_./-".contains(&byte))
        {
            return Cow::Borrowed(&self.0);
        }
        Cow::Owned(format!("'{}'", self.0.replace('\'', "'\\''")))
    }

    pub fn hook_command(&self, harness: HarnessId) -> String {
        format!("{} hook {}", self.shell_executable(), harness.as_str())
    }
}

pub(crate) fn is_skill_issue_binary(command: &str) -> bool {
    let lead = command.split(['/', '\\']).next().unwrap_or_default();
    !lead.contains('=')
        && matches!(
            command.rsplit(['/', '\\']).next(),
            Some("skill-issue" | "skill-issue.exe")
        )
}

/// Matches the executable and arguments of a single hook invocation.
pub fn owns_hook_command(command: &str, harness: HarnessId) -> bool {
    let Some(words) = shell_words(command) else {
        return false;
    };
    let invocation = unwrap_mise(&words);
    matches!(invocation, [binary, verb, target]
        if is_skill_issue_binary(binary) && verb == "hook" && target == harness.as_str())
}

fn unwrap_mise(words: &[String]) -> &[String] {
    match words {
        [binary, action, tail @ ..]
            if is_mise(binary) && matches!(action.as_str(), "exec" | "x") =>
        {
            tail.iter()
                .position(|word| word == "--")
                .map_or(&[], |at| &tail[at + 1..])
        }
        _ => words,
    }
}

fn is_mise(binary: &str) -> bool {
    matches!(binary.rsplit(['/', '\\']).next(), Some("mise" | "mise.exe"))
}

#[derive(Default)]
struct ShellWords {
    words: Vec<String>,
    current: Option<String>,
    quote: Option<char>,
}

impl ShellWords {
    fn push_word(&mut self) {
        self.words.extend(self.current.take());
    }

    fn push_char(&mut self, character: char) {
        self.current.get_or_insert_with(String::new).push(character);
    }

    fn consume(
        &mut self,
        character: char,
        chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    ) -> Option<()> {
        match (self.quote, character) {
            (_, '\n' | '\r' | '\0') => return None,
            (None, '\'' | '"') => {
                self.quote = Some(character);
                self.current.get_or_insert_with(String::new);
            }
            (Some(delimiter), value) if delimiter == value => self.quote = None,
            (None, ' ' | '\t') => self.push_word(),
            (None, ';' | '|' | '&' | '>' | '<' | '(' | ')' | '#' | '*' | '?' | '[' | '~')
            | (None | Some('"'), '$' | '`') => return None,
            (None | Some('"'), '\\') if escape_allowed(self.quote, chars.peek().copied()) => {
                self.push_char(chars.next()?);
            }
            _ => self.push_char(character),
        }
        Some(())
    }
}

fn shell_words(command: &str) -> Option<Vec<String>> {
    let mut parsed = ShellWords::default();
    let mut chars = command.trim().chars().peekable();
    while let Some(character) = chars.next() {
        parsed.consume(character, &mut chars)?;
    }
    parsed.push_word();
    parsed.quote.is_none().then_some(parsed.words)
}

fn escape_allowed(quote: Option<char>, next: Option<char>) -> bool {
    match quote {
        None => matches!(next, Some(' ' | '\t' | '\'' | '"' | '\\' | '$' | '`')),
        Some('"') => matches!(next, Some('"' | '\\' | '$' | '`')),
        _ => false,
    }
}
