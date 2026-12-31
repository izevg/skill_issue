//! SQLite FTS5 `unicode61` query normalization and prefix range computation.

use std::collections::BTreeSet;

use rusqlite::Connection;
use skill_issue_application::ApplicationError;
use skill_issue_domain::retrieval::{build_fts_terms, build_unambiguous_fts_terms};

use crate::sqlite_store::{rows, sql_error};

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum QueryConcept {
    Exact(String),
    Prefix(String),
    Phrase(Vec<String>, bool),
}

struct SqliteNormalizer {
    conn: Connection,
}

impl SqliteNormalizer {
    fn new() -> Result<Self, ApplicationError> {
        let conn = Connection::open_in_memory().map_err(sql_error)?;
        conn.execute_batch(
            "CREATE VIRTUAL TABLE norm_fts USING fts5(
                 text,
                 tokenize = 'unicode61 remove_diacritics 2'
             );
             CREATE VIRTUAL TABLE norm_vocab USING fts5vocab(norm_fts, instance);",
        )
        .map_err(sql_error)?;
        Ok(Self { conn })
    }

    fn normalize_tokens(&self, input: &str) -> Result<Vec<String>, ApplicationError> {
        self.conn
            .execute("DELETE FROM norm_fts", [])
            .map_err(sql_error)?;
        self.conn
            .execute("INSERT INTO norm_fts(rowid, text) VALUES (1, ?1)", [input])
            .map_err(sql_error)?;
        rows(
            &self.conn,
            "SELECT term FROM norm_vocab WHERE doc = 1 ORDER BY offset ASC",
            [],
            |row| row.get::<_, String>(0),
        )
    }
}

pub(super) fn next_prefix_bound(prefix: &str) -> Option<String> {
    let mut chars: Vec<char> = prefix.chars().collect();
    while let Some(last) = chars.pop() {
        let next_code = u32::from(last).checked_add(1)?;
        let bumped = if (0xD800..=0xDFFF).contains(&next_code) {
            0xE000
        } else {
            next_code
        };
        if let Some(next_char) = char::from_u32(bumped) {
            chars.push(next_char);
            return Some(chars.into_iter().collect());
        }
    }
    None
}

fn concept_from_parts(parts: Vec<String>, is_prefix: bool) -> Option<QueryConcept> {
    match parts.len() {
        0 => None,
        1 => parts.into_iter().next().map(|tok| {
            if is_prefix {
                QueryConcept::Prefix(tok)
            } else {
                QueryConcept::Exact(tok)
            }
        }),
        _ => Some(QueryConcept::Phrase(parts, is_prefix)),
    }
}

fn classify_normalized_term(
    normalizer: &SqliteNormalizer,
    term: &str,
) -> Result<Option<QueryConcept>, ApplicationError> {
    if let Some(quoted) = term.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        return Ok(concept_from_parts(
            normalizer.normalize_tokens(quoted)?,
            false,
        ));
    }
    let (raw, is_prefix) = match term.strip_suffix('*') {
        Some(base) => (base, true),
        None => (term, false),
    };
    Ok(concept_from_parts(
        normalizer.normalize_tokens(raw)?,
        is_prefix,
    ))
}

pub(super) fn parse_concepts(
    query: &str,
    contextual_concepts: bool,
) -> Result<Vec<QueryConcept>, ApplicationError> {
    let terms = if contextual_concepts {
        build_unambiguous_fts_terms(query)
    } else {
        build_fts_terms(query)
    };
    if terms.is_empty() {
        return Ok(Vec::new());
    }
    let normalizer = SqliteNormalizer::new()?;
    let mut seen = BTreeSet::new();
    let mut concepts = Vec::new();
    for term in terms {
        if let Some(concept) = classify_normalized_term(&normalizer, &term)?
            && seen.insert(concept.clone())
        {
            concepts.push(concept);
        }
    }
    Ok(concepts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_emoji_without_indexable_tokens_creates_no_phrase() -> Result<(), ApplicationError> {
        // Arrange
        let normalizer = SqliteNormalizer::new()?;

        // Act
        let concept = classify_normalized_term(&normalizer, "\"⚙\"")?;

        // Assert
        assert!(concept.is_none());
        Ok(())
    }
}
