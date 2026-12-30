//! The points the core declares. Each job the core hands out is one trait here, and
//! every part plugs in by filling one of them. Nothing in this file names a part.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use crate::flow::Flow;

/// A commit's id, as the git part writes it: 40 hex characters in a SHA-1
/// repository, 64 in a SHA-256 one. The core only compares ids.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CommitId(pub String);

/// The name an agent is known by.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AgentName(pub String);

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

/// A red on the shared branch: a check that fails there, the end of what it
/// printed, the shared commits it was found on, and whose landings broke it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Red {
    pub check: CheckName,
    pub printed: String,
    pub landings: Vec<CommitId>,
    /// Empty when nobody's landing is known to have broken it.
    pub broke: Vec<AgentName>,
}

/// A red as the server keeps it: its number, when it was reported in seconds
/// since 1970, the red, and who holds it and what fixed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeptRed {
    pub number: u64,
    pub since: u64,
    pub red: Red,
    /// The agent that holds this red, when anyone does.
    pub claimed: Option<AgentName>,
    /// The landing its holder made to fix it, until a run says whether the test passes there, so the claim stays with that fix.
    pub fix_landed: Option<CommitId>,
    /// The landing that fixed this red, once one has.
    pub fixed: Option<CommitId>,
    /// Who closed this red as false and why, once someone has.
    pub closed: Option<(AgentName, String)>,
    /// Why each try of the fixer at this red did not fix it, oldest first.
    pub why_left: Vec<String>,
}

/// How much of why the fixer did not fix a red is kept with it, in characters.
pub const REASON: usize = 1000;

/// Why the fixer did not fix a red, as it is kept and shown: on one line, without what a terminal would act on, and no longer than `REASON`.
pub fn reason_to_keep(why: &str) -> String {
    let plain = why.replace(char::is_control, " ");
    let words: Vec<&str> = plain.split_whitespace().collect();
    words.join(" ").chars().take(REASON).collect()
}

/// What one try of the fixer gave.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fix {
    /// The commit that holds the fixes, not yet on the shared branch, or `None` when it made none.
    pub made: Option<CommitId>,
    /// The number of each red it says it left, and why.
    pub left: Vec<(u64, String)>,
    /// Why the try ended before the fixer could say what it left, when it did.
    pub cut_short: Option<String>,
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

/// Whose work a merge brings in, which its landing's message names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Whose {
    /// One agent's own commits.
    Agent(AgentName),
    /// A commit the merge step combined, whose own title already names each agent in it.
    Combined,
}

