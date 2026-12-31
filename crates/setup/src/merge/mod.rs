mod json;
mod specs;
mod toml;
mod yaml;

pub(crate) use json::{parse as parse_json, pretty as pretty_json};

use crate::{HarnessId, Program};

#[derive(Clone, Copy)]
pub(crate) enum Format {
    Json(HarnessId),
    Codex,
    Kimi,
    Hermes,
}

#[derive(Clone, Copy)]
pub(crate) enum Edit<'a> {
    Install(&'a Program),
    Remove { original: Option<&'a str> },
}

pub(crate) type Edited = Result<Option<String>, String>;

impl Format {
    pub(crate) fn empty(self) -> &'static str {
        match self {
            Self::Json(_) => "{}",
            _ => "",
        }
    }

    pub(crate) fn edit(self, source: &str, edit: Edit<'_>) -> Edited {
        match self {
            Self::Json(id) => json::edit(source, id, edit),
            Self::Codex => toml::codex(source, edit),
            Self::Kimi => toml::kimi(source, edit),
            Self::Hermes => yaml::edit(source, edit),
        }
    }
}
