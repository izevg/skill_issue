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
        if !is_skill_issue_binary(&executable) || !permitted_path(&executable) {
            return Err(SetupError::InvalidProgram);
        }
        Ok(Self(executable))
    }

    pub fn executable(&self) -> &str {
        &self.0
    }

    pub fn shell_executable(&self) -> Cow<'_, str> {
        if let Some(path) = home_suffix(&self.0) {
            return Cow::Owned(format!("\"${{HOME}}/{}\"", escape_double_quotes(path)));
        }
        if let Some(path) = windows_path(&self.0) {
            return Cow::Owned(format!("\"{}\"", path.replace('\\', "/")));
        }
        if self.0.bytes().all(shell_literal) {
            Cow::Borrowed(&self.0)
        } else {
            Cow::Owned(format!("'{}'", self.0.replace('\'', "'\\''")))
        }
    }

    pub fn hook_command(&self, harness: HarnessId) -> String {
        format!("{} hook {}", self.shell_executable(), harness.as_str())
    }
}

fn permitted_path(path: &str) -> bool {
    !path.contains(['\0', '\r', '\n'])
        && (windows_path(path).is_none()
            || !path.contains(['"', '%', '!', '<', '>', '|', '*', '$', '`']))
}

fn home_suffix(path: &str) -> Option<&str> {
    ["$HOME/", "${HOME}/", "~/"]
        .iter()
        .find_map(|prefix| path.strip_prefix(prefix))
}

fn windows_path(path: &str) -> Option<&str> {
    let raw = path.strip_prefix(r"\\?\").unwrap_or(path);
    let drive =
        matches!(raw.as_bytes(), [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic());
    (drive || raw.starts_with(r"\\")).then_some(raw)
}

fn shell_literal(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"_./-".contains(&byte)
}

fn escape_double_quotes(path: &str) -> String {
    path.chars()
        .flat_map(|character| {
            [
                matches!(character, '\\' | '"' | '$' | '`').then_some('\\'),
                Some(character),
            ]
            .into_iter()
            .flatten()
        })
        .collect()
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

    fn consume(&mut self, character: char, chars: &mut std::str::Chars<'_>) -> Option<()> {
        if matches!(
            (self.quote, character),
            (None | Some('"'), '$') | (None, '~')
        ) {
            return self.expand_home(character, chars);
        }
        self.consume_literal(character, chars)
    }

    fn consume_literal(&mut self, character: char, chars: &mut std::str::Chars<'_>) -> Option<()> {
        match (self.quote, character) {
            (_, '\n' | '\r' | '\0') => return None,
            (None, '\'' | '"') => {
                self.quote = Some(character);
                self.current.get_or_insert_with(String::new);
            }
            (Some(delimiter), value) if delimiter == value => self.quote = None,
            (None, ' ' | '\t') => self.push_word(),
            (None, ';' | '|' | '&' | '>' | '<' | '(' | ')' | '#' | '*' | '?' | '[')
            | (None | Some('"'), '`') => return None,
            (None | Some('"'), '\\') if escape_allowed(self.quote, chars.clone().next()) => {
                self.push_char(chars.next()?);
            }
            _ => self.push_char(character),
        }
        Some(())
    }

    fn expand_home(&mut self, character: char, chars: &mut std::str::Chars<'_>) -> Option<()> {
        let current = self.current.get_or_insert_with(String::new);
        if !current.is_empty() {
            return None;
        }
        let (tail, prefix) = match character {
            '$' => chars
                .as_str()
                .strip_prefix("HOME/")
                .map(|tail| (tail, "$HOME/"))
                .or_else(|| {
                    chars
                        .as_str()
                        .strip_prefix("{HOME}/")
                        .map(|tail| (tail, "${HOME}/"))
                })?,
            _ => (chars.as_str().strip_prefix('/')?, "~/"),
        };
        current.push_str(prefix);
        *chars = tail.chars();
        Some(())
    }
}

fn shell_words(command: &str) -> Option<Vec<String>> {
    let mut parsed = ShellWords::default();
    let mut chars = command.chars();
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