/// Doing the git work. The only part that touches the repository's files.
pub trait GitWork: Send + Sync {
    /// The newest commit of the shared branch.
    fn tip(&self) -> Result<CommitId, Fault>;
    /// Merges `work`, which `whose` says whose it is, onto `onto`, without a checkout.
    fn merge(&self, onto: &CommitId, work: &CommitId, whose: &Whose) -> Result<Merge, Fault>;
    /// Whether `newer` holds `older`, reached through any parent, so moving from one to the other loses no commit.
    fn holds(&self, newer: &CommitId, older: &CommitId) -> Result<bool, Fault>;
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
    /// Writes `text` as Landfall's note on the commit `at`, in place of any note it had there.
    fn note(&self, at: &CommitId, _text: &str) -> Result<(), Fault> {
        // Only a repository kept on disk keeps notes.
        Err(Fault(format!("no note can be kept on {}", at.0)))
    }
    /// The newest commit of Landfall's notes, or `None` when no note was written yet.
    fn notes(&self) -> Result<Option<CommitId>, Fault> {
        Ok(None)
    }
    /// Takes into Landfall's notes every note of the notes commit `theirs`, already stored here, that they lack,
    /// keeping its own note where both have one on a commit, so notes another server wrote are never lost.
    fn take_notes(&self, _theirs: &CommitId) -> Result<(), Fault> {
        // A repository that keeps no notes has none to merge into.
        Ok(())
    }
    /// Every note Landfall keeps, as the commit it is on and its text.
    fn noted(&self) -> Result<Vec<(CommitId, String)>, Fault> {
        Ok(Vec::new())
    }
    /// Every tag the repository has that names a commit, as the tag's name and that commit.
    fn tags(&self) -> Result<Vec<(String, CommitId)>, Fault> {
        Ok(Vec::new())
    }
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
    /// Every kept result as the bytes of one file that the same part can open
    /// again, so agents far away can look up with it.
    fn export(&self) -> Result<Vec<u8>, Fault> {
        // Only a store kept in a file can hand one out.
        Err(Fault(
            "these results cannot be handed out as a file".to_string(),
        ))
    }
    /// Takes in every result of `bytes`, a file `export` made, that it does not keep already, keeping its own where both
    /// have a run of a check on the same inputs, so results another server kept are never lost.
    fn take_in(&self, _bytes: &[u8]) -> Result<(), Fault> {
        // A store that hands out no file has none to take in.
        Ok(())
    }
    /// Takes away everything the store keeps where it keeps it, so nothing of it is left; it keeps nothing after.
    fn take_away(&self) -> Result<(), Fault> {
        // A store that keeps nothing outside itself leaves nothing behind.
        Ok(())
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
    /// The bytes at `path` in the agent's folder as it is now, or `None` when no
    /// file is there.
    fn read(&self, agent: &AgentName, _path: &str) -> Result<Option<Vec<u8>>, Fault> {
        // Only a folder on disk has bytes to hand back.
        Err(Fault(format!("{}'s folder cannot be read", agent.0)))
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
    /// The agent's folder, and every path in it changed or new and not committed that git does not ignore, which taking the folder away would lose; `None` when the agent has no folder.
    fn unsaved(&self, _agent: &AgentName) -> Result<Option<(Folder, Vec<String>)>, Fault> {
        // A folder that is not on disk holds nothing to lose.
        Ok(None)
    }
    /// Takes away the agent's folder once its work is on the remote.
    fn put_away(&self, _agent: &AgentName) -> Result<(), Fault> {
        // A folder the helper serves goes when the helper stops, so nothing is left behind.
        Ok(())
    }
}

/// Running a check, on the agent's own machine.
pub trait CheckRunner: Send + Sync {
    /// The checks the repository lists in the agent's folder as it is now.
    fn checks(&self, agent: &AgentName) -> Result<Vec<CheckName>, Fault>;
    /// Runs `check` in the agent's folder as it is now.
    fn run_in_folder(&self, agent: &AgentName, check: &CheckName) -> Result<CheckRun, Fault>;
}

/// The merge step: what happens to work that git cannot merge as text onto the
/// shared branch. Work that merges cleanly never comes here.
pub trait MergeStep: Send + Sync {
    /// Combines `agent`'s `work`, which `whose` says whose it is, with `onto`,
    /// the shared commit it clashed with in `files`, and hands back the
    /// combined commit, not yet on the shared branch, or the files that still clash.
    fn combine(
        &self,
        agent: &AgentName,
        onto: &CommitId,
        work: &CommitId,
        whose: &Whose,
        files: &[String],
    ) -> Result<Merge, Fault>;
}

/// The reds on the shared branch, as the check of a landing sees and changes
/// them. The core fills this one itself, and hands it to `LandingCheck`.
pub trait Reds {
    /// Every red, oldest first, each with the landing taken to fix it, or who closed it as false, if any.
    fn kept(&self) -> Result<Vec<KeptRed>, Fault>;
    /// Keeps `red`, and hands it back with its number. When the landing its holder made to fix it is in the last landing it was seen on, that fix did not work, so the claim is let go.
    fn report(&self, red: Red) -> Result<KeptRed, Fault>;
    /// Says the test of the open red `number` passes on the landing `landed`, and
    /// hands back whether that fixed the red: a landing that lacks one the red was
    /// seen on, or is one of them, fixes nothing.
    fn passed(&self, number: u64, landed: &CommitId) -> Result<bool, Fault>;
    /// Marks fixed each open red whose holder's fix is in the landing `landed` and whose test no run can give a result for, as `never` says of its name, since nothing better than the landing will ever say so. One that was seen to fail with the fix in is let go instead.
    fn fixed_untested(&self, landed: &CommitId, never: &dyn Fn(&CheckName) -> bool);
    /// Whose landings broke the newest red of `check`, even one closed as false, for a failure that goes on after that red ended.
    fn broke_before(&self, check: &CheckName) -> Vec<AgentName>;
}

/// Checking, after a landing, what the shared branch does with the work on it.
pub trait LandingCheck: Send + Sync {
    /// Checks `agent`'s `work`, landed as `landed` on top of the shared commit
    /// `onto`, and notes its record on `landed`. Landings that wait at the same
    /// time may be checked together. Each check a landing broke is reported to
    /// `reds`, so the server can announce it, and so is each open red whose
    /// check passes.
    fn check(
        &self,
        agent: &AgentName,
        onto: &CommitId,
        work: &CommitId,
        landed: &CommitId,
        reds: &dyn Reds,
    ) -> Result<(), Fault>;
    /// The landings whose check was started or waiting and never finished, each as its agent, the shared commit it landed on, its work and its landing, for the flow to hand back to `check`.
    fn unfinished(&self) -> Vec<(AgentName, CommitId, CommitId, CommitId)> {
        Vec::new()
    }
}

/// Fixing what is broken on the shared branch and nobody has taken on.
pub trait Fixer: Send + Sync {
    /// The numbers of the reds this part takes on, out of `open`, the open reds nobody holds, with the shared branch at `onto`.
    fn takes(&self, open: &[KeptRed], onto: &CommitId) -> Vec<u64>;
    /// Fixes what it can of `reds` on top of the shared commit `onto`, and says why it left the rest. A red that `left` does not name, in a try that was not cut short, is one it says it fixed.
    /// `taken` names each of `reds` an agent took over since the fix began, and that agent: once it names one, the fixer stops at once, since the core drops what it made.
    fn fix(
        &self,
        reds: &[KeptRed],
        onto: &CommitId,
        taken: &dyn Fn() -> Vec<(u64, AgentName)>,
    ) -> Fix;
    /// Why the last try did not fix red `number` is now kept with that red, for the fixer to log, since the core keeps no log.
    fn reason_kept(&self, _number: u64) {}
    /// The last fix, of `reds`, is dropped since agents took over the ones in `taken`, so it counts as no try at any of them.
    fn let_off(&self, _reds: &[KeptRed], _taken: &[(u64, AgentName)]) {}
}

/// Keeping the reds on the shared branch: what fails there, who holds it, and what fixed it.
/// It no longer keeps news for an agent (ADR-0069).
pub trait NewsDesk: Send + Sync {
    /// Keeps `red`, reported at `since`, and hands it back with its number;
    /// when a red of the same check is already open (not fixed), hands that one back and keeps nothing.
    fn keep_red(&self, _red: Red, _since: u64) -> Result<KeptRed, Fault> {
        // Only a news desk that keeps reds can take one.
        Err(Fault("this news desk keeps no reds".to_string()))
    }
    /// Every red, open and fixed, oldest first.
    fn reds(&self) -> Result<Vec<KeptRed>, Fault> {
        Ok(vec![])
    }
    /// Gives red `number` to `agent` when it is not fixed and nobody holds it, or `over` does, and
    /// hands back the red as it is after that; `None` when no red has that number.
    fn claim_red(
        &self,
        _number: u64,
        _agent: &AgentName,
        _over: Option<&AgentName>,
    ) -> Result<Option<KeptRed>, Fault> {
        // Only a news desk that keeps reds can hand one out.
        Err(Fault("this news desk keeps no reds".to_string()))
    }
    /// Closes red `number` as false for `by` with the reason `why`, when it is open, so nobody holds it and it is open no more, and
    /// hands back the red as it is after that; `None` when no red has that number.
    fn close_red(
        &self,
        _number: u64,
        _by: &AgentName,
        _why: &str,
    ) -> Result<Option<KeptRed>, Fault> {
        // Only a news desk that keeps reds can close one.
        Err(Fault("this news desk keeps no reds".to_string()))
    }
    /// Keeps `commit` as the landing made to fix every red `agent` holds that is not fixed yet. Each stays open and held.
    fn fix_landed(&self, _agent: &AgentName, _commit: &CommitId) -> Result<(), Fault> {
        Ok(())
    }
    /// Lets go of red `number`, whose test failed with the landing `fix` in, so it is open and unclaimed again, unless `fix` is no longer the landing made to fix it.
    fn let_go(&self, _number: u64, _fix: &CommitId) -> Result<(), Fault> {
        Ok(())
    }
    /// Marks red `number`, when it is open, as fixed by the landing `commit`, whoever holds it.
    fn fix_red(&self, _number: u64, _commit: &CommitId) -> Result<(), Fault> {
        // Only a news desk that keeps reds can mark one.
        Err(Fault("this news desk keeps no reds".to_string()))
    }
    /// Adds `why`, the reason a try of the fixer did not fix red `number`, to that red when it is open, and says whether it did.
    fn leave_red(&self, _number: u64, _why: &str) -> Result<bool, Fault> {
        // Only a news desk that keeps reds can keep a reason with one.
        Err(Fault("this news desk keeps no reds".to_string()))
    }
    /// Keeps `reds` in place of every red it keeps, numbers and all, as another server left them.
    fn take_reds(&self, _reds: &[KeptRed]) -> Result<(), Fault> {
        // A news desk that keeps no reds has none to replace.
        Ok(())
    }
    /// Lets go of every red `holder` holds that is not fixed and has no landed fix waiting for its test, so each is open and unclaimed again, and hands those reds back as they are after.
    fn release_reds(&self, _holder: &AgentName) -> Result<Vec<KeptRed>, Fault> {
        // A news desk that keeps no reds holds no claim to let go.
        Ok(vec![])
    }
}

/// One landing: who landed, and the shared branch's commit before and after it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Landing {
    pub agent: AgentName,
    pub before: CommitId,
    pub after: CommitId,
}

/// An agent's open work: the shared commit it started from, and every landing
/// since then.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenWork {
    pub started: CommitId,
    pub landed_since: Vec<Landing>,
}

