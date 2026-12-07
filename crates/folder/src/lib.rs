//! Giving an agent its files on Linux. The agent gets a folder holding a commit's
//! files, and every command run through `AgentFiles::run` comes back with the
//! list of what it read inside the folder: each file it opened, each folder it
//! listed, each name it only looked at, and each path it asked for that was not there.
//!
//! The folder is a FUSE mount over a plain git checkout kept beside it. Reads and
//! writes of file contents go straight to the checkout through the kernel, so only
//! looking up a name, opening and listing pass through this crate, and that is where
//! the notes are taken.

#![cfg(target_os = "linux")]

mod checkout;
mod mount;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard};

use landfall_core::{AgentFiles, AgentName, CommitId, Fault, Folder, FolderRun, Input};

/// Folders for the agents on this machine, each holding a commit of one repository.
pub struct LinuxFolders {
    source: Source,
    root: PathBuf,
    served: Mutex<HashMap<AgentName, mount::Served>>,
}

/// Where a folder's commits come from.
enum Source {
    /// A repository this machine can clone, by path or URL.
    Clone(String),
    /// Only the packs the server sends, kept in a copy of the repository under
    /// the root, whose branch of this name the folders work on.
    Packs(String),
}

impl LinuxFolders {
    /// Folders made from the repository at `source` (a path or a URL git can
    /// clone), each one placed under `root`.
    pub fn new(source: impl Into<String>, root: impl Into<PathBuf>) -> Self {
        LinuxFolders {
            source: Source::Clone(source.into()),
            root: root.into(),
            served: Mutex::new(HashMap::new()),
        }
    }

    /// Folders made only from the packs the server sends with each folder, for
    /// a machine that cannot clone the server's repository, placed under `root`
    /// and working on the branch named `branch`.
    pub fn from_packs(branch: impl Into<String>, root: impl Into<PathBuf>) -> Self {
        LinuxFolders {
            source: Source::Packs(branch.into()),
            root: root.into(),
            served: Mutex::new(HashMap::new()),
        }
    }

    fn served(&self) -> MutexGuard<'_, HashMap<AgentName, mount::Served>> {
        // A panic while the lock was held leaves the map whole, so keep using it.
        self.served
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn places(&self, agent: &AgentName) -> Result<(PathBuf, PathBuf), Fault> {
        let (name, root) = match agent.landing_of() {
            // A name starting with a dot is never an agent's, so landing folders never meet an agent's own.
            Some(owner) => (owner.0, self.root.join(".landing")),
            None => (agent.0.clone(), self.root.clone()),
        };
        // The name becomes a folder name, so it must not climb out of the root or hide.
        if name.is_empty() || name.starts_with('.') || name.contains('/') || name.contains('\0') {
            return Err(Fault(format!(
                "the agent name {:?} cannot be a folder name",
                agent.0
            )));
        }
        Ok((root.join(&name), root.join(".landfall").join(&name)))
    }
}

impl LinuxFolders {
    fn give_from(
        &self,
        agent: &AgentName,
        at: &CommitId,
        pack: Option<&[u8]>,
    ) -> Result<Folder, Fault> {
        let (folder, checkout) = self.places(agent)?;
        let mut served = self.served();
        // Starting work again gives a fresh folder, so the old one is taken down first.
        if let Some(old) = served.remove(agent) {
            old.stop()?;
        }
        if checkout.exists() {
            std::fs::remove_dir_all(&checkout)
                .map_err(|e| fault("could not clear the old checkout", &checkout, e))?;
        }
        match &self.source {
            Source::Clone(source) => checkout::clone_at(source, &checkout, at, pack)?,
            Source::Packs(branch) => {
                // One copy per agent, so two helpers sharing a root never write one copy at once.
                let owner = agent.landing_of().unwrap_or_else(|| agent.clone());
                // Names starting with a dot are never an agent's, so the copy never meets a folder.
                let copy = self
                    .root
                    .join(".landfall")
                    .join(format!(".copy-{}", owner.0));
                checkout::keep(&copy, branch, at, pack.unwrap_or_default())?;
                checkout::clone_at(&copy.to_string_lossy(), &checkout, at, None)?;
            }
        }
        self.serve(&mut served, agent, &checkout, &folder)?;
        Ok(Folder(folder.to_string_lossy().into_owned()))
    }

    fn serve(
        &self,
        served: &mut HashMap<AgentName, mount::Served>,
        agent: &AgentName,
        checkout: &Path,
        folder: &Path,
    ) -> Result<(), Fault> {
        // A helper that stopped without taking its folder down leaves a mount nobody serves, which blocks a new one.
        let_go(folder);
        std::fs::create_dir_all(folder)
            .map_err(|e| fault("could not make the folder", folder, e))?;
        let mounted = mount::Served::start(checkout, folder)?;
        served.insert(agent.clone(), mounted);
        Ok(())
    }

