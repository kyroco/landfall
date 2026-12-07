//! The results part: keeps the result of each check by the check's name and the
//! exact inputs it read, in one SQLite file. It fills the core's `ResultStore`
//! point and is the only part that opens that file (docs/adr/ADR-0003).

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use landfall_core::{CheckName, CheckRun, Fault, Input, Known, ResultStore};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

/// The results of checks, kept in one SQLite file.
pub struct SqliteResults {
    db: Mutex<Connection>,
}

// A run is found by a key of its exact inputs. A check's runs fall into a few
// sets of paths read, so a lookup reads each set's paths now, makes the key, and
// asks for it: its time follows the number of sets, not the number of runs.
const SCHEMA: &str = "
    PRAGMA journal_mode = WAL;
    PRAGMA synchronous = NORMAL;
    CREATE TABLE IF NOT EXISTS runs (
        id INTEGER PRIMARY KEY,
        check_name TEXT NOT NULL,
        inputs_key BLOB NOT NULL,
        passed INTEGER NOT NULL,
        printed_last TEXT NOT NULL,
        UNIQUE (check_name, inputs_key)
    );
    CREATE TABLE IF NOT EXISTS read_sets (
        check_name TEXT NOT NULL,
        paths_key BLOB NOT NULL,
        paths BLOB NOT NULL,
        UNIQUE (check_name, paths_key)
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

/// The key of a set of inputs given in path order. Each piece is preceded by its
/// length, so no two different sets give the same bytes.
fn inputs_key<'a>(inputs: impl Iterator<Item = (&'a str, Option<&'a str>)>) -> Vec<u8> {
    let mut hash = Sha256::new();
    for (path, content) in inputs {
        hash.update((path.len() as u64).to_le_bytes());
        hash.update(path.as_bytes());
        match content {
            Some(content) => {
                hash.update([1]);
                hash.update((content.len() as u64).to_le_bytes());
                hash.update(content.as_bytes());
            }
            None => hash.update([0]),
        }
    }
    hash.finalize().to_vec()
}

/// Each path ended by a zero byte, which no path can hold, so a set of paths is one value.
fn pack_paths(paths: &[&str]) -> String {
    paths.iter().map(|path| format!("{path}\0")).collect()
}

impl ResultStore for SqliteResults {
    fn lookup(
        &self,
        check: &CheckName,
        read: &mut dyn FnMut(&str) -> Result<Option<String>, Fault>,
    ) -> Result<Known, Fault> {
        let db = self.db();
        let failed = |e| fault("read the results file", e);
        let read_sets: Vec<String> = db
            .prepare_cached("SELECT paths FROM read_sets WHERE check_name = ?1")
            .and_then(|mut sets| {
                sets.query_map(params![check.0], |row| row.get(0))?
                    .collect()
            })
            .map_err(failed)?;
        // Read sets share most paths, so each path is read once per lookup.
        let mut now: HashMap<String, Option<String>> = HashMap::new();
        let mut newest: Option<(i64, bool, String, &str)> = None;
        for paths in &read_sets {
            let set = paths.as_str();
            let paths: Vec<&str> = set.split_terminator('\0').collect();
            for path in &paths {
                if !now.contains_key(*path) {
                    now.insert(path.to_string(), read(path)?);
                }
            }
            let key = inputs_key(paths.iter().map(|path| (*path, now[*path].as_deref())));
            let found: Option<(i64, bool, String)> = db
                .prepare_cached(
                    "SELECT id, passed, printed_last FROM runs
                     WHERE check_name = ?1 AND inputs_key = ?2",
                )
                .and_then(|mut run| {
                    run.query_row(params![check.0, key], |row| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                    })
                    .optional()
                })
                .map_err(failed)?;
            // When runs of two read sets both match, the newer is the answer.
            if let Some((id, passed, printed)) = found
                && newest.as_ref().is_none_or(|kept| id > kept.0)
            {
                newest = Some((id, passed, printed, set));
            }
        }
        Ok(match newest {
            None => Known::Unknown,
            Some((_, true, _, _)) => Known::Passed,
            Some((_, false, printed, set)) => Known::Failed {
                printed,
                read: set.split_terminator('\0').map(String::from).collect(),
            },
        })
    }

    fn keep(&self, check: &CheckName, run: &CheckRun) -> Result<(), Fault> {
        let mut inputs: Vec<&Input> = run.inputs.iter().collect();
        inputs.sort_by(|a, b| a.path.cmp(&b.path));
        inputs.dedup_by(|a, b| a.path == b.path);
        let paths: Vec<&str> = inputs.iter().map(|input| input.path.as_str()).collect();
        let key = inputs_key(
            inputs
                .iter()
                .map(|input| (input.path.as_str(), input.content.as_deref())),
        );
        let paths = pack_paths(&paths);
        let paths_key = Sha256::digest(paths.as_bytes()).to_vec();
        let mut db = self.db();
        let write = |e| fault("write the results file", e);
        let tx = db.transaction().map_err(write)?;
        // A run with the same inputs replaces the one before, and takes a new id so it is the newest.
        tx.execute(
            "INSERT OR REPLACE INTO runs (check_name, inputs_key, passed, printed_last)
             VALUES (?1, ?2, ?3, ?4)",
            params![check.0, key, run.passed, run.printed_last],
        )
        .map_err(write)?;
        tx.execute(
            "INSERT OR IGNORE INTO read_sets (check_name, paths_key, paths) VALUES (?1, ?2, ?3)",
            params![check.0, paths_key, paths],
        )
        .map_err(write)?;
        tx.commit().map_err(write)
    }
}