/// Keeping every agent's open work, so it outlives a restart of the server.
pub trait WorkBook: Send + Sync {
    /// Every agent's open work as it was last kept.
    fn open_work(&self) -> Result<BTreeMap<AgentName, OpenWork>, Fault>;
    /// Keeps `open` as every agent's open work, in place of what was kept before.
    fn keep(&self, open: &BTreeMap<AgentName, OpenWork>) -> Result<(), Fault>;
}

/// What a worker of the server is there for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum JobKind {
    /// Putting one agent's work on the shared branch.
    Landing,
    /// An agent combining work that clashed.
    Merging,
    /// A landing whose check has not started.
    Waiting,
    /// One run of the tests, for every landing it clears.
    Testing,
    /// One of the runners that share out such a run.
    Runner,
    /// The agent that fixes what nobody took on.
    Fixing,
    /// A helper that agent started.
    Helper,
}

/// One worker, or one landing that waits for one, as the owner is shown it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    pub kind: JobKind,
    /// Whose work it is on, or what it is called.
    pub name: String,
    /// The files that clashed, for a merge.
    pub files: Vec<String>,
}

/// One thing the server finished, as the owner is shown it. Like a fault, no word in it holds a token, the content of a file or what a test printed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// `agent`'s work landed as `landed`, `took` after it was taken in, of which a merge spent `combined`, when it clashed.
    Landed {
        agent: AgentName,
        landed: CommitId,
        took: Duration,
        combined: Option<Duration>,
    },
    /// `agent`'s work did not land, and why.
    NotLanded { agent: AgentName, why: String },
    /// One run of the tests ended for this many landings. A test that cannot run on this machine is in none of its counts.
    Tested {
        landings: usize,
        passed: usize,
        failed: usize,
        no_result: usize,
        took: Duration,
    },
    /// The tests could not be run for this many landings, and why, in words that quote no file and no agent.
    NotTested { landings: usize, why: String },
    /// A red opened, found on the landing `on`.
    Broke {
        number: u64,
        check: CheckName,
        on: Option<CommitId>,
    },
    /// A red was fixed.
    Fixed { number: u64, check: CheckName },
    /// A red was closed as false.
    Closed { number: u64, check: CheckName },
    /// The fixer ended its work on these reds, and whether it made a fix.
    Fixing {
        reds: Vec<u64>,
        made: bool,
        took: Duration,
    },
}

