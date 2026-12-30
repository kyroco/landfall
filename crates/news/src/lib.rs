//! The news part: keeps the reds, open and fixed, in one SQLite file, so they outlive a
//! restart of the server. It fills the core's `NewsDesk` point and is the only part that
//! opens that file (docs/adr/ADR-0009). It keeps no news for an agent (ADR-0069).

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use landfall_core::{AgentName, CheckName, CommitId, Fault, KeptRed, NewsDesk, Red};
use rusqlite::{Connection, OptionalExtension, params};

/// The reds, kept in one SQLite file.
pub struct SqliteNews {
    db: Mutex<Connection>,
}

// A news file an earlier server made may still hold a news table of news for each agent; nothing reads it now (ADR-0069).
// Lists are joined with a zero byte, which no path, agent name or reason of the fixer holds.
const SCHEMA: &str = "
    PRAGMA journal_mode = WAL;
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
        // A news file made before a red had these gains them, and one that has them refuses the second add, which is passed over.
        for column in [
            "closed_by TEXT",
            "closed_why TEXT",
            "broke_by BLOB",
            "why_left BLOB",
            "fix_landed TEXT",
        ] {
            let _ = db.execute(&format!("ALTER TABLE reds ADD COLUMN {column}"), []);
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

/// One row of the reds table: number, check, printed, landings, since, the agent
/// holding it, the landing that fixed it, who closed it as false and why, whose
/// landings broke it, why the fixer left it, and the landing its holder made to fix it, until
/// its test has run there. A red kept by an older server does not say the last three.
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
    Option<Vec<u8>>,
    Option<Vec<u8>>,
    Option<String>,
);

