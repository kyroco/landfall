//! The results part: keeps the result of each check by the check's name and the
//! exact inputs it read, in one SQLite file. It fills the core's `ResultStore`
//! point and is the only part that opens that file (docs/adr/ADR-0003).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use landfall_core::{CheckName, CheckRun, Fault, Input, Known, ResultStore, counted};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

/// The results of checks, kept in one SQLite file.
pub struct SqliteResults {
    db: Mutex<Connection>,
    path: PathBuf,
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
        Ok(SqliteResults {
            db: Mutex::new(db),
            path: path.to_path_buf(),
        })
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        // A panic while the lock was held leaves SQLite's own data whole, so keep using it.
        self.db
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// A file of its own in the temporary folder, for passing a whole results file in or out.
fn passing_file() -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    std::env::temp_dir().join(format!(
        "landfall-results-{}-{}.sqlite",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ))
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

// A path only looked at is marked in its read set, since for a folder or link only its kind counts.
const OPENED: char = '=';
const LOOKED: char = '~';

/// Each path after its mark and ended by a zero byte, which no path can hold, so a set of paths is one value.
fn pack_paths(inputs: &[&Input]) -> String {
    inputs
        .iter()
        .map(|input| {
            let mark = if input.looked { LOOKED } else { OPENED };
            format!("{mark}{}\0", input.path)
        })
        .collect()
}

/// The paths of a packed read set, each with whether it was only looked at.
fn unpack_paths(set: &str) -> impl Iterator<Item = (&str, bool)> {
    set.split_terminator('\0')
        .map(|entry| (&entry[LOOKED.len_utf8()..], entry.starts_with(LOOKED)))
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
        for set in &read_sets {
            let set = set.as_str();
            for (path, _) in unpack_paths(set) {
                if !now.contains_key(path) {
                    now.insert(path.to_string(), read(path)?);
                }
            }
            let key = inputs_key(
                unpack_paths(set)
                    .map(|(path, looked)| (path, counted(now[path].as_deref(), looked))),
            );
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
        let Some((_, passed, printed, set)) = newest else {
            return Ok(Known::Unknown);
        };
        let read = unpack_paths(set)
            .map(|(path, looked)| Input {
                path: path.to_string(),
                content: now[path].clone(),
                looked,
            })
            .collect();
        Ok(if passed {
            Known::Passed { read }
        } else {
            Known::Failed { printed, read }
        })
    }

    fn keep(&self, check: &CheckName, run: &CheckRun) -> Result<(), Fault> {
        let mut inputs: Vec<&Input> = run.inputs.iter().collect();
        // A path both opened and looked at keeps the opened input, which sorts first.
        inputs.sort_by(|a, b| (&a.path, a.looked).cmp(&(&b.path, b.looked)));
        inputs.dedup_by(|a, b| a.path == b.path);
        let key = inputs_key(inputs.iter().map(|input| {
            let content = counted(input.content.as_deref(), input.looked);
            (input.path.as_str(), content)
        }));
        let paths = pack_paths(&inputs);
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

    fn take_in(&self, bytes: &[u8]) -> Result<(), Fault> {
        let copy = passing_file();
        // A new file of its own, so the remote's bytes never go through a name someone else made.
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&copy)
            .and_then(|mut file| std::io::Write::write_all(&mut file, bytes))
            .map_err(|e| Fault(format!("could not write the results to take in: {e}")))?;
        let taken = (|| {
            let copy_text = copy.to_str().ok_or_else(|| {
                Fault("the folder for passing files is not named in UTF-8".to_string())
            })?;
            let mut db = self.db();
            let take = |e| fault("take in the results", e);
            // The file comes from the remote, so nothing in its schema is trusted to run.
            db.execute_batch("PRAGMA trusted_schema = OFF")
                .map_err(take)?;
            db.execute("ATTACH DATABASE ?1 AS theirs", params![copy_text])
                .map_err(take)?;
            // A run both keep on the same inputs keeps this store's own.
            let merged = db.transaction().and_then(|tx| {
                tx.execute(
                    "INSERT OR IGNORE INTO runs (check_name, inputs_key, passed, printed_last)
                     SELECT check_name, inputs_key, passed, printed_last FROM theirs.runs ORDER BY id",
                    [],
                )?;
                tx.execute(
                    "INSERT OR IGNORE INTO read_sets (check_name, paths_key, paths)
                     SELECT check_name, paths_key, paths FROM theirs.read_sets",
                    [],
                )?;
                tx.commit()
            });
            let detached = db.execute("DETACH DATABASE theirs", []);
            merged.map_err(take)?;
            detached.map_err(take)?;
            Ok(())
        })();
        let _ = std::fs::remove_file(&copy);
        taken
    }

    fn take_away(&self) -> Result<(), Fault> {
        let mut db = self.db();
        let empty =
            Connection::open_in_memory().map_err(|e| fault("let go of the results file", e))?;
        // Closing the file's own connection lets SQLite fold its write-ahead log in, so all of it can go.
        std::mem::replace(&mut *db, empty)
            .close()
            .map_err(|(_, e)| fault("close the results file", e))?;
        for side in ["", "-wal", "-shm", "-journal"] {
            let path = PathBuf::from(format!("{}{side}", self.path.display()));
            match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(Fault(format!(
                        "could not take away {}: {e}",
                        path.display()
                    )));
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn export(&self) -> Result<Vec<u8>, Fault> {
        let copy = passing_file();
        let copy_text = copy.to_str().ok_or_else(|| {
            Fault("the folder for passing files is not named in UTF-8".to_string())
        })?;
        // VACUUM INTO writes one whole file without the write-ahead log beside it, which an agent can open as it is.
        self.db()
            .execute("VACUUM INTO ?1", params![copy_text])
            .map_err(|e| fault("copy the results file", e))?;
        let bytes = std::fs::read(&copy)
            .map_err(|e| Fault(format!("could not read the copy of the results file: {e}")));
        let _ = std::fs::remove_file(&copy);
        bytes
    }
}
