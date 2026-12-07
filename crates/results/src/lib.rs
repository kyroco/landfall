//! The results part: keeps the result of each check by the check's name and the
//! exact inputs it read, in one SQLite file. It fills the core's `ResultStore`
//! point and is the only part that opens that file (docs/adr/ADR-0002).

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use landfall_core::{CheckName, CheckRun, Fault, Input, Known, ResultStore};
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};

/// The most runs kept for one check. The oldest go first, so a lookup of every
/// check stays well under a second however long the history grows.
const KEPT_PER_CHECK: i64 = 200;

/// The results of checks, kept in one SQLite file.
pub struct SqliteResults {
    db: Mutex<Connection>,
}

// One row per run, with its inputs packed in one value, so a lookup reads few rows.
const SCHEMA: &str = "
    PRAGMA journal_mode = WAL;
    PRAGMA synchronous = NORMAL;
    CREATE TABLE IF NOT EXISTS runs (
        id INTEGER PRIMARY KEY,
        check_name TEXT NOT NULL,
        inputs_key BLOB NOT NULL,
        inputs BLOB NOT NULL,
        passed INTEGER NOT NULL,
        printed_last TEXT NOT NULL,
        UNIQUE (check_name, inputs_key)
    );
";

impl SqliteResults {
    /// Opens the results file at `path`, making it when it is not there yet.
    pub fn open(path: &Path) -> Result<Self, Fault> {
        let db = Connection::open(path).map_err(|e| fault("open the results file", e))?;
        db.execute_batch(SCHEMA)
            .map_err(|e| fault("set up the results file", e))?;
        Ok(SqliteResults { db: Mutex::new(db) })
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        // A panic while the lock was held leaves SQLite's own data whole, so keep using it.
        self.db
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn fault(doing: &str, error: rusqlite::Error) -> Fault {
    Fault(format!("could not {doing}: {error}"))
}

/// The inputs once each, in path order, packed so the same inputs always give the same bytes.
/// Each piece is preceded by its length, so no two different sets pack the same.
fn pack(inputs: &[Input]) -> Vec<u8> {
    let mut sorted: Vec<&Input> = inputs.iter().collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    sorted.dedup_by(|a, b| a.path == b.path);
    let mut packed = vec![];
    for input in sorted {
        put(&mut packed, &input.path);
        match &input.content {
            Some(content) => {
                packed.push(1);
                put(&mut packed, content);
            }
            None => packed.push(0),
        }
    }
    packed
}

fn put(packed: &mut Vec<u8>, text: &str) {
    packed.extend_from_slice(&(text.len() as u64).to_le_bytes());
    packed.extend_from_slice(text.as_bytes());
}

/// Reads packed inputs back one at a time, as (path, content).
struct Unpack<'a>(&'a [u8]);

impl<'a> Unpack<'a> {
    fn text(&mut self) -> Option<&'a str> {
        let (len, rest) = self.0.split_first_chunk::<8>()?;
        let (text, rest) = rest.split_at_checked(u64::from_le_bytes(*len) as usize)?;
        self.0 = rest;
        std::str::from_utf8(text).ok()
    }
}

impl<'a> Iterator for Unpack<'a> {
    type Item = (&'a str, Option<&'a str>);

    fn next(&mut self) -> Option<Self::Item> {
        let path = self.text()?;
        let (&there, rest) = self.0.split_first()?;
        self.0 = rest;
        let content = if there == 1 { Some(self.text()?) } else { None };
        Some((path, content))
    }
}

impl ResultStore for SqliteResults {
    fn lookup(
        &self,
        check: &CheckName,
        read: &mut dyn FnMut(&str) -> Result<Option<String>, Fault>,
    ) -> Result<Known, Fault> {
        let db = self.db();
        let failed = |e| fault("read the results file", e);
        // Newest first, so a later run with the same inputs is the answer.
        let mut statement = db
            .prepare_cached(
                "SELECT inputs, passed, printed_last FROM runs
                 WHERE check_name = ?1 ORDER BY id DESC",
            )
            .map_err(failed)?;
        let mut rows = statement.query(params![check.0]).map_err(failed)?;
        // Many kept runs share paths, so each path is read once per lookup.
        let mut now: HashMap<String, Option<String>> = HashMap::new();
        while let Some(row) = rows.next().map_err(failed)? {
            let packed = row
                .get_ref(0)
                .and_then(|v| Ok(v.as_blob()?))
                .map_err(failed)?;
            let mut same = true;
            for (path, content) in Unpack(packed) {
                let seen = match now.get(path) {
                    Some(seen) => seen,
                    None => {
                        let seen = read(path)?;
                        now.entry(path.to_string()).or_insert(seen)
                    }
                };
                if seen.as_deref() != content {
                    same = false;
                    break;
                }
            }
            if same {
                return Ok(if row.get(1).map_err(failed)? {
                    Known::Passed
                } else {
                    Known::Failed(row.get(2).map_err(failed)?)
                });
            }
        }
        Ok(Known::Unknown)
    }

    fn keep(&self, check: &CheckName, run: &CheckRun) -> Result<(), Fault> {
        let packed = pack(&run.inputs);
        let key = Sha256::digest(&packed).to_vec();
        let db = self.db();
        // A run with the same inputs replaces the one before, and takes a new id so it is the newest.
        db.prepare_cached(
            "INSERT OR REPLACE INTO runs (check_name, inputs_key, inputs, passed, printed_last)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )
        .and_then(|mut add| {
            add.execute(params![check.0, key, packed, run.passed, run.printed_last])
        })
        .map_err(|e| fault("write the results file", e))?;
        db.prepare_cached(
            "DELETE FROM runs WHERE check_name = ?1 AND id NOT IN
             (SELECT id FROM runs WHERE check_name = ?1 ORDER BY id DESC LIMIT ?2)",
        )
        .and_then(|mut forget| forget.execute(params![check.0, KEPT_PER_CHECK]))
        .map_err(|e| fault("write the results file", e))?;
        Ok(())
    }
}