/// The tests nobody has a result for, each by its name and why.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Untested {
    /// Those the last run could not tell of, which the next one takes.
    pub no_result: Vec<(String, String)>,
    /// Those that cannot run on this machine, as the command that was given them says. Its reason is all that is kept of what it printed.
    pub not_here: Vec<(String, String)>,
}

/// Showing the owner what the server is doing and what it has done. Nothing here changes how work lands, so no call can fail.
pub trait Board: Send + Sync {
    /// Shows `job` as at work, and hands back the number `now`, `renamed` and `ended` know it by.
    fn began(&self, job: Job) -> u64;
    /// Shows what job `id` is doing from now on, in a few words.
    fn now(&self, id: u64, doing: &str);
    /// Shows job `id` as `job`, as when a merge takes one more agent's work in.
    fn renamed(&self, id: u64, job: Job);
    /// Takes job `id` away.
    fn ended(&self, id: u64);
    /// Adds `event` to what was done.
    fn happened(&self, event: Event);
    /// Notes the names of the tests that failed when they last ran, whether or not a red is open for them.
    fn failing(&self, tests: Vec<String>);
    /// Notes the tests there is no result for, in place of those noted before.
    fn untested(&self, tests: Untested);
    /// Notes that the front door has just looked for new work, and reached where it comes from.
    fn looked(&self);
}

