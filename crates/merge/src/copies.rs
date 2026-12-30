//! Where a merge agent or a runner works: when the repository has a setup line,
//! copies of the repository are kept built and used again, one made ready when
//! the server starts, one for each that a fixing try uses up, and one more
//! whenever every copy is in use and none is being built; with no setup line,
//! each gets a fresh folder that is taken away after it.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Condvar, Mutex};
use std::time::Instant;

use landfall_core::CommitId;

use super::{
    AgentMerge, Attempt, FOLDERS, POLL, folder_git, git_raw, git_run, lock, runners, setup,
    store_git,
};

/// The built copies of the repository, and those to be built ahead of need.
#[derive(Default)]
pub(crate) struct Copies {
    held: Mutex<Held>,
    /// Told whenever a copy is asked for, handed back, or built or not built after all.
    changed: Condvar,
}

#[derive(Default)]
struct Held {
    /// Those no agent is using now, ready to be used again.
    free: Vec<PathBuf>,
    /// The commit and setup line of each to be built ahead of need, the first of them being built now.
    coming: VecDeque<(CommitId, String)>,
    /// How many wait for one that is coming, so no two wait for the same one.
    awaited: usize,
}

impl AgentMerge {
    /// The copies kept from an earlier run of the server, so a restart does not build them again.
    pub(crate) fn kept_copies(store: &Path, built: &Path) -> Copies {
        runners::end_left_running(store);
        let free = std::fs::read_dir(built)
            .map(|dir| {
                dir.filter_map(Result::ok)
                    .map(|entry| entry.path())
                    // A folder with no .git file of its own was left part way through being taken away, and git run in it would reach the repository around it.
                    .filter(|path| path.join(".git").is_file())
                    .collect()
            })
            .unwrap_or_default();
        Copies {
            held: Mutex::new(Held {
                free,
                ..Held::default()
            }),
            ..Copies::default()
        }
    }

    /// Makes one copy ready at the shared branch's newest commit, so the first run after a start finds it built.
    pub fn ready_ahead(&self) {
        // A run that comes meanwhile waits for the copy and builds no second one.
        let _running = lock(&self.running);
        // Landfall kept its copies here before 1.0.0-rc7, inside .git, and a built copy can take gigabytes.
        let _ = std::fs::remove_dir_all(self.store.with_extension("copies"));
        let Ok(tip) = self.git.tip() else {
            return;
        };
        if self.ensure_store(&tip).is_err() || self.bring(&tip, &tip).is_err() {
            (self.say)(
                "No copy was made ready ahead of need, since the commits could not be brought in.",
            );
            return;
        }
        let line = self.setup_line(&tip);
        if line.is_empty() {
            return;
        }
        self.make_ready(&line, || self.folder_at("copy", &tip, &line, &|| true));
    }

    /// Builds each copy that is to take the place of one a fixing try uses up, one after another. It never comes back, and a run that holds the turn to run can wait for what it builds, so it needs a thread of its own.
    pub fn replace_used_up(&self) {
        let mut held = lock(&self.copies.held);
        loop {
            let Some((at, line)) = held.coming.front().cloned() else {
                held = self
                    .copies
                    .changed
                    .wait(held)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                continue;
            };
            drop(held);
            self.make_ready(&line, || self.new_copy(&at));
            held = lock(&self.copies.held);
            // Counted as coming until it is handed back, so whoever waits for it never misses it.
            held.coming.pop_front();
            self.copies.changed.notify_all();
        }
    }

    /// Runs the setup `line` in the copy that `make` hands over, and keeps it to be used, saying how it went.
    fn make_ready(&self, line: &str, make: impl FnOnce() -> Result<PathBuf, Attempt>) {
        let started = Instant::now();
        let folder = match make() {
            Ok(folder) => folder,
            Err(_) => {
                (self.say)(
                    "No copy was made ready ahead of need, since its folder could not be made.",
                );
                return;
            }
        };
        let ran = setup::run_setup(&folder, line, &self.store, self.limit, self.say);
        match &ran {
            Ok(_) => (self.say)(&format!(
                "A copy of the repository was made ready ahead of need, in {} seconds.",
                started.elapsed().as_secs()
            )),
            Err(Attempt::Failed(reason)) => (self.say)(&format!(
                "No copy was made ready ahead of need, since {reason}."
            )),
            Err(Attempt::Stop(_)) => (self.say)(
                "No copy was made ready ahead of need, since its folder could not be read.",
            ),
        }
        self.hand_back(&folder, line, ran.is_ok());
    }