impl NewsDesk for SqliteNews {
    fn keep_red(&self, red: Red, since: u64) -> Result<KeptRed, Fault> {
        // One transaction, so two reports of the same check cannot both open a red.
        let mut db = self.db();
        let tx = db.transaction().map_err(|e| fault("keep a red", e))?;
        let open: Option<RedRow> = tx
            .query_row(
                "SELECT number, check_name, printed, landings, since, claimed_by, fixed, closed_by, closed_why, broke_by, why_left, fix_landed
                 FROM reds WHERE check_name = ?1 AND fixed IS NULL AND closed_by IS NULL",
                params![red.check.0],
                red_row,
            )
            .optional()
            .map_err(|e| fault("keep a red", e))?;
        let row = match open {
            // A later failure of the same check adds its landings, whose they were and what it printed to the open red, so the red says where the check fails now.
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
                broke_by,
                why_left,
                fix_landed,
            )) => {
                let landings = joined(&landings, red.landings.iter().map(|commit| &commit.0))?;
                let broke_by = joined(
                    &broke_by.unwrap_or_default(),
                    red.broke.iter().map(|agent| &agent.0),
                )?;
                // A failure seen with nothing printed, as from an agent out of time, keeps the words the red had.
                let printed = if red.printed.is_empty() {
                    printed
                } else {
                    red.printed
                };
                tx.execute(
                    "UPDATE reds SET printed = ?2, landings = ?3, broke_by = ?4 WHERE number = ?1",
                    params![number, printed, landings, broke_by],
                )
                .map_err(|e| fault("keep a red", e))?;
                (
                    number,
                    check,
                    printed,
                    landings,
                    since,
                    claimed,
                    fixed,
                    closed_by,
                    closed_why,
                    Some(broke_by),
                    why_left,
                    fix_landed,
                )
            }
            None => {
                let landings = join(red.landings.iter().map(|commit| commit.0.clone()).collect());
                let broke_by = join(red.broke.iter().map(|agent| agent.0.clone()).collect());
                tx.execute(
                    "INSERT INTO reds (check_name, printed, landings, since, broke_by)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![red.check.0, red.printed, landings, since as i64, broke_by],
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
                    Some(broke_by),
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
            let broke_by = join(kept.red.broke.iter().map(|agent| agent.0.clone()).collect());
            tx.execute(
                "INSERT INTO reds (number, check_name, printed, landings, since, claimed_by, fixed, closed_by, closed_why, broke_by, why_left, fix_landed)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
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
                    broke_by,
                    join(kept.why_left.clone()),
                    kept.fix_landed.as_ref().map(|commit| commit.0.as_str()),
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
                    "SELECT number, check_name, printed, landings, since, claimed_by, fixed, closed_by, closed_why, broke_by, why_left, fix_landed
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

    fn claim_red(
        &self,
        number: u64,
        agent: &AgentName,
        over: Option<&AgentName>,
    ) -> Result<Option<KeptRed>, Fault> {
        // One transaction, so two claims cannot both win.
        let mut db = self.db();
        let tx = db.transaction().map_err(|e| fault("claim a red", e))?;
        tx.execute(
            "UPDATE reds SET claimed_by = ?2
             WHERE number = ?1 AND (claimed_by IS NULL OR claimed_by = ?3)
               AND fixed IS NULL AND closed_by IS NULL",
            params![number as i64, agent.0, over.map(|holder| holder.0.as_str())],
        )
        .map_err(|e| fault("claim a red", e))?;
        let row: Option<RedRow> = tx
            .query_row(
                "SELECT number, check_name, printed, landings, since, claimed_by, fixed, closed_by, closed_why, broke_by, why_left, fix_landed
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
            "UPDATE reds SET closed_by = ?2, closed_why = ?3, claimed_by = NULL, fix_landed = NULL
             WHERE number = ?1 AND fixed IS NULL AND closed_by IS NULL",
            params![number as i64, by.0, why],
        )
        .map_err(|e| fault("close a red", e))?;
        let row: Option<RedRow> = tx
            .query_row(
                "SELECT number, check_name, printed, landings, since, claimed_by, fixed, closed_by, closed_why, broke_by, why_left, fix_landed
                 FROM reds WHERE number = ?1",
                params![number as i64],
                red_row,
            )
            .optional()
            .map_err(|e| fault("close a red", e))?;
        tx.commit().map_err(|e| fault("close a red", e))?;
        row.map(red_from_row).transpose()
    }

    fn fix_landed(&self, agent: &AgentName, commit: &CommitId) -> Result<(), Fault> {
        self.db()
            .execute(
                "UPDATE reds SET fix_landed = ?2 WHERE claimed_by = ?1 AND fixed IS NULL",
                params![agent.0, commit.0],
            )
            .map_err(|e| fault("keep the fix of a red", e))?;
        Ok(())
    }

    fn let_go(&self, number: u64, fix: &CommitId) -> Result<(), Fault> {
        self.db()
            .execute(
                "UPDATE reds SET claimed_by = NULL, fix_landed = NULL
                 WHERE number = ?1 AND fix_landed = ?2 AND fixed IS NULL",
                params![number as i64, fix.0],
            )
            .map_err(|e| fault("let go of a claim", e))?;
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

    fn leave_red(&self, number: u64, why: &str) -> Result<bool, Fault> {
        // One transaction, so no reason is lost to another kept at the same time.
        let mut db = self.db();
        let tx = db.transaction().map_err(|e| fault("keep a reason", e))?;
        let open: Option<Option<Vec<u8>>> = tx
            .query_row(
                "SELECT why_left FROM reds WHERE number = ?1 AND fixed IS NULL AND closed_by IS NULL",
                params![number as i64],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| fault("keep a reason", e))?;
        let Some(kept) = open else {
            return Ok(false);
        };
        let mut all = split(&kept.unwrap_or_default())?;
        all.push(why.to_string());
        tx.execute(
            "UPDATE reds SET why_left = ?2 WHERE number = ?1",
            params![number as i64, join(all)],
        )
        .map_err(|e| fault("keep a reason", e))?;
        tx.commit().map_err(|e| fault("keep a reason", e))?;
        Ok(true)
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
                     WHERE claimed_by = ?1 AND fix_landed IS NULL AND fixed IS NULL ORDER BY number",
                )
                .map_err(|e| fault("let go of a claim", e))?;
            query
                .query_map(params![holder.0], |row| row.get(0))
                .and_then(|rows| rows.collect())
                .map_err(|e| fault("let go of a claim", e))?
        };
        tx.execute(
            "UPDATE reds SET claimed_by = NULL
             WHERE claimed_by = ?1 AND fix_landed IS NULL AND fixed IS NULL",
            params![holder.0],
        )
        .map_err(|e| fault("let go of a claim", e))?;
        let mut rows: Vec<RedRow> = Vec::with_capacity(numbers.len());
        for number in numbers {
            let row = tx
                .query_row(
                    "SELECT number, check_name, printed, landings, since, claimed_by, fixed, closed_by, closed_why, broke_by, why_left, fix_landed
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
        row.get(9)?,
        row.get(10)?,
        row.get(11)?,
    ))
}

fn red_from_row(
    (
        number,
        check,
        printed,
        landings,
        since,
        claimed,
        fixed,
        closed_by,
        closed_why,
        broke_by,
        why_left,
        fix_landed,
    ): RedRow,
) -> Result<KeptRed, Fault> {
    Ok(KeptRed {
        number: number as u64,
        since: since as u64,
        red: Red {
            check: CheckName(check),
            printed,
            landings: split(&landings)?.into_iter().map(CommitId).collect(),
            broke: split(&broke_by.unwrap_or_default())?
                .into_iter()
                .map(AgentName)
                .collect(),
        },
        claimed: claimed.map(AgentName),
        fix_landed: fix_landed.map(CommitId),
        fixed: fixed.map(CommitId),
        closed: closed_by.map(|by| (AgentName(by), closed_why.unwrap_or_default())),
        why_left: split(&why_left.unwrap_or_default())?,
    })
}

/// The joined list `kept` with each of `more` it does not hold yet at its end.
fn joined<'a>(kept: &[u8], more: impl Iterator<Item = &'a String>) -> Result<Vec<u8>, Fault> {
    let mut all = split(kept)?;
    for item in more {
        if !all.contains(item) {
            all.push(item.clone());
        }
    }
    Ok(join(all))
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
