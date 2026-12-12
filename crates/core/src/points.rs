//! The points the core declares. Each job the core hands out is one trait here, and
//! every part plugs in by filling one of them. Nothing in this file names a part.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::flow::Flow;

/// A commit's id, as the git part writes it: 40 hex characters in a SHA-1
/// repository, 64 in a SHA-256 one. The core only compares ids.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CommitId(pub String);

/// The name an agent is known by.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AgentName(pub String);

impl AgentName {
    /// The name of the agent's landing folder, where checks run on a merge at
    /// landing; no agent has it, since an agent's name is a git branch name at
    /// most, and git refuses a colon in one.
    pub fn landing(&self) -> AgentName {
        AgentName(format!("{}:landing", self.0))
    }

    /// The agent whose landing folder this name is, or `None` for an agent's own name.
    pub fn landing_of(&self) -> Option<AgentName> {
        self.0
            .strip_suffix(":landing")
            .map(|name| AgentName(name.to_string()))
    }
}

/// The name of one check of the repository, such as a test file.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CheckName(pub String);

/// Where an agent's files are, as the agent's files part names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder(pub String);

/// One thing a check read inside the agent's folder: a file it opened, a folder
/// it listed, or a name it only looked at, with the id of its content as the
/// git part names content, or `None` when the path was asked for and was not there.
/// A content id starts with the kind of what is there, `file:`, `folder:` or
/// `link:` (or `other:` for a pipe, socket or device in a folder, which no
/// commit holds), and a folder's content is its listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Input {
    pub path: String,
    pub content: Option<String>,
    /// The check only looked at the name without opening it (such as `test -f`).
    /// A file still counts by its content, since build tools judge their kept
    /// output that way, but a folder or link counts only by its kind.
    pub looked: bool,
}

/// The kind of what a content id names: `file`, `folder` or `link`.
pub fn kind(content: &str) -> &str {
    content.split_once(':').map_or(content, |(kind, _)| kind)
}

/// What of `content` counts for an input: all of it, but for a folder or link
/// only looked at, its kind alone. Every part that compares inputs asks this.
pub fn counted(content: Option<&str>, looked: bool) -> Option<&str> {
    match content {
        // Build tools judge their kept output by the sources they only look at, so a file's bytes always count.
        Some(content) if looked && kind(content) != "file" => Some(kind(content)),
        content => content,
    }
}

/// What a command run in an agent's folder gave: how it ended, and everything it
/// read there.
#[derive(Debug)]
pub struct FolderRun {
    pub status: std::process::ExitStatus,
    pub inputs: Vec<Input>,
}

/// What one run of a check gave: whether it passed, everything it read, and
/// the end of what it printed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckRun {
    pub passed: bool,
    pub inputs: Vec<Input>,
    pub printed_last: String,
}

/// What the results part knows about a check with the inputs it was shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Known {
    /// The check passed, and everything that run read, as it is now.
    Passed {
        read: Vec<Input>,
    },
    /// The check failed: the end of what it printed, and everything that run read.
    Failed {
        printed: String,
        read: Vec<Input>,
    },
    Unknown,
}

/// What a merge of an agent's work onto the shared branch gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Merge {
    /// The merge commit, made without a checkout and not yet on the shared branch.
    Merged(CommitId),
    /// The two sides changed the same lines; these are the files that clash.
    Clash(Vec<String>),
}

/// What a try to move the shared branch gave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Moved,
    /// Someone else moved the shared branch first, so it was left alone.
    SomeoneMovedIt,
}

/// How the copy out stands against the shared branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyState {
    /// No copy out is set, so Landfall runs without one.
    NotSet,
    /// The copy has not answered since Landfall started, and nothing has landed since.
    NotReached,
    /// The copy holds the shared branch's newest commit.
    UpToDate,
    /// The copy is this many landings behind, and is tried again later.
    Behind(usize),
    /// Someone put commits on the copy that Landfall does not hold, so Landfall leaves it alone.
    HasOtherCommits,
}

/// What an agent is told when something happens to its work. `with` names the
/// agents whose landed work this work met, so each side knows whom to look to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum News {
    Landed(CommitId),
    /// The two pieces of work changed the same lines of these files.
    Clash {
        files: Vec<String>,
        with: Vec<AgentName>,
    },
    /// The check failed on the pieces of work together, and `printed` is the end of what it printed.
    CheckFailed {
        check: CheckName,
        printed: String,
        with: Vec<AgentName>,
    },
    /// This agent and the agents in `with` are each changing files that this check reads.
    Nearby {
        check: CheckName,
        with: Vec<AgentName>,
    },
}

