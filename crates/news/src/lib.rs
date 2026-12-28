//! The news part: keeps each agent's news and the reds, open and fixed, in one SQLite file, so
//! news waiting for an agent outlives a restart of the server. It fills the core's
//! `NewsDesk` point and is the only part that opens that file (docs/adr/ADR-0009).

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use landfall_core::{AgentName, CheckName, CommitId, Fault, KeptRed, News, NewsDesk, Red};
use rusqlite::{Connection, OptionalExtension, params};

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
    CREATE TABLE IF NOT EXISTS reds (
        number INTEGER PRIMARY KEY,
        check_name TEXT NOT NULL,
        printed TEXT NOT NULL,
        landings BLOB NOT NULL,
        since INTEGER NOT NULL,
        claimed_by TEXT,
        fixed TEXT
    );
";

impl SqliteNews {
    /// Opens the news file at `path`, making it when it is not there yet.
    pub fn open(path: &Path) -> Result<Self, Fault> {
        let db = Connection::open(path).map_err(|e| fault("open the news file", e))?;
        db.execute_batch(SCHEMA)
            .map_err(|e| fault("set up the news file", e))?;
        // A news file made before a red could be closed gains the two columns, and one that has them refuses the second add, which is passed over.
        for column in ["closed_by", "closed_why"] {
            let _ = db.execute(&format!("ALTER TABLE reds ADD COLUMN {column} TEXT"), []);
        }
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

/// One row of the reds table: number, check, printed, landings, since, the agent
/// holding it, the landing that fixed it, and who closed it as false and why.
type RedRow = (
    i64,
    String,
    String,
    Vec<u8>,
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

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
        rows.into_iter()
            // An earlier server also kept news of failed checks and of agents near each other, which no agent now acts on.
            .filter(|(kind, ..)| !["check_failed", "nearby"].contains(&kind.as_str()))
            .map(from_row)
            .collect()
    }

    fn keep_red(&self, red: Red, since: u64) -> Result<KeptRed, Fault> {
        // One transaction, so two reports of the same check cannot both open a red.
        let mut db = self.db();
        let tx = db.transaction().map_err(|e| fault("keep a red", e))?;
        let open: Option<RedRow> = tx
            .query_row(
                "SELECT number, check_name, printed, landings, since, claimed_by, fixed, closed_by, closed_why
                 FROM reds WHERE check_name = ?1 AND fixed IS NULL AND closed_by IS NULL",
                params![red.check.0],
                red_row,
            )
            .optional()
            .map_err(|e| fault("keep a red", e))?;
        let row = match open {
            // A later failure of the same check adds its landings and what it printed to the open red, so the red says where the check fails now.
            Some((
                number,
                check,
                printed,
                landings,
                since,
                claimed,
                fixed,
                closed_by,
                closed_why,
            )) => {
                let mut all = split(&landings)?;
                for landing in &red.landings {
                    if !all.contains(&landing.0) {
                        all.push(landing.0.clone());
                    }
                }
                let landings = join(all);
                // A failure seen with nothing printed, as from an agent out of time, keeps the words the red had.
                let printed = if red.printed.is_empty() {
                    printed
                } else {
                    red.printed
                };
                tx.execute(
                    "UPDATE reds SET printed = ?2, landings = ?3 WHERE number = ?1",
                    params![number, printed, landings],
                )
                .map_err(|e| fault("keep a red", e))?;
                (
                    number, check, printed, landings, since, claimed, fixed, closed_by, closed_why,
                )
            }
            None => {
                let landings = join(red.landings.iter().map(|commit| commit.0.clone()).collect());
                tx.execute(
                    "INSERT INTO reds (check_name, printed, landings, since)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![red.check.0, red.printed, landings, since as i64],
                )
                .map_err(|e| fault("keep a red", e))?;
                (
                    tx.last_insert_rowid(),
                    red.check.0,
                    red.printed,
                    landings,
                    since as i64,
                    None,
                    None,
                    None,
                    None,
                )
            }
        };
        tx.commit().map_err(|e| fault("keep a red", e))?;
        red_from_row(row)
    }

    fn take_reds(&self, reds: &[KeptRed]) -> Result<(), Fault> {
        // One transaction, so no red is ever read while some are gone.
        let mut db = self.db();
        let tx = db.transaction().map_err(|e| fault("take in the reds", e))?;
        tx.execute("DELETE FROM reds", [])
            .map_err(|e| fault("take in the reds", e))?;
        for kept in reds {
            let landings = join(
                kept.red
                    .landings
                    .iter()
                    .map(|commit| commit.0.clone())
                    .collect(),
            );
            tx.execute(
                "INSERT INTO reds (number, check_name, printed, landings, since, claimed_by, fixed, closed_by, closed_why)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    kept.number as i64,
                    kept.red.check.0,
                    kept.red.printed,
                    landings,
                    kept.since as i64,
                    kept.claimed.as_ref().map(|agent| agent.0.as_str()),
                    kept.fixed.as_ref().map(|commit| commit.0.as_str()),
                    kept.closed.as_ref().map(|(by, _)| by.0.as_str()),
                    kept.closed.as_ref().map(|(_, why)| why.as_str()),
                ],
            )
            .map_err(|e| fault("take in the reds", e))?;
        }
        tx.commit().map_err(|e| fault("take in the reds", e))
    }

    fn reds(&self) -> Result<Vec<KeptRed>, Fault> {
        let db = self.db();
        let rows: Vec<RedRow> = {
            let mut query = db
                .prepare(
                    "SELECT number, check_name, printed, landings, since, claimed_by, fixed, closed_by, closed_why
                     FROM reds ORDER BY number",
                )
                .map_err(|e| fault("read the reds", e))?;
            query
                .query_map([], red_row)
                .and_then(|rows| rows.collect())
                .map_err(|e| fault("read the reds", e))?
        };
        rows.into_iter().map(red_from_row).collect()
    }

