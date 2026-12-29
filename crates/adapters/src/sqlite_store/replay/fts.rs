use rusqlite::{Connection, params};
use skill_issue_application::ApplicationError;

use crate::sqlite_store::{SqliteStore, rows, sql_error};

/// Isolated index for the replay fixture's alias-weighted retrieval contract.
pub struct ReplayFtsIndex(Connection);

impl SqliteStore {
    /// Creates the independent FTS5 index used by the replay retrieval experiment.
    pub fn replay_fts(&self) -> Result<ReplayFtsIndex, ApplicationError> {
        let db = Connection::open_in_memory().map_err(sql_error)?;
        db.execute_batch(
            "CREATE VIRTUAL TABLE replay_skills USING fts5(
                 id UNINDEXED, name, description, body, aliases, tokenize = 'unicode61'
             );
             CREATE VIRTUAL TABLE prompt_tokens USING fts5(text, tokenize = 'unicode61');
             CREATE VIRTUAL TABLE prompt_vocab USING fts5vocab(prompt_tokens, instance);",
        )
        .map_err(sql_error)?;
        Ok(ReplayFtsIndex(db))
    }
}

impl ReplayFtsIndex {
    pub fn insert(
        &self,
        id: &str,
        name: &str,
        description: &str,
        body: &str,
        aliases: &str,
    ) -> Result<(), ApplicationError> {
        self.0
            .execute(
                "INSERT INTO replay_skills VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, name, description, body, aliases],
            )
            .map_err(sql_error)?;
        Ok(())
    }

    pub fn tokenize(&self, prompt: &str) -> Result<Vec<String>, ApplicationError> {
        self.0
            .execute("DELETE FROM prompt_tokens", [])
            .map_err(sql_error)?;
        self.0
            .execute("INSERT INTO prompt_tokens VALUES (?1)", [prompt])
            .map_err(sql_error)?;
        rows(
            &self.0,
            "SELECT term FROM prompt_vocab ORDER BY offset",
            [],
            |row| row.get(0),
        )
    }

    pub fn rank(&self, token: &str) -> Result<Vec<String>, ApplicationError> {
        let literal = format!("\"{}\"", token.replace('"', "\"\""));
        rows(
            &self.0,
            "SELECT id FROM replay_skills WHERE replay_skills MATCH ?1
             ORDER BY bm25(replay_skills, 0, 4, 2, 1, 2), id",
            [literal],
            |row| row.get(0),
        )
    }
}