/// A part could not do its job. The words say why, and never hold a token or
/// the content of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fault(pub String);

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Fault {}

/// Doing the git work. The only part that touches the repository's files.
pub trait GitWork: Send + Sync {
    /// The newest commit of the shared branch.
    fn tip(&self) -> Result<CommitId, Fault>;
    /// Merges `work` onto `onto`, without a checkout.
    fn merge(&self, onto: &CommitId, work: &CommitId) -> Result<Merge, Fault>;
    /// The id of the content at `path` in commit `at`, starting with its kind as
    /// `Input` says, or `None` when nothing is there. A folder's content is its
    /// listing, so its id changes when a name in it does.
    fn content(&self, at: &CommitId, path: &str) -> Result<Option<String>, Fault>;
    /// The bytes of the file at `path` in commit `at`, or `None` when no file is there.
    fn read(&self, at: &CommitId, path: &str) -> Result<Option<Vec<u8>>, Fault>;
    /// Moves the shared branch from `from` to `to`, only if it still points at `from`.
    fn move_shared(&self, from: &CommitId, to: &CommitId) -> Result<Move, Fault>;
    /// Stores an agent's commits, handed in as a git pack, and moves no branch.
    fn take_in(&self, pack: &[u8]) -> Result<(), Fault>;
    /// A git pack of every commit of `work` that `since` lacks, with the files
    /// and folders they add, or of all of `work`'s history when there is no `since`.
    fn pack(&self, work: &CommitId, since: Option<&CommitId>) -> Result<Vec<u8>, Fault>;
    /// How many landings lead from `older` to `newer`, following each commit's
    /// first parent, or `None` when `older` is not on that line or is not held here.
    fn landings_between(&self, older: &CommitId, newer: &CommitId) -> Result<Option<usize>, Fault>;
    /// The commit the copy out was last seen to hold, kept in the repository so
    /// it outlives a restart, or `None` when none was ever kept.
    fn copy_mark(&self) -> Result<Option<CommitId>, Fault>;
    /// Keeps `at` as the commit the copy out was last seen to hold.
    fn set_copy_mark(&self, at: &CommitId) -> Result<(), Fault>;
}

/// Copying landed work out, so people and CI can see it.
pub trait CopyOut: Send + Sync {
    /// Asks for the copy to be brought up to the shared branch, which `landed`
    /// just moved, without waiting for it, and never moves the copy backward.
    fn copy(&self, landed: &CommitId);
    /// How the copy stands against `shared`, the shared branch's newest commit.
    fn state(&self, shared: &CommitId) -> Result<CopyState, Fault>;
}

/// Keeping the results of checks. The only part that touches where results are kept.
pub trait ResultStore: Send + Sync {
    /// Says whether a result is kept for `check` whose every input reads the
    /// same through `read` now as it did when the check ran.
    fn lookup(
        &self,
        check: &CheckName,
        read: &mut dyn FnMut(&str) -> Result<Option<String>, Fault>,
    ) -> Result<Known, Fault>;
    /// Keeps the result of one run of `check`.
    fn keep(&self, check: &CheckName, run: &CheckRun) -> Result<(), Fault>;
    /// Every path a lookup of `check` would read, so they can be read together
    /// first; a store that cannot say hands back none, and each is read alone.
    fn paths(&self, _check: &CheckName) -> Result<Vec<String>, Fault> {
        Ok(vec![])
    }
    /// Every kept result as the bytes of one file that the same part can open
    /// again, so agents far away can look up with it.
    fn export(&self) -> Result<Vec<u8>, Fault> {
        // Only a store kept in a file can hand one out.
        Err(Fault(
            "these results cannot be handed out as a file".to_string(),
        ))
    }
}