    fn claim_red(&self, number: u64, agent: &AgentName) -> Result<Option<KeptRed>, Fault> {
        // One transaction, so two claims cannot both win.
        let mut db = self.db();
        let tx = db.transaction().map_err(|e| fault("claim a red", e))?;
        tx.execute(
            "UPDATE reds SET claimed_by = ?2
             WHERE number = ?1 AND claimed_by IS NULL AND fixed IS NULL AND closed_by IS NULL",
            params![number as i64, agent.0],
        )
        .map_err(|e| fault("claim a red", e))?;
        let row: Option<RedRow> = tx
            .query_row(
                "SELECT number, check_name, printed, landings, since, claimed_by, fixed, closed_by, closed_why
                 FROM reds WHERE number = ?1",
                params![number as i64],
                red_row,
            )
            .optional()
            .map_err(|e| fault("claim a red", e))?;
        tx.commit().map_err(|e| fault("claim a red", e))?;
        row.map(red_from_row).transpose()
    }

    fn close_red(&self, number: u64, by: &AgentName, why: &str) -> Result<Option<KeptRed>, Fault> {
        // One transaction, so a close and a claim of the same red cannot both win.
        let mut db = self.db();
        let tx = db.transaction().map_err(|e| fault("close a red", e))?;
        // A closed red is held by no one, so a landing of its old holder marks nothing fixed.
        tx.execute(
            "UPDATE reds SET closed_by = ?2, closed_why = ?3, claimed_by = NULL
             WHERE number = ?1 AND fixed IS NULL AND closed_by IS NULL",
            params![number as i64, by.0, why],
        )
        .map_err(|e| fault("close a red", e))?;
        let row: Option<RedRow> = tx
            .query_row(
                "SELECT number, check_name, printed, landings, since, claimed_by, fixed, closed_by, closed_why
                 FROM reds WHERE number = ?1",
                params![number as i64],
                red_row,
            )
            .optional()
            .map_err(|e| fault("close a red", e))?;
        tx.commit().map_err(|e| fault("close a red", e))?;
        row.map(red_from_row).transpose()
    }

    fn fix_reds(&self, agent: &AgentName, commit: &CommitId) -> Result<(), Fault> {
        self.db()
            .execute(
                "UPDATE reds SET fixed = ?2 WHERE claimed_by = ?1 AND fixed IS NULL",
                params![agent.0, commit.0],
            )
            .map_err(|e| fault("mark a red fixed", e))?;
        Ok(())
    }

    fn fix_red(&self, number: u64, commit: &CommitId) -> Result<(), Fault> {
        self.db()
            .execute(
                "UPDATE reds SET fixed = ?2 WHERE number = ?1 AND fixed IS NULL AND closed_by IS NULL",
                params![number as i64, commit.0],
            )
            .map_err(|e| fault("mark a red fixed", e))?;
        Ok(())
    }

    fn release_reds(&self, holder: &AgentName) -> Result<Vec<KeptRed>, Fault> {
        // One transaction, so a red cannot be claimed between the list and the release.
        let mut db = self.db();
        let tx = db
            .transaction()
            .map_err(|e| fault("let go of a claim", e))?;
        let numbers: Vec<i64> = {
            let mut query = tx
                .prepare(
                    "SELECT number FROM reds
                     WHERE claimed_by = ?1 AND fixed IS NULL ORDER BY number",
                )
                .map_err(|e| fault("let go of a claim", e))?;
            query
                .query_map(params![holder.0], |row| row.get(0))
                .and_then(|rows| rows.collect())
                .map_err(|e| fault("let go of a claim", e))?
        };
        tx.execute(
            "UPDATE reds SET claimed_by = NULL WHERE claimed_by = ?1 AND fixed IS NULL",
            params![holder.0],
        )
        .map_err(|e| fault("let go of a claim", e))?;
        let mut rows: Vec<RedRow> = Vec::with_capacity(numbers.len());
        for number in numbers {
            let row = tx
                .query_row(
                    "SELECT number, check_name, printed, landings, since, claimed_by, fixed, closed_by, closed_why
                     FROM reds WHERE number = ?1",
                    params![number],
                    red_row,
                )
                .map_err(|e| fault("let go of a claim", e))?;
            rows.push(row);
        }
        tx.commit().map_err(|e| fault("let go of a claim", e))?;
        rows.into_iter().map(red_from_row).collect()
    }
}

fn red_row(row: &rusqlite::Row) -> rusqlite::Result<RedRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
    ))
}

fn red_from_row(
    (number, check, printed, landings, since, claimed, fixed, closed_by, closed_why): RedRow,
) -> Result<KeptRed, Fault> {
    Ok(KeptRed {
        number: number as u64,
        since: since as u64,
        red: Red {
            check: CheckName(check),
            printed,
            landings: split(&landings)?.into_iter().map(CommitId).collect(),
        },
        claimed: claimed.map(AgentName),
        fixed: fixed.map(CommitId),
        closed: closed_by.map(|by| (AgentName(by), closed_why.unwrap_or_default())),
    })
}

fn to_row(news: News) -> Row {
    let none = String::new;
    match news {
        News::Clash { files, with } => (
            "clash".into(),
            none(),
            none(),
            none(),
            join(files),
            join(names(with)),
        ),
    }
}

fn from_row((kind, _commit, _check, _printed, files, with): Row) -> Result<News, Fault> {
    let with = split(&with)?.into_iter().map(AgentName).collect();
    Ok(match kind.as_str() {
        "clash" => News::Clash {
            files: split(&files)?,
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