    /// Takes a copy that is ready, or waits for one that is being built; nothing when every copy is in use and none is coming for it. Fails when it is no longer `needed` while it waits. One a fixing try takes is replaced at once, since it is thrown away after the try.
    fn free_copy(
        &self,
        kind: &str,
        at: &CommitId,
        line: &str,
        needed: &dyn Fn() -> bool,
    ) -> Result<Option<PathBuf>, Attempt> {
        let mut held = lock(&self.copies.held);
        held.awaited += 1;
        while held.free.is_empty() && held.coming.len() >= held.awaited {
            if !needed() {
                held.awaited -= 1;
                return Err(Attempt::Failed("its folder is not needed now".to_string()));
            }
            // Looked at again now and then, since nothing tells it that it is no longer needed.
            held = self
                .copies
                .changed
                .wait_timeout(held, POLL)
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
        held.awaited -= 1;
        let copy = held.free.pop();
        if copy.is_some() && kind == "fix" {
            held.coming.push_back((at.clone(), line.to_string()));
            self.copies.changed.notify_all();
        }
        Ok(copy)
    }

    /// A folder at `at` for a `kind` agent: with a setup line, a kept copy brought to `at`, or a new one when every copy is in use and none is being built; with none, a fresh folder. Fails when it is no longer `needed` while it waits for one.
    pub(crate) fn folder_at(
        &self,
        kind: &str,
        at: &CommitId,
        line: &str,
        needed: &dyn Fn() -> bool,
    ) -> Result<PathBuf, Attempt> {
        if line.is_empty() {
            let pid = std::process::id();
            // A server that was stopped during a check leaves its folder behind, and a later one can get the same process id, so a name in use is passed over.
            let mut number = FOLDERS.fetch_add(1, Ordering::Relaxed);
            let named = |number: usize| {
                std::env::temp_dir().join(format!("landfall-{kind}-{pid}-{number}"))
            };
            while named(number).exists() {
                number = FOLDERS.fetch_add(1, Ordering::Relaxed);
            }
            let folder = named(number);
            return self.add(&folder, at).map(|_| folder);
        }
        if let Some(copy) = self.free_copy(kind, at, line, needed)? {
            // A copy that lost its .git file is not reset, since git run in it would reach the repository around it.
            let whole = copy.join(".git").is_file();
            runners::mark_in_use(&self.store, &copy);
            // Reset and clean keep what git ignores, which is where a build leaves its output.
            let moved = whole
                && git_run(
                    folder_git(&self.store, &copy),
                    &["reset", "-q", "--hard", &at.0],
                    None,
                )
                .and_then(|_| {
                    git_run(
                        folder_git(&self.store, &copy),
                        &["clean", "-q", "-f", "-d"],
                        None,
                    )
                })
                .is_ok();
            if moved {
                return Ok(copy);
            }
            self.remove(&copy);
        } else {
            (self.say)("Every ready copy of the repository is in use, so one more is made ready.");
        }
        self.new_copy(at)
    }

    /// A new copy at `at`, with nothing built in it yet.
    fn new_copy(&self, at: &CommitId) -> Result<PathBuf, Attempt> {
        let pid = std::process::id();
        let mut number = FOLDERS.fetch_add(1, Ordering::Relaxed);
        // A kept copy from an earlier run of the server can carry the same name, and is in use, so the next free name is taken.
        while self.built.join(format!("copy-{pid}-{number}")).exists() {
            number = FOLDERS.fetch_add(1, Ordering::Relaxed);
        }
        let folder = self.built.join(format!("copy-{pid}-{number}"));
        self.add(&folder, at).map(|_| folder)
    }

    /// Takes away every kept copy, since a repository with no setup line uses none.
    pub(crate) fn remove_copies(&self) {
        let kept: Vec<PathBuf> = std::mem::take(&mut lock(&self.copies.held).free);
        if kept.is_empty() {
            return;
        }
        for copy in &kept {
            self.remove(copy);
        }
        (self.say)(&format!(
            "{} built copies of the repository were taken away, since it needs no setup now.",
            kept.len()
        ));
    }

    /// Hands a folder back after its agent: a copy whose agent ended well is kept to be used again, and any other folder is taken away.
    pub(crate) fn hand_back(&self, folder: &Path, line: &str, ended_well: bool) {
        if !line.is_empty() && ended_well {
            let _ = std::fs::remove_file(runners::in_use(&self.store, folder));
            lock(&self.copies.held).free.push(folder.to_path_buf());
            self.copies.changed.notify_all();
        } else {
            self.remove(folder);
        }
    }

    /// Makes `folder` a worktree of the store at `at`, taking it away again when that fails.
    fn add(&self, folder: &Path, at: &CommitId) -> Result<(), Attempt> {
        // Written down before git makes it, since checking out a large repository takes a while.
        runners::mark_in_use(&self.store, folder);
        let path = folder.to_string_lossy().into_owned();
        git_run(
            store_git(&self.store),
            &["worktree", "add", "-q", "--detach", &path, &at.0],
            None,
        )
        .map(|_| ())
        .map_err(|_| {
            self.remove(folder);
            Attempt::Failed("its folder could not be made".to_string())
        })
    }

    /// Takes `folder` away, with what git knows of it.
    fn remove(&self, folder: &Path) {
        let path = folder.to_string_lossy().into_owned();
        let _ = git_raw(
            store_git(&self.store),
            &["worktree", "remove", "--force", &path],
            None,
        );
        // A copy left half made by a server that was stopped is not a worktree git can remove.
        let _ = std::fs::remove_dir_all(folder);
        let _ = git_raw(store_git(&self.store), &["worktree", "prune"], None);
        let _ = std::fs::remove_file(runners::in_use(&self.store, folder));
    }
}
