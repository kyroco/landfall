//! The news part: keeps each agent's news in one SQLite file, so news waiting
//! for an agent outlives a restart of the server. It fills the core's
//! `NewsDesk` point and is the only part that opens that file (docs/adr/ADR-0009).

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use landfall_core::{AgentName, CheckName, CommitId, Fault, News, NewsDesk};
use rusqlite::{Connection, params};

/// Each agent's news, kept in one SQLite file.
pub struct SqliteNews {
    db: Mutex<Connection>,
}

// Lists are joined with a zero byte, which no path or agent name holds.
const SCHEMA: &str = "
    PRAGMA journal_mode = WAL;
    CREATE TABLE IF NOT EXISTS news (
        id INTEGER PRIMARY KEY,
        agent TEXT NOT NULL,
        kind TEXT NOT NULL,
        commit_id TEXT NOT NULL,
        check_name TEXT NOT NULL,
        printed TEXT NOT NULL,
        files BLOB NOT NULL,
        with_agents BLOB NOT NULL
    );
    CREATE INDEX IF NOT EXISTS news_by_agent ON news (agent, id);
";

impl SqliteNews {
    /// Opens the news file at `path`, making it when it is not there yet.
    pub fn open(path: &Path) -> Result<Self, Fault> {
        let db = Connection::open(path).map_err(|e| fault("open the news file", e))?;
        db.execute_batch(SCHEMA)
            .map_err(|e| fault("set up the news file", e))?;
        Ok(SqliteNews { db: Mutex::new(db) })
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        // A panic while the lock was held leaves SQLite's own data whole, so keep using it.
        self.db
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// One row of the news table: kind, commit, check, printed, files, agents.
type Row = (String, String, String, String, Vec<u8>, Vec<u8>);

impl NewsDesk for SqliteNews {
    fn keep(&self, agent: &AgentName, news: News) -> Result<(), Fault> {
        let (kind, commit, check, printed, files, with) = to_row(news);
        self.db()
            .execute(
                "INSERT INTO news (agent, kind, commit_id, check_name, printed, files, with_agents)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![agent.0, kind, commit, check, printed, files, with],
            )
            .map_err(|e| fault("keep news", e))?;
        Ok(())
    }

    fn take(&self, agent: &AgentName) -> Result<Vec<News>, Fault> {
        let mut db = self.db();
        let tx = db.transaction().map_err(|e| fault("take news", e))?;
        let rows: Vec<Row> = {
            let mut query = tx
                .prepare(
                    "SELECT kind, commit_id, check_name, printed, files, with_agents
                     FROM news WHERE agent = ?1 ORDER BY id",
                )
                .map_err(|e| fault("take news", e))?;
            query
                .query_map(params![agent.0], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                })
                .and_then(|rows| rows.collect())
                .map_err(|e| fault("take news", e))?
        };
        tx.execute("DELETE FROM news WHERE agent = ?1", params![agent.0])
            .map_err(|e| fault("take news", e))?;
        tx.commit().map_err(|e| fault("take news", e))?;
        rows.into_iter().map(from_row).collect()
    }
}

fn to_row(news: News) -> Row {
    let none = String::new;
    match news {
        News::Landed(commit) => ("landed".into(), commit.0, none(), none(), vec![], vec![]),
        News::Clash { files, with } => (
            "clash".into(),
            none(),
            none(),
            none(),
            join(files),
            join(names(with)),
        ),
        News::CheckFailed {
            check,
            printed,
            with,
        } => (
            "check_failed".into(),
            none(),
            check.0,
            printed,
            vec![],
            join(names(with)),
        ),
        News::Nearby { check, with } => (
            "nearby".into(),
            none(),
            check.0,
            none(),
            vec![],
            join(names(with)),
        ),
    }
}

fn from_row((kind, commit, check, printed, files, with): Row) -> Result<News, Fault> {
    let with = split(&with)?.into_iter().map(AgentName).collect();
    Ok(match kind.as_str() {
        "landed" => News::Landed(CommitId(commit)),
        "clash" => News::Clash {
            files: split(&files)?,
            with,
        },
        "check_failed" => News::CheckFailed {
            check: CheckName(check),
            printed,
            with,
        },
        "nearby" => News::Nearby {
            check: CheckName(check),
            with,
        },
        other => {
            return Err(Fault(format!(
                "the news file holds news of an unknown kind, {other}"
            )));
        }
    })
}

fn names(agents: Vec<AgentName>) -> Vec<String> {
    agents.into_iter().map(|agent| agent.0).collect()
}

fn join(items: Vec<String>) -> Vec<u8> {
    items.join("\0").into_bytes()
}

fn split(bytes: &[u8]) -> Result<Vec<String>, Fault> {
    if bytes.is_empty() {
        return Ok(vec![]);
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Fault("the news file holds a list that is not text".to_string()))?;
    Ok(text.split('\0').map(str::to_string).collect())
}

fn fault(doing: &str, error: rusqlite::Error) -> Fault {
    Fault(format!("could not {doing}: {error}"))
}