    /// The agent's checkout, serving its folder again first when a helper
    /// started again finds the checkout an earlier one left.
    fn checkout(&self, agent: &AgentName) -> Result<PathBuf, Fault> {
        let (folder, checkout) = self.places(agent)?;
        let mut served = self.served();
        if !served.contains_key(agent) {
            if !checkout.join(".git").exists() {
                return Err(no_folder(agent));
            }
            self.serve(&mut served, agent, &checkout, &folder)?;
        }
        Ok(checkout)
    }
}

/// Takes down a mount at `folder` that no running program serves.
fn let_go(folder: &Path) {
    let mounts = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    let point = folder.to_string_lossy();
    if !mounts
        .lines()
        .any(|line| line.split(' ').nth(1) == Some(&*point))
    {
        return;
    }
    // Whichever way this machine allows; a mount left in place makes the next step fail and say so.
    let Ok(c_point) = std::ffi::CString::new(point.as_bytes()) else {
        return;
    };
    // SAFETY: umount2 reads only the path it is given, which lives until the call returns.
    if unsafe { libc::umount2(c_point.as_ptr(), libc::MNT_DETACH) } == 0 {
        return;
    }
    for program in ["fusermount3", "fusermount"] {
        let released = Command::new(program)
            .args(["-u", "-z"])
            .arg(folder)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        if released.is_ok_and(|status| status.success()) {
            return;
        }
    }
}

impl AgentFiles for LinuxFolders {
    fn give(&self, agent: &AgentName, at: &CommitId) -> Result<Folder, Fault> {
        self.give_from(agent, at, None)
    }

    fn give_with(&self, agent: &AgentName, at: &CommitId, pack: &[u8]) -> Result<Folder, Fault> {
        self.give_from(agent, at, Some(pack))
    }

    fn handed_in(&self, agent: &AgentName) -> Result<CommitId, Fault> {
        checkout::head(&self.checkout(agent)?)
    }

    fn content(&self, agent: &AgentName, path: &str) -> Result<Option<String>, Fault> {
        checkout::content(&self.checkout(agent)?, path)
    }

    fn read(&self, agent: &AgentName, path: &str) -> Result<Option<Vec<u8>>, Fault> {
        checkout::read(&self.checkout(agent)?, path)
    }

    fn run(&self, agent: &AgentName, command: &mut Command) -> Result<FolderRun, Fault> {
        self.checkout(agent)?;
        let served = self.served();
        let folder = served
            .get(agent)
            .ok_or_else(|| no_folder(agent))?
            .clone_handle();
        // The lock is let go so other agents' folders keep working while this command runs.
        drop(served);
        let (status, reads) = folder.run(command)?;
        let (_, checkout) = self.places(agent)?;
        let every = reads.opened.iter().chain(&reads.listed);
        let every = every.chain(&reads.looked).chain(&reads.missing);
        // A path git ignores is build output or local to this machine, which a fresh folder lacks, so it is no input (ADR-0011).
        let (ignored, rules) = checkout::ignored(&checkout, every)?;
        let mut inputs = Vec::new();
        let read = reads.opened.union(&reads.listed).map(|path| (path, false));
        let looked = reads.looked.iter().map(|path| (path, true));
        for (path, only_looked) in read.chain(looked) {
            if ignored.contains(path) {
                continue;
            }
            // A path the run found missing at first is kept as missing, even if the run then made it.
            if reads.missing.contains(path) {
                continue;
            }
            // A path opened or listed counts by its content, so looking at it too adds nothing.
            if only_looked && (reads.opened.contains(path) || reads.listed.contains(path)) {
                continue;
            }
            // A path the run changed is named as it found it, not as it left it.
            let content = match reads.before.get(path) {
                Some(content) => content.clone(),
                None => self.content(agent, path)?,
            };
            inputs.push(Input {
                path: path.clone(),
                content,
                looked: only_looked,
            });
        }
        inputs.extend(
            reads
                .missing
                .into_iter()
                .filter(|path| !ignored.contains(path))
                .map(|path| Input {
                    path,
                    content: None,
                    looked: false,
                }),
        );
        // The rules that left a path out count as read, so a change to them finds the result no longer known.
        for rule in rules {
            if !inputs.iter().any(|input| input.path == rule) {
                let content = self.content(agent, &rule)?;
                inputs.push(Input {
                    path: rule,
                    content,
                    looked: false,
                });
            }
        }
        Ok(FolderRun { status, inputs })
    }
}

fn no_folder(agent: &AgentName) -> Fault {
    Fault(format!("{} has no folder", agent.0))
}

fn fault(what: &str, path: &Path, error: impl std::fmt::Display) -> Fault {
    Fault(format!("{what} at {}: {error}", path.display()))
}
