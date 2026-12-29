//! Giving an agent its files on Linux. The agent gets a folder holding a commit's
//! files, and every command run through `AgentFiles::run` comes back with the
//! list of what it read inside the folder: each file it opened, each folder it
//! listed, each name it only looked at, and each path it asked for that was not there.
//!
//! The folder is a FUSE mount over a plain git checkout kept beside it. Reads and
//! writes of file contents go straight to the checkout through the kernel, so only
//! looking up a name, opening and listing pass through this crate, and that is where
//! the notes are taken.

use std::collections::HashMap;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard};

use landfall_core::{AgentFiles, AgentName, CommitId, Fault, Folder, FolderRun, Input};

use crate::{checkout, fault, folder_name, mount, no_folder};

/// Folders for the agents on this machine, each holding a commit of one repository.
pub struct LinuxFolders {
    source: String,
    root: PathBuf,
    branch: Option<String>,
    origin: Option<String>,
    served: Mutex<HashMap<AgentName, mount::Served>>,
}

impl LinuxFolders {
    /// Folders made from the repository at `source` (a path or a URL git can
    /// clone), each one placed under `root`.
    pub fn new(source: impl Into<String>, root: impl Into<PathBuf>) -> Self {
        LinuxFolders {
            source: source.into(),
            root: root.into(),
            branch: None,
            origin: None,
            served: Mutex::new(HashMap::new()),
        }
    }

    /// Puts each folder's work on `branch`, the agent's own branch, once cloned.
    pub fn with_branch(mut self, branch: impl Into<String>) -> Self {
        self.branch = Some(branch.into());
        self
    }

    /// Points each folder's origin at `url` once cloned, so a fetch or a push in the folder reaches the real remote and not `source`, which holds only what the helper fetched (LAND-137).
    pub fn with_origin(mut self, url: impl Into<String>) -> Self {
        self.origin = Some(url.into());
        self
    }

    fn served(&self) -> MutexGuard<'_, HashMap<AgentName, mount::Served>> {
        // A panic while the lock was held leaves the map whole, so keep using it.
        self.served
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn places(&self, agent: &AgentName) -> Result<(PathBuf, PathBuf), Fault> {
        let name = folder_name(agent)?;
        Ok((self.root.join(name), self.root.join(".landfall").join(name)))
    }
}

impl LinuxFolders {
    fn give_from(&self, agent: &AgentName, at: &CommitId) -> Result<Folder, Fault> {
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
        checkout::clone_at(&self.source, &checkout, at)?;
        if let Some(branch) = &self.branch {
            checkout::work_on(&checkout, branch)?;
        }
        if let Some(url) = &self.origin {
            checkout::set_origin(&checkout, url)?;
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
            // A folder an older helper gave may have its copy as origin (LAND-137). Landfall needs no origin there, so one the agent took out stays out.
            if let Some(url) = &self.origin {
                let _ = checkout::set_origin(&checkout, url);
            }
            self.serve(&mut served, agent, &checkout, &folder)?;
        }
        Ok(checkout)
    }
}

/// Takes down a mount at `folder` that no running program serves.
fn let_go(folder: &Path) {
    let Some(folder) = mounted_at(folder) else {
        return;
    };
    // Whichever way this machine allows; a mount left in place makes the next step fail and say so.
    let Ok(c_point) = std::ffi::CString::new(folder.as_os_str().as_bytes()) else {
        return;
    };
    // SAFETY: umount2 reads only the path it is given, which lives until the call returns.
    if unsafe { libc::umount2(c_point.as_ptr(), libc::MNT_DETACH) } == 0 {
        return;
    }
    for program in ["fusermount3", "fusermount"] {
        let released = Command::new(program)
            .args(["-u", "-z"])
            .arg(&folder)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        if released.is_ok_and(|status| status.success()) {
            return;
        }
    }
}

/// The mount point at `folder` as this machine's list of mounts names it, or `None` when nothing is mounted there.
/// The list names the path a link leads to and writes a space, a tab, a new line or a backslash as `\` and three octal digits.
fn mounted_at(folder: &Path) -> Option<PathBuf> {
    // A mount nobody serves cannot be looked at, so only the folders above it are followed.
    let real = match (folder.parent().map(Path::canonicalize), folder.file_name()) {
        (Some(Ok(above)), Some(name)) => above.join(name),
        _ => folder.to_path_buf(),
    };
    let mounts = std::fs::read("/proc/self/mounts").ok()?;
    mounts
        .split(|&byte| byte == b'\n')
        .filter_map(|line| line.split(|&byte| byte == b' ').nth(1))
        .map(unescape)
        .find(|point| *point == real)
}

/// A path as the list of mounts writes it, with each `\` and three octal digits put back as the byte it stands for.
fn unescape(written: &[u8]) -> PathBuf {
    let mut bytes = Vec::with_capacity(written.len());
    let mut rest = written;
    while let Some((&first, after)) = rest.split_first() {
        let digits = after
            .get(..3)
            .filter(|d| d.iter().all(|b| (b'0'..=b'7').contains(b)));
        match digits {
            Some(d) if first == b'\\' => {
                bytes.push(
                    d.iter()
                        .fold(0u8, |n, b| n.wrapping_mul(8).wrapping_add(b - b'0')),
                );
                rest = &after[3..];
            }
            _ => {
                bytes.push(first);
                rest = after;
            }
        }
    }
    PathBuf::from(std::ffi::OsString::from_vec(bytes))
}

impl AgentFiles for LinuxFolders {
    fn give(&self, agent: &AgentName, at: &CommitId) -> Result<Folder, Fault> {
        self.give_from(agent, at)
    }

    fn unsaved(&self, agent: &AgentName) -> Result<Option<(Folder, Vec<String>)>, Fault> {
        let (folder, checkout) = self.places(agent)?;
        // The folder serves the checkout's files, so the checkout says what is not committed, served or not.
        if !checkout.join(".git").exists() {
            return Ok(None);
        }
        let paths = checkout::unsaved(&checkout)?;
        Ok(Some((Folder(folder.to_string_lossy().into_owned()), paths)))
    }

    fn put_away(&self, agent: &AgentName) -> Result<(), Fault> {
        let (folder, checkout) = self.places(agent)?;
        if let Some(old) = self.served().remove(agent) {
            old.stop()?;
        }
        // A mount an earlier helper left is taken down too, so nothing below is removed through it.
        let_go(&folder);
        for (place, what) in [(&folder, "the folder"), (&checkout, "the checkout")] {
            if place.exists() {
                std::fs::remove_dir_all(place)
                    .map_err(|e| fault(&format!("could not take away {what}"), place, e))?;
            }
        }
        Ok(())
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