/// A job on the board, taken away when this is dropped, so one that fails is never left there.
pub struct Shown {
    board: Arc<dyn Board>,
    id: u64,
}

impl Shown {
    pub fn new(board: &Arc<dyn Board>, kind: JobKind, name: &str, files: &[String]) -> Self {
        let id = board.began(Job {
            kind,
            name: name.to_string(),
            files: files.to_vec(),
        });
        Shown {
            board: board.clone(),
            id,
        }
    }

    pub fn now(&self, doing: &str) {
        self.board.now(self.id, doing);
    }

    pub fn renamed(&self, job: Job) {
        self.board.renamed(self.id, job);
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        self.board.ended(self.id);
    }
}

/// Taking requests from agents. A front door hands each request to the flow
/// and the answer back to the agent.
pub trait FrontDoor: Send + Sync {
    fn serve(&self, flow: &Flow) -> Result<(), Fault>;
}

/// The parts the flow runs with, one for each job it hands out. The front door
/// is not here because it calls the flow, not the other way round, and the
/// results and the check runner are not, because only the helper asks them.
#[derive(Clone)]
pub struct Parts {
    pub git: Arc<dyn GitWork>,
    pub files: Arc<dyn AgentFiles>,
    pub merger: Arc<dyn MergeStep>,
    pub checker: Arc<dyn LandingCheck>,
    pub fixer: Arc<dyn Fixer>,
    pub news: Arc<dyn NewsDesk>,
    pub work: Arc<dyn WorkBook>,
    pub board: Arc<dyn Board>,
}