/// Giving an agent its files.
pub trait AgentFiles: Send + Sync {
    /// Gives `agent` a folder holding the files of commit `at`.
    fn give(&self, agent: &AgentName, at: &CommitId) -> Result<Folder, Fault>;
    /// The commit the agent's folder now holds, which is the work it hands in.
    fn handed_in(&self, agent: &AgentName) -> Result<CommitId, Fault>;
    /// The id of the content at `path` in the agent's folder as it is now, named
    /// as `GitWork::content` names it, or `None` when nothing is there.
    fn content(&self, agent: &AgentName, path: &str) -> Result<Option<String>, Fault>;
    /// The content of each of `paths`, in order, as `content` names it.
    fn contents(&self, agent: &AgentName, paths: &[String]) -> Result<Vec<Option<String>>, Fault> {
        // A folder far from the server answers many paths in one call instead.
        paths.iter().map(|path| self.content(agent, path)).collect()
    }
    /// The bytes at `path` in the agent's folder as it is now, or `None` when no
    /// file is there.
    fn read(&self, agent: &AgentName, _path: &str) -> Result<Option<Vec<u8>>, Fault> {
        // Only a folder on disk has bytes to hand back.
        Err(Fault(format!("{}'s folder cannot be read", agent.0)))
    }
    /// Gives `agent` a folder holding commit `at`, whose commits the repository
    /// the folder comes from may lack and `pack` holds, as a git pack.
    fn give_with(&self, agent: &AgentName, _at: &CommitId, _pack: &[u8]) -> Result<Folder, Fault> {
        // Only a folder that can take in a pack can hold a commit it was not cloned with.
        Err(Fault(format!("{}'s folder cannot take in a pack", agent.0)))
    }
    /// Runs `command` in the agent's folder and hands back everything it and the
    /// processes it starts read there, each named as `content` names it now.
    fn run(
        &self,
        agent: &AgentName,
        _command: &mut std::process::Command,
    ) -> Result<FolderRun, Fault> {
        // Only a folder that can see what a command reads can run one.
        Err(Fault(format!("{}'s folder cannot run a command", agent.0)))
    }
}

/// Running a check, on the agent's own machine.
pub trait CheckRunner: Send + Sync {
    /// The checks the repository lists in the agent's folder as it is now.
    fn checks(&self, agent: &AgentName) -> Result<Vec<CheckName>, Fault>;
    /// Runs `check` in the agent's folder as it is now.
    fn run_in_folder(&self, agent: &AgentName, check: &CheckName) -> Result<CheckRun, Fault>;
    /// The checks the repository lists in commit `at`, a merge the agent's
    /// machine may lack and `pack` holds, as a git pack.
    fn checks_on(
        &self,
        agent: &AgentName,
        at: &CommitId,
        pack: &[u8],
    ) -> Result<Vec<CheckName>, Fault>;
    /// Whether `run_on` runs a check at landing. A runner that does not leaves
    /// every check with no kept result to the agent, which is told to run it.
    fn runs_at_landing(&self) -> bool {
        true
    }
    /// Runs `check` on the files of commit `at`, on the machine of `agent`, with
    /// `pack` holding the commits that machine may lack.
    fn run_on(
        &self,
        agent: &AgentName,
        check: &CheckName,
        at: &CommitId,
        pack: &[u8],
    ) -> Result<CheckRun, Fault>;
}

/// Keeping each agent's news until the agent next asks for anything.
pub trait NewsDesk: Send + Sync {
    /// Keeps `news` for `agent`, after the news already kept for it.
    fn keep(&self, agent: &AgentName, news: News) -> Result<(), Fault>;
    /// Hands back the news kept for `agent`, oldest first, and keeps it no longer.
    fn take(&self, agent: &AgentName) -> Result<Vec<News>, Fault>;
}

/// One landing: who landed, and the shared branch's commit before and after it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Landing {
    pub agent: AgentName,
    pub before: CommitId,
    pub after: CommitId,
}

/// An agent's open work: the shared commit it started from, every landing
/// since then, and each check and other agent it was told it is near.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenWork {
    pub started: CommitId,
    pub landed_since: Vec<Landing>,
    pub told_near: BTreeSet<(CheckName, AgentName)>,
}

/// Keeping every agent's open work, so it outlives a restart of the server.
pub trait WorkBook: Send + Sync {
    /// Every agent's open work as it was last kept.
    fn open_work(&self) -> Result<BTreeMap<AgentName, OpenWork>, Fault>;
    /// Keeps `open` as every agent's open work, in place of what was kept before.
    fn keep(&self, open: &BTreeMap<AgentName, OpenWork>) -> Result<(), Fault>;
}

/// Taking requests from agents. A front door hands each request to the flow
/// and the answer back to the agent.
pub trait FrontDoor: Send + Sync {
    fn serve(&self, flow: &Flow) -> Result<(), Fault>;
}

/// The parts the flow runs with, one for each job it hands out. The front door
/// is not here because it calls the flow, not the other way round. A copy out
/// is optional because a repository may have nowhere to copy to.
#[derive(Clone)]
pub struct Parts {
    pub git: Arc<dyn GitWork>,
    pub copy_out: Option<Arc<dyn CopyOut>>,
    pub results: Arc<dyn ResultStore>,
    pub files: Arc<dyn AgentFiles>,
    pub runner: Arc<dyn CheckRunner>,
    pub news: Arc<dyn NewsDesk>,
    pub work: Arc<dyn WorkBook>,
}
