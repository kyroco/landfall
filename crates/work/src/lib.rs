//! The open work part: keeps each agent's open work in one SQLite file, so an
//! agent can hand its work in after the server starts again. It fills the
//! core's `WorkBook` point and is the only part that opens that file
//! (docs/adr/ADR-0015).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use landfall_core::{AgentName, CheckName, CommitId, Fault, Landing, OpenWork, WorkBook};
use rusqlite::{Connection, params};

/// Every agent's open work, kept in one SQLite file.
pub struct SqliteWork {
    db: Mutex<Connection>,
}

const SCHEMA: &str = "
    PRAGMA journal_mode = WAL;
    CREATE TABLE IF NOT EXISTS open_work (
        agent TEXT PRIMARY KEY,
        started TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS landed_since (
        agent TEXT NOT NULL,
        position INTEGER NOT NULL,
        landed_by TEXT NOT NULL,
        before_commit TEXT NOT NULL,
        after_commit TEXT NOT NULL,
        PRIMARY KEY (agent, position)
    );
    CREATE TABLE IF NOT EXISTS told_near (
        agent TEXT NOT NULL,
        check_name TEXT NOT NULL,
        near TEXT NOT NULL,
        PRIMARY KEY (agent, check_name, near)
    );
";

impl SqliteWork {
    /// Opens the open work file at `path`, making it when it is not there yet.
    pub fn open(path: &Path) -> Result<Self, Fault> {
        let db = Connection::open(path).map_err(|e| fault("open the open work file", e))?;
        db.execute_batch(SCHEMA)
            .map_err(|e| fault("set up the open work file", e))?;
        Ok(SqliteWork { db: Mutex::new(db) })
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        // A panic while the lock was held leaves SQLite's own data whole, so keep using it.
        self.db
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl WorkBook for SqliteWork {
    fn open_work(&self) -> Result<BTreeMap<AgentName, OpenWork>, Fault> {
        let reading = |e| fault("read the open work", e);
        let db = self.db();
        let mut open = BTreeMap::new();
        let mut query = db
            .prepare("SELECT agent, started FROM open_work")
            .map_err(reading)?;
        let rows = query
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .and_then(|rows| rows.collect::<Result<Vec<(String, String)>, _>>())
            .map_err(reading)?;
        for (agent, started) in rows {
            let work = OpenWork {
                started: CommitId(started),
                landed_since: vec![],
                told_near: Default::default(),
            };
            open.insert(AgentName(agent), work);
        }
        let mut query = db
            .prepare(
                "SELECT agent, landed_by, before_commit, after_commit
                 FROM landed_since ORDER BY agent, position",
            )
            .map_err(reading)?;
        let rows = query
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .and_then(|rows| rows.collect::<Result<Vec<(String, String, String, String)>, _>>())
            .map_err(reading)?;
        for (agent, by, before, after) in rows {
            if let Some(work) = open.get_mut(&AgentName(agent)) {
                work.landed_since.push(Landing {
                    agent: AgentName(by),
                    before: CommitId(before),
                    after: CommitId(after),
                });
            }
        }
        let mut query = db
            .prepare("SELECT agent, check_name, near FROM told_near")
            .map_err(reading)?;
        let rows = query
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .and_then(|rows| rows.collect::<Result<Vec<(String, String, String)>, _>>())
            .map_err(reading)?;
        for (agent, check, near) in rows {
            if let Some(work) = open.get_mut(&AgentName(agent)) {
                work.told_near.insert((CheckName(check), AgentName(near)));
            }
        }
        Ok(open)
    }

    fn keep(&self, open: &BTreeMap<AgentName, OpenWork>) -> Result<(), Fault> {
        let keeping = |e| fault("keep the open work", e);
        let mut db = self.db();
        // The whole of the open work is written at once, so a restart never finds half of a change.
        let tx = db.transaction().map_err(keeping)?;
        tx.execute_batch("DELETE FROM open_work; DELETE FROM landed_since; DELETE FROM told_near;")
            .map_err(keeping)?;
        for (agent, work) in open {
            tx.execute(
                "INSERT INTO open_work (agent, started) VALUES (?1, ?2)",
                params![agent.0, work.started.0],
            )
            .map_err(keeping)?;
            for (position, landing) in work.landed_since.iter().enumerate() {
                tx.execute(
                    "INSERT INTO landed_since (agent, position, landed_by, before_commit, after_commit)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        agent.0,
                        position as i64,
                        landing.agent.0,
                        landing.before.0,
                        landing.after.0
                    ],
                )
                .map_err(keeping)?;
            }
            for (check, near) in &work.told_near {
                tx.execute(
                    "INSERT INTO told_near (agent, check_name, near) VALUES (?1, ?2, ?3)",
                    params![agent.0, check.0, near.0],
                )
                .map_err(keeping)?;
            }
        }
        tx.commit().map_err(keeping)
    }
}

fn fault(doing: &str, error: rusqlite::Error) -> Fault {
    Fault(format!("could not {doing}: {error}"))
}
