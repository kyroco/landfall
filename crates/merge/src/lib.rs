//! Landfall's merge part. When hand-ins clash as text with work already on
//! the shared branch, one merge agent combines them all in a folder of its own,
//! taking in each clash that arrives while it runs, and the commit it makes goes
//! back to the server to land. After every landing, runners clear the landings
//! that wait, with what the repository names in its `landfall.toml`
//! (`runners.rs`), and the record becomes a git note on each landing. A test a
//! landing broke is reported to the server as a red.
//! The part keeps a bare git folder of its own, and brings commits into it only
//! through the git part.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use landfall_core::{
    AgentName, Board, CommitId, Fault, GitWork, Job, JobKind, LandingCheck, Merge, MergeStep, Reds,
    Shown, Untested, Whose,
};
use serde_json::Value;

mod allowed;
mod copies;
mod fixer;
mod runners;
mod settings;
mod setup;
mod steps;

use runners::Waiting;

pub use runners::end_left_running;
pub use settings::{RUNNERS, TOGETHER};

/// How long one merge agent, or one command of a runner, may run before it is asked to stop, unless the owner sets another limit.
pub const LIMIT: Duration = Duration::from_secs(600);

/// The flag of `landfall-server start` that lets the merge and supervising agents run the tests and checks on a machine where Claude Code's sandbox cannot run (ADR-0071 Decision 6).
pub const TESTS_WITHOUT_SANDBOX: &str = "--agents-run-tests-without-sandbox";
/// The flag of `landfall-server start` that lists one more command the supervising agent may run (ADR-0078).
pub const FIXING_AGENT_MAY_RUN: &str = "--fixing-agent-may-run";
/// How long an agent asked to stop is given to end, so what it started can clean up while its folder is still there.
const GRACE: Duration = Duration::from_secs(30);
/// How often a running merge agent is looked at to see whether it has ended.
const POLL: Duration = Duration::from_millis(500);
/// Who Landfall's own commits are by.
const IDENTITY: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "Landfall"),
    ("GIT_AUTHOR_EMAIL", "landfall@localhost"),
    ("GIT_COMMITTER_NAME", "Landfall"),
    ("GIT_COMMITTER_EMAIL", "landfall@localhost"),
];
/// Counts the folders made, so each merge agent gets a folder of its own.
static FOLDERS: AtomicUsize = AtomicUsize::new(0);

/// The arguments of each merge agent: Haiku at high effort, with the owner's settings kept out. What it may run is added to them (`allowed.rs`).
const AGENT_ARGS: &[&str] = &[
    "-p",
    "--model",
    "haiku",
    "--effort",
    "high",
    "--output-format",
    "json",
    "--no-session-persistence",
    // The empty argument is real, and keeps the owner's own settings, hooks and plugins out.
    "--setting-sources",
    "",
    "--strict-mcp-config",
    "--permission-mode",
    "dontAsk",
    "--json-schema",
    r#"{"type":"object","properties":{"tests_run":{"type":"array","items":{"type":"object","properties":{"command":{"type":"string"},"passed":{"type":"boolean"}},"required":["command","passed"]}}},"required":["tests_run"]}"#,
];

/// Whether `settings`, the content of a `landfall.toml`, runs something after a landing and leaves fixing what breaks off, as it is until the repository sets `helpers`.
pub fn fixes_nothing(settings: &[u8]) -> bool {
    settings::after_landing(settings)
        .is_ok_and(|after| after.is_some_and(|after| after.helpers.is_none()))
}

/// Whether `settings`, the content of a `landfall.toml` (empty when there is none), names nothing to run after a landing, so that nothing is tested once work lands (LAND-150).
pub fn tests_nothing(settings: &[u8]) -> bool {
    settings::after_landing(settings).is_ok_and(|after| after.is_none())
}

/// Says whether `settings`, the content of a `landfall.toml`, can be read, and when it cannot, which line is wrong and what is right there.
pub fn check_settings(settings: &[u8]) -> Result<(), String> {
    settings::after_landing(settings).map(|_| ())
}

/// The tests and checks that failed when they last ran, by what is remembered in `store`.
pub fn failing(store: &Path) -> Vec<String> {
    runners::failing(store).into_iter().collect()
}

/// The tests and checks there is no result for, each with why, by what is remembered in `store`.
pub fn untested(store: &Path) -> Untested {
    runners::untested(store)
}

/// Whether `program` can start a merge agent: Ok, or one sentence saying why not and what to do.
pub fn ready(program: &str) -> Result<(), String> {
    // The sign-in status prints the owner's email, so its output is never read or kept.
    let status = Command::new(program)
        .args(["auth", "status"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    match status {
        Ok(status) if status.success() => Ok(()),
        Ok(_) => Err("Merge agents cannot start because claude is not signed in; run claude once to sign in and start Landfall again, and until then a text clash goes back to its agent.".to_string()),
        Err(_) => Err("Merge agents cannot start because the claude program is not found here; install Claude Code, run claude once to sign in, and start Landfall again, and until then a text clash goes back to its agent.".to_string()),
    }
}

/// The merge part that starts a Claude Code merge agent on a text clash, and has runners clear what landed.
pub struct AgentMerge {
    program: String,
    store: PathBuf,
    /// Where the built copies are kept.
    built: PathBuf,
    git: Arc<dyn GitWork>,
    say: fn(&str),
    /// How long one agent may run before it is asked to stop.
    limit: Duration,
    /// Why Claude Code's sandbox cannot run on this machine, or nothing when it can.
    unsandboxed: Option<&'static str>,
    /// True when the merge and supervising agents get no command that runs the repository's code, as on a machine with no sandbox unless its owner allows them.
    withheld: bool,
    /// The commands the server's owner lets the supervising agent run, beside the tests and checks.
    fixer_may_run: Vec<String>,
    /// Held while commits are brought into the store, so two merges never bring at once.
    bringing: Mutex<()>,
    /// The merges being combined now, so a clash on their files joins the one already running.
    open: Mutex<Vec<Open>>,
    /// The setup line, once it is known in this run of the server.
    setup: Mutex<Option<String>>,
    /// The built copies that are ready, and those being built.
    copies: copies::Copies,
    /// The landings no run has taken yet.
    waiting: Mutex<Vec<Waiting>>,
    /// Held by the one run going now, which clears every landing that waited when it began.
    running: Mutex<()>,
    /// How many times a check had started on a landing whose check never finished, read from its note when the server starts.
    started: Mutex<HashMap<String, u32>>,
    /// How many times the supervising agent took each broken check on since it last passed.
    tried: Mutex<HashMap<String, u32>>,
    /// Where each agent and runner says what it is doing, for the owner to see.
    board: Arc<dyn Board>,
}

/// One test a merge agent ran, and whether it passed there.
struct Ran {
    command: String,
    passed: bool,
}

/// One try at a merge agent: a reason to try again, or a fault that stops at once.
enum Attempt {
    Failed(String),
    Stop(Fault),
}

impl From<Fault> for Attempt {
    fn from(fault: Fault) -> Self {
        Attempt::Stop(fault)
    }
}

/// One hand-in that clashes with a merge: its agent, its commit, and the files it changes.
struct Work {
    agent: AgentName,
    work: CommitId,
    /// Whose the work is: one agent's, or a commit an earlier merge combined.
    whose: Whose,
    files: Vec<String>,
}

/// What reaches a leading merge: a clash to fold in, a line the agent printed, or the agent's end.
enum Event {
    Fold(Work),
    Line(String),
    Ended,
}

/// Where a merge's result waits, so each hand-in that joined the merge gets the same outcome.
#[derive(Default)]
struct Outcome {
    slot: Mutex<Option<Result<CommitId, String>>>,
    ready: Condvar,
}

/// A merge that is combining now: the files it covers, the way a clash joins it, and where its result waits.
struct Open {
    files: BTreeSet<String>,
    events: Sender<Event>,
    outcome: Arc<Outcome>,
}

/// What the leading hand-in keeps while its merge runs: the works so far, the clashes waiting for a turn to end, and the inbox its clashes and agent lines arrive in.
struct Lead {
    onto: CommitId,
    works: Vec<Work>,
    /// Clashes that arrived during a turn, kept here so a failed try still combines them.
    waiting: Vec<Work>,
    inbox: Receiver<Event>,
    events: Sender<Event>,
    outcome: Arc<Outcome>,
    /// Agent lines read out of the inbox during a drain, kept in order for the next read.
    parked: VecDeque<Event>,
    /// The merge agent's place on the board.
    shown: Shown,
}

impl Lead {
    /// Shows every work this merge has or will take in, once one more has come.
    fn show_works(&self) {
        let works = || self.works.iter().chain(&self.waiting);
        let agents: Vec<&str> = works().map(|work| work.agent.0.as_str()).collect();
        let files: BTreeSet<&String> = works().flat_map(|work| &work.files).collect();
        self.shown.renamed(Job {
            kind: JobKind::Merging,
            name: agents.join(" + "),
            files: files.into_iter().cloned().collect(),
        });
    }
}

impl AgentMerge {
    /// The merge part that runs `program`, keeps its git folder at `store` and its built copies in `built`, which is outside any .git folder, and says each step with `say`.
    pub fn new(
        program: String,
        store: PathBuf,
        built: PathBuf,
        git: Arc<dyn GitWork>,
        say: fn(&str),
    ) -> Self {
        let unsandboxed = allowed::no_sandbox();
        // Earlier versions of Landfall kept the setup line in the store, where an agent's sandboxed commands could change it, so it is learned again, since Landfall runs it outside the sandbox (ADR-0073).
        let _ = std::fs::remove_file(store.join("landfall-setup.json"));
        AgentMerge {
            program,
            git,
            say,
            limit: LIMIT,
            unsandboxed,
            withheld: unsandboxed.is_some(),
            fixer_may_run: vec![],
            bringing: Mutex::default(),
            open: Mutex::default(),
            setup: Mutex::default(),
            copies: Self::kept_copies(&store, &built),
            waiting: Mutex::default(),
            running: Mutex::default(),
            started: Mutex::default(),
            tried: Mutex::default(),
            board: Arc::new(landfall_core::stand_in::StandInBoard),
            store,
            built,
        }
    }

    /// The same part, whose merge and supervising agents run the tests and checks on a machine with no sandbox only if `allow`; the owner is told once what that machine's agents run.
    pub fn with_tests_without_sandbox(mut self, allow: bool) -> Self {
        let Some(reason) = self.unsandboxed else {
            return self;
        };
        self.withheld = !allow;
        let how = if cfg!(target_os = "linux") {
            " To have the sandbox, install bubblewrap and socat, and on Ubuntu 24.04 bubblewrap's AppArmor profile too (https://code.claude.com/docs/en/sandboxing), then start the server again."
        } else {
            ""
        };
        (self.say)(&if allow {
            format!(
                "Claude Code's sandbox can't run here, since {reason}. {TESTS_WITHOUT_SANDBOX} lets the merge and fixing agents run the tests and checks anyway, so a test an agent changed can do anything you can do.{how}"
            )
        } else {
            format!(
                "Claude Code's sandbox can't run here, since {reason}. So the merge and fixing agents run no tests or checks, and Landfall runs them after each landing.{how} To let the agents run them anyway, start the server with {TESTS_WITHOUT_SANDBOX}."
            )
        });
        self
    }

    /// The same part, whose supervising agent may also run each of `commands`, exactly as written, wherever it may run the tests.
    pub fn with_fixer_commands(mut self, commands: Vec<String>) -> Self {
        self.fixer_may_run = commands;
        self
    }

    /// The same part, with each agent asked to stop once it has run for `limit`.
    pub fn with_limit(mut self, limit: Duration) -> Self {
        self.limit = limit;
        self
    }

    /// The same part, whose agents and runners say on `board` what they are doing.
    pub fn with_board(mut self, board: Arc<dyn Board>) -> Self {
        self.board = board;
        self
    }

    /// Makes the store a bare git folder when it is not there yet, with ids as long as the shared branch's.
    fn ensure_store(&self, onto: &CommitId) -> Result<(), Fault> {
        if self.store.join("HEAD").exists() {
            return Ok(());
        }
        // The store must hold ids of the same length as the server's repository.
        let format = if onto.0.len() == 64 { "sha256" } else { "sha1" };
        let store = self.store.to_string_lossy().into_owned();
        // Refs are kept as files, which the sandbox settings name, whatever the owner's git makes by default.
        git_run(
            Command::new("git"),
            &[
                "-c",
                "init.defaultRefFormat=files",
                "init",
                "-q",
                "--bare",
                &format!("--object-format={format}"),
                &store,
            ],
            None,
        )
        .map(|_| ())
    }

    /// Brings `onto` and then `work` into the store through the git part, one merge at a time.
    fn bring(&self, onto: &CommitId, work: &CommitId) -> Result<(), Fault> {
        let _bringing = lock(&self.bringing);
        if !holds(&self.store, onto)? {
            // Only the commits since the last shared commit brought are packed, so the pack stays small.
            let since = ref_commit(&self.store, "refs/landfall/onto")?;
            let pack = self.git.pack(onto, since.as_ref())?;
            index_pack(&self.store, &pack)?;
            git_run(
                store_git(&self.store),
                &["update-ref", "refs/landfall/onto", &onto.0],
                None,
            )?;
        }
        if !holds(&self.store, work)? {
            let pack = self.git.pack(work, Some(onto))?;
            index_pack(&self.store, &pack)?;
        }
        self.bring_tags();
        Ok(())
    }

    /// Gives the store each tag of the repository whose commit it holds, so a test that reads a tag finds it as in a person's clone.
    fn bring_tags(&self) {
        let Ok(tags) = self.git.tags() else {
            return;
        };
        let have = git_text(
            store_git(&self.store),
            &[
                "for-each-ref",
                "--format=%(refname:short) %(objectname)",
                "refs/tags",
            ],
        )
        .unwrap_or_default();
        for (name, commit) in tags {
            if have
                .lines()
                .any(|line| line == format!("{name} {}", commit.0))
            {
                continue;
            }
            // A tag outside the shared branch's history names a commit the store was never given.
            if holds(&self.store, &commit).unwrap_or(false) {
                let _ = git_run(
                    store_git(&self.store),
                    &["update-ref", &format!("refs/tags/{name}"), &commit.0],
                    None,
                );
            }
        }
    }

    /// Runs the merge agent at most twice, and hands back the combined commit, or the fault that says why it did not land.
    fn run_merge(&self, lead: &mut Lead) -> Result<CommitId, Fault> {
        match self.attempt(lead) {
            Ok(combined) => Ok(combined),
            Err(Attempt::Stop(fault)) => Err(fault),
            Err(Attempt::Failed(reason)) => {
                (self.say)(&format!(
                    "{}: the merge agent failed ({reason}); starting another.",
                    lead.works[0].agent.0
                ));
                // A merge that left the list when its last message was answered goes back on it, so a clash on its files during the second try joins it.
                {
                    let mut open = lock(&self.open);
                    if !open
                        .iter()
                        .any(|merge| Arc::ptr_eq(&merge.outcome, &lead.outcome))
                    {
                        open.push(Open {
                            files: lead
                                .works
                                .iter()
                                .flat_map(|work| work.files.iter().cloned())
                                .collect(),
                            events: lead.events.clone(),
                            outcome: Arc::clone(&lead.outcome),
                        });
                    }
                }
                match self.attempt(lead) {
                    Ok(combined) => Ok(combined),
                    Err(Attempt::Stop(fault)) => Err(fault),
                    Err(Attempt::Failed(reason)) => Err(Fault(format!(
                        "not landed, needs a person: the merge agent failed twice ({reason})"
                    ))),
                }
            }
        }
    }

    /// Makes a folder of its own, runs the merge in it, and takes the folder away again whatever happened.
    fn attempt(&self, lead: &mut Lead) -> Result<CommitId, Attempt> {
        lead.shown.now("making its folder ready");
        let line = self.setup_line(&lead.onto);
        let folder = self.folder_at("merge", &lead.onto, &line, &|| true)?;
        let tried = self.merge_in(&folder, lead, &line);
        // The folder is never kept for another run: what the agent's commands left in it that git ignores would be run later outside the sandbox (ADR-0071).
        self.hand_back(&folder, &line, false);
        tried
    }

    /// Sets up the folder, merges the work into it, runs the agent in it, and commits what it made.
    fn merge_in(&self, folder: &Path, lead: &mut Lead, line: &str) -> Result<CommitId, Attempt> {
        // The setup builds the shared branch before the work is merged in, since nothing builds with conflict markers in it.
        // An agent can combine text in a folder that does not build, and the work may be what mends the setup.
        let (env, not_ready) =
            match setup::run_setup(folder, line, &self.store, self.limit, self.say) {
                Ok(env) => (env, None),
                Err(Attempt::Failed(reason)) => (None, Some(reason)),
                Err(stop) => return Err(stop),
            };
        // Git merges nothing at all over a file the setup wrote or changed, so what the work brings is cleared away, and what the shared branch has is put back.
        let brought = self.brought(&lead.onto, &lead.works[..1])?;
        if !brought.is_empty() {
            // Each name is taken for that file alone, whatever signs are in it.
            let mut clean = vec!["--literal-pathspecs", "clean", "-q", "-f", "--"];
            clean.extend(brought.iter().map(String::as_str));
            let _ = git_raw(folder_git(&self.store, folder), &clean, None);
        }
        git_run(
            folder_git(&self.store, folder),
            &["reset", "-q", "--hard"],
            None,
        )
        .map_err(|_| Attempt::Failed("its folder could not be made".to_string()))?;
        // Git exits non-zero when the merge leaves conflict markers, which the agent is there to fix, so its status is not read.
        let _ = git_raw(
            folder_git(&self.store, folder),
            &[
                "merge",
                "-q",
                "--no-ff",
                "--no-commit",
                &lead.works[0].work.0,
            ],
            None,
        );
        // With no merge under way the work is not in the folder, and landing that would lose it.
        git_run(
            folder_git(&self.store, folder),
            &["rev-parse", "--verify", "-q", "MERGE_HEAD"],
            None,
        )
        .map_err(|_| Attempt::Failed("git could not merge the work into its folder".to_string()))?;
        // What is here now and in neither side was written by the setup or a build, ignored or not, and is kept out of the commit.
        let made = untracked(&self.store, folder, "--directory")?;
        // The index is put back after the agent, so what the agent stages itself, such as all of that, does not count.
        let index = folder.join(git_text(
            folder_git(&self.store, folder),
            &["rev-parse", "--git-path", "index"],
        )?);
        let merged = std::fs::read(&index)
            .map_err(|_| Attempt::Failed("its folder could not be read".to_string()))?;
        let first = &lead.works[0];
        let agent = first.agent.0.clone();
        let landed = history(
            &self.store,
            folder,
            &format!("{}..{}", first.work.0, lead.onto.0),
        )?;
        let handed = history(
            &self.store,
            folder,
            &format!("{}..{}", lead.onto.0, first.work.0),
        )?;
        let listed = first.files.join(", ");
        let mut prompt = format!(
            "You are Landfall's merge agent. The work of agent {agent} clashes as text with work already landed on the shared branch, in these files: {listed}.\n\n\
             This folder holds the shared branch with that work merged in, and git's conflict markers are in those files. Combine both sides so each keeps what it did, and never undo a landed change.\n\n\
             Then run only the tests that cover the clashed files, the few that show the combination works, not the whole suite. Do not commit and do not push, since Landfall commits and lands the result. A new file you leave here lands too, unless git ignores it, so take away what your own runs wrote. Report each test you ran as the command it ran and whether it passed. Nothing is running for the tests here, such as a database, so leave out a test that needs one, and start nothing for it. Landfall lands the result even when a test fails, and then checks the landing itself. A command that could not run its tests at all is not a failed test: find the right way, run it again, and do not report the run that could not start.\n\n\
             What each landing you combine with says it did and why:\n{landed}\n\n\
             What the work being handed in says it did and why:\n{handed}\n",
        );
        // Only what the shared branch names is run, so a hand-in cannot add a command of its own to the list.
        let after = self.wanted_at(&lead.onto).filter(|_| !self.withheld);
        let commands = allowed::Commands::write(
            &self.commands_place(),
            folder,
            after.as_ref(),
            &[],
            self.withheld,
        )?;
        prompt.push('\n');
        prompt.push_str(&commands.told(allowed::Agent::Merge));
        if let Some(reason) = not_ready {
            (self.say)(&format!(
                "{agent}: {reason}; its merge agent starts in a folder that is not made ready."
            ));
            prompt.push_str(&format!(
                "\nThis folder is not made ready, since {reason}, so a test may not start here. Combine the work all the same, and say which tests could not run; Landfall makes a folder ready again and checks the landing itself.\n"
            ));
        }
        for other in &lead.works[1..] {
            let paragraph = self.paragraph(folder, &lead.onto, other)?;
            prompt.push('\n');
            prompt.push_str(&paragraph);
            prompt.push('\n');
        }
        (self.say)(&format!(
            "{agent} clashed with the shared branch in {listed}; a merge agent started on it."
        ));
        let (tests, tokens, secs) =
            self.run_stream(folder, lead, prompt, env.as_ref(), &commands)?;
        drop(commands);
        // The agent's commands can write the worktree's git folder, and what they start may outlive the agent, so the index is written to a new file and put in place by a rename, which follows no link.
        let staged = index.with_extension("landfall");
        let _ = std::fs::remove_file(&staged);
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staged)
            .and_then(|mut file| std::io::Write::write_all(&mut file, &merged))
            .and_then(|_| std::fs::rename(&staged, &index))
            .map_err(|_| Attempt::Failed("its folder could not be staged".to_string()))?;
        // Git's list of clashed files is read before the add, since the add clears it.
        let unmerged = git_text(
            folder_git(&self.store, folder),
            &["diff", "--name-only", "--diff-filter=U"],
        )
        .map_err(|_| Attempt::Failed("its folder could not be read".to_string()))?;
        let mut lands = untracked(&self.store, folder, "--exclude-standard")?;
        lands.retain(|file| {
            !made
                .iter()
                .any(|made| file == made || made.ends_with('/') && file.starts_with(made))
        });
        // What the works bring lands even where the setup wrote the same file, or git ignores it.
        lands.extend(self.brought(&lead.onto, &lead.works)?);
        // One the agent took away or renamed is no longer there.
        lands.retain(|file| {
            std::fs::symlink_metadata(folder.join(file)).is_ok_and(|at| !at.is_dir())
        });
        let named: String = lands
            .iter()
            .map(|file| format!(":(top,literal){file}\0"))
            .collect();
        git_run(folder_git(&self.store, folder), &["add", "-u"], None)
            .and_then(|staged| {
                if named.is_empty() {
                    return Ok(staged);
                }
                git_run(
                    folder_git(&self.store, folder),
                    &["add", "-f", "--pathspec-from-file=-", "--pathspec-file-nul"],
                    Some(named.as_bytes()),
                )
            })
            .map_err(|_| Attempt::Failed("its folder could not be staged".to_string()))?;
        let mut checked: Vec<String> = unmerged
            .lines()
            .map(str::to_string)
            .chain(
                lead.works
                    .iter()
                    .flat_map(|work| work.files.iter().cloned()),
            )
            .collect();
        checked.sort();
        checked.dedup();
        for file in checked {
            // A file the agent deleted has no markers left, so it is not read.
            let Ok(bytes) = std::fs::read(folder.join(&file)) else {
                continue;
            };
            let markers = String::from_utf8_lossy(&bytes)
                .lines()
                .any(|line| line.starts_with("<<<<<<<") || line.starts_with(">>>>>>>"));
            if markers {
                return Err(Attempt::Failed(format!(
                    "it left conflict markers in {file}"
                )));
            }
        }
        // Commit-tree runs no hooks, so the commit is Landfall's own and nothing else runs on it.
        let tree = git_text(folder_git(&self.store, folder), &["write-tree"])?;
        let mut args: Vec<&str> = vec!["commit-tree", tree.as_str(), "-p", lead.onto.0.as_str()];
        for work in &lead.works {
            args.push("-p");
            args.push(work.work.0.as_str());
        }
        let mut landed = vec![];
        for work in &lead.works {
            if work.whose == Whose::Combined {
                // An earlier combined commit's message already names each agent in it, so it is kept, not its agents' subjects under one name.
                let message = git_text(
                    folder_git(&self.store, folder),
                    &["log", "-1", "--format=%B", work.work.0.as_str()],
                )?;
                landed.push(landfall_core::LandedWork::combined(
                    &message,
                    work.work.clone(),
                ));
                continue;
            }
            let range = format!("{}..{}", lead.onto.0, work.work.0);
            let text = git_text(
                folder_git(&self.store, folder),
                // A merge's subject says how work was joined, not what it did.
                &["log", "--reverse", "--no-merges", "--format=%s", &range],
            )?;
            landed.push(landfall_core::LandedWork {
                agent: work.agent.clone(),
                work: work.work.clone(),
                subjects: text.lines().map(str::to_string).collect(),
            });
        }
        let message =
            landfall_core::landing_message(&landed, Some("Combined by Landfall's merge agent."));
        let output = git_run(
            folder_git(&self.store, folder),
            &args,
            Some(message.as_bytes()),
        )?;
        let combined = CommitId(String::from_utf8_lossy(&output).trim().to_string());
        let mut wanted = format!("{}\n^{}\n", combined.0, lead.onto.0);
        for work in &lead.works {
            wanted.push_str(&format!("^{}\n", work.work.0));
        }
        let pack = git_run(
            store_git(&self.store),
            &["pack-objects", "--revs", "--stdout", "-q"],
            Some(wanted.as_bytes()),
        )?;
        self.git.take_in(&pack)?;
        let ran = if tests.is_empty() {
            "no tests".to_string()
        } else {
            let each: Vec<String> = tests
                .iter()
                .map(|test| {
                    let ending = if test.passed { "passed" } else { "failed" };
                    format!("{} ({ending})", runners::cut(&test.command))
                })
                .collect();
            each.join(", ")
        };
        (self.say)(&format!(
            "{agent}: the merge agent combined the work in {secs} seconds, ran {ran}, and used {tokens} tokens."
        ));
        Ok(combined)
    }

    /// The files `works` add or change since each left the shared branch, which `onto` is on.
    fn brought(&self, onto: &CommitId, works: &[Work]) -> Result<Vec<String>, Fault> {
        let mut files = Vec::new();
        for work in works {
            files.extend(names(&git_run(
                store_git(&self.store),
                &[
                    "diff",
                    "--name-only",
                    "-z",
                    "--no-renames",
                    "--diff-filter=d",
                    &format!("{}...{}", onto.0, work.work.0),
                ],
                None,
            )?));
        }
        Ok(files)
    }

    /// Words that tell the agent about one more work that clashes in the same files, with its commits and the diff to fold it in from.
    fn paragraph(&self, folder: &Path, onto: &CommitId, work: &Work) -> Result<String, Attempt> {
        let agent = &work.agent.0;
        let commit = &work.work.0;
        let base = git_text(store_git(&self.store), &["merge-base", &onto.0, commit])?;
        let handed = history(&self.store, folder, &format!("{}..{}", onto.0, commit))?;
        let listed = work.files.join(", ");
        Ok(format!(
            "The work of agent {agent} also changes {listed}, and it is commit {commit}. `git log -p {base}..{commit}` shows what it changed. Fold its changes in too, so every side keeps what it did, and never undo a landed change. What it says it did and why:\n{handed}"
        ))
    }

    /// The message that hands the clashes that arrived during one turn to the agent, so it folds them all in and tests again.
    fn fold_message(
        &self,
        folder: &Path,
        onto: &CommitId,
        works: &[Work],
    ) -> Result<String, Attempt> {
        let mut paragraphs = Vec::new();
        for work in works {
            paragraphs.push(self.paragraph(folder, onto, work)?);
        }
        let opening = if works.len() == 1 {
            "Another hand-in clashes in the same files."
        } else {
            "Other hand-ins clash in the same files."
        };
        Ok(format!(
            "{opening}\n\n{}\n\nRun the tests around it again and report each test you ran.",
            paragraphs.join("\n\n")
        ))
    }

    /// The server's own folder for the commands it writes for its agents, beside the store and reached only by its owner.
    pub(crate) fn commands_place(&self) -> PathBuf {
        self.store.with_extension("commands")
    }

    /// Starts the merge agent that reads messages on its input, sends the first one, and hands back its tests, tokens and seconds.
    fn run_stream(
        &self,
        folder: &Path,
        lead: &mut Lead,
        first: String,
        env: Option<&setup::Env>,
        commands: &allowed::Commands,
    ) -> Result<(Vec<Ran>, u64, u64), Attempt> {
        let started = Instant::now();
        let mut command = Command::new(&self.program);
        setup::with_env(&mut command, env);
        with_own_objects(&mut command, &self.store, folder);
        let mut child = command
            .args(stream_args(commands, &self.store))
            .current_dir(allowed::real(folder))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| Attempt::Failed("it could not start".to_string()))?;
        // Said on disk while it runs, so a server that starts after this one was stopped can end it and take its folder away.
        let marker = runners::mark_running(&self.store, folder, child.id());
        let mut stdin = child.stdin.take();
        // The agent's lines go into the same inbox as the folds, so one loop hears both in order.
        let reader: Option<JoinHandle<()>> = child.stdout.take().map(|out| {
            let events = lead.events.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(out).split(b'\n').map_while(Result::ok) {
                    let _ = events.send(Event::Line(String::from_utf8_lossy(&line).into_owned()));
                }
                let _ = events.send(Event::Ended);
            })
        });
        let result = self.converse(folder, &mut child, &mut stdin, lead, first, started);
        if result.is_err() {
            stop(&mut child);
        }
        drop(stdin);
        if let Some(reader) = reader {
            let _ = reader.join();
        }
        let _ = std::fs::remove_file(&marker);
        keep_folds(lead);
        let (tests, tokens) = result?;
        Ok((tests, tokens, started.elapsed().as_secs()))
    }

    /// Sends the clashes that arrived during each turn as one message when the turn ends, and lets the agent go once every message is answered.
    fn converse(
        &self,
        folder: &Path,
        child: &mut Child,
        stdin: &mut Option<ChildStdin>,
        lead: &mut Lead,
        first: String,
        started: Instant,
    ) -> Result<(Vec<Ran>, u64), Attempt> {
        if !send_message(stdin, &first) {
            return Err(Attempt::Failed(
                "it could not be sent a message".to_string(),
            ));
        }
        let mut sent = 1;
        let mut answered = 0;
        let mut tests: Vec<Ran> = Vec::new();
        let mut tokens = 0;
        lead.shown.now("thinking");
        let mut helpers = steps::Helpers::new(&self.board);
        loop {
            let left = self
                .limit
                .checked_sub(started.elapsed())
                .ok_or_else(|| ran_past(self.limit))?;
            let event = match lead.parked.pop_front() {
                Some(event) => event,
                None => lead.inbox.recv_timeout(left).map_err(|error| match error {
                    RecvTimeoutError::Timeout => ran_past(self.limit),
                    RecvTimeoutError::Disconnected => {
                        Attempt::Failed("it could not be watched".to_string())
                    }
                })?,
            };
            match event {
                Event::Ended => {
                    return Err(Attempt::Failed("it ended before it answered".to_string()));
                }
                // A message sent during a turn gets the turn's one result, so a clash waits for the turn to end.
                Event::Fold(work) => {
                    lead.waiting.push(work);
                    lead.show_works();
                }
                Event::Line(text) => {
                    let Ok(answer) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    if answer.get("type").and_then(Value::as_str) != Some("result") {
                        steps::show(&answer, folder, &lead.shown, &mut helpers);
                        continue;
                    }
                    let errored = answer
                        .get("is_error")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                        || answer.get("subtype").and_then(Value::as_str) != Some("success");
                    if errored {
                        return Err(Attempt::Failed("it reported an error".to_string()));
                    }
                    answered += 1;
                    // A test run again after another clash was folded in counts as it went the last time.
                    let latest = tests_of(&answer);
                    tests.retain(|test| !latest.iter().any(|now| now.command == test.command));
                    tests.extend(latest);
                    tokens += tokens_of(&answer);
                    if answered >= sent {
                        // The list is locked while the inbox is read, so no clash can join between the last look and the close.
                        let mut open = lock(&self.open);
                        while let Ok(next) = lead.inbox.try_recv() {
                            match next {
                                Event::Fold(work) => lead.waiting.push(work),
                                other => lead.parked.push_back(other),
                            }
                        }
                        lead.show_works();
                        if lead.waiting.is_empty() {
                            open.retain(|merge| !Arc::ptr_eq(&merge.outcome, &lead.outcome));
                            drop(open);
                            // Closing the agent's input tells it that no more messages will come.
                            *stdin = None;
                            wait_end(child, started, self.limit)?;
                            return Ok((tests, tokens));
                        }
                        // The lock is let go before the message is written, since a full pipe can hold the write for a long time.
                        drop(open);
                        let text = self.fold_message(folder, &lead.onto, &lead.waiting)?;
                        lead.works.append(&mut lead.waiting);
                        if !send_message(stdin, &text) {
                            return Err(Attempt::Failed(
                                "it could not be sent a message".to_string(),
                            ));
                        }
                        sent += 1;
                    }
                }
            }
        }
    }
}

impl MergeStep for AgentMerge {
    /// Combines `work` onto `onto` with a merge agent, or joins the agent already combining a clash on the same files, and hands back the combined commit or a fault that says why it did not land.
    fn combine(
        &self,
        agent: &AgentName,
        onto: &CommitId,
        work: &CommitId,
        whose: &Whose,
        files: &[String],
    ) -> Result<Merge, Fault> {
        self.ensure_store(onto)?;
        self.bring(onto, work)?;
        let own = Work {
            agent: agent.clone(),
            work: work.clone(),
            whose: whose.clone(),
            files: files.to_vec(),
        };
        let mut open = lock(&self.open);
        if let Some(merge) = open
            .iter_mut()
            .find(|merge| files.iter().any(|file| merge.files.contains(file)))
        {
            merge.files.extend(files.iter().cloned());
            let waiting = Arc::clone(&merge.outcome);
            // A merge leaves the list before its inbox is dropped, and the list is locked here, so this send always reaches a leader.
            let _ = merge.events.send(Event::Fold(own));
            drop(open);
            (self.say)(&format!(
                "{} clashed in {}, where a merge agent is already combining; that agent takes this work in too.",
                agent.0,
                files.join(", ")
            ));
            return wait_for(&waiting).map(Merge::Merged);
        }
        let (events, inbox) = mpsc::channel();
        let outcome = Arc::new(Outcome::default());
        open.push(Open {
            files: files.iter().cloned().collect::<BTreeSet<String>>(),
            events: events.clone(),
            outcome: Arc::clone(&outcome),
        });
        drop(open);
        let mut lead = Lead {
            onto: onto.clone(),
            works: vec![own],
            inbox,
            events,
            outcome: Arc::clone(&outcome),
            waiting: Vec::new(),
            parked: VecDeque::new(),
            shown: Shown::new(&self.board, JobKind::Merging, &agent.0, files),
        };
        let result = self.run_merge(&mut lead);
        lock(&self.open).retain(|merge| !Arc::ptr_eq(&merge.outcome, &outcome));
        let stored = result.clone().map_err(|fault| fault.0);
        *lock(&outcome.slot) = Some(stored);
        outcome.ready.notify_all();
        result.map(Merge::Merged)
    }
}

impl AgentMerge {
    /// Writes on `landed` that it was not checked, and why, so no reader waits for a check that will not come.
    fn not_checked(&self, agent: &AgentName, landed: &CommitId, why: &str) {
        (self.say)(&format!(
            "{}: {} was not checked: {why}.",
            agent.0, landed.0
        ));
        if self
            .git
            .note(landed, &not_checked_note(agent, why))
            .is_err()
        {
            (self.say)(&format!(
                "{}: the note that says {} was not checked could not be written.",
                agent.0, landed.0
            ));
        }
    }
}

impl LandingCheck for AgentMerge {
    /// Waits for the run going now, if any, then clears this landing with every other that waited, unless an earlier run took it already. It logs every failure itself, since the core keeps no log.
    fn check(
        &self,
        agent: &AgentName,
        onto: &CommitId,
        work: &CommitId,
        landed: &CommitId,
        reds: &dyn Reds,
    ) -> Result<(), Fault> {
        let started = lock(&self.started).remove(&landed.0).unwrap_or(0);
        // A check the server stopped during twice is not started a third time, so a check that takes the server down cannot do it at every start.
        if started >= TRIES {
            self.not_checked(
                agent,
                landed,
                "the server stopped twice while its check ran",
            );
            return Ok(());
        }
        // The landing's note says its check has not finished from the moment it waits, so a server that stops meanwhile finds it again.
        let unfinished = |landing: &Waiting, times: u32| {
            let note = unfinished_note(&landing.agent, &landing.onto, &landing.work, times);
            let _ = self.git.note(&landing.landed, &note);
        };
        let landing = Waiting {
            agent: agent.clone(),
            onto: onto.clone(),
            work: work.clone(),
            landed: landed.clone(),
            started,
            shown: Some(Shown::new(&self.board, JobKind::Waiting, &agent.0, &[])),
        };
        unfinished(&landing, started);
        lock(&self.waiting).push(landing);
        let _running = lock(&self.running);
        let mut landings = std::mem::take(&mut *lock(&self.waiting));
        for landing in &mut landings {
            // It waits no longer, since this run takes it.
            landing.shown = None;
        }
        let Some(mut newest) = landings.first() else {
            return Ok(());
        };
        for landing in &landings {
            unfinished(landing, landing.started + 1);
            if self
                .git
                .holds(&landing.landed, &newest.landed)
                .unwrap_or(false)
            {
                newest = landing;
            }
        }
        if let Err(attempt) = self.clear(newest, &landings, reds) {
            let why = match attempt {
                Attempt::Failed(reason) => reason,
                Attempt::Stop(_) => "its folder could not be read".to_string(),
            };
            for landing in &landings {
                self.not_checked(&landing.agent, &landing.landed, &why);
            }
            // The reason above can quote the line the setup agent wrote, which the board never holds.
            let shown = match self.wanted_or_why(&newest.landed) {
                // A repository that names no tests is not told so again after each landing, and no run will ever say whether a fix works there.
                Ok(None) => {
                    reds.fixed_untested(&newest.landed, &|_| true);
                    None
                }
                Ok(Some(_)) => Some("the server's log says why".to_string()),
                Err(why) => Some(why),
            };
            if let Some(why) = shown {
                self.board.happened(landfall_core::Event::NotTested {
                    landings: landings.len(),
                    why,
                });
            }
        }
        Ok(())
    }

    fn unfinished(&self) -> Vec<(AgentName, CommitId, CommitId, CommitId)> {
        let noted = self.git.noted().unwrap_or_default();
        let mut started = lock(&self.started);
        noted
            .into_iter()
            .filter_map(|(landed, note)| {
                let (agent, onto, work, times) = unfinished_of(&note)?;
                started.insert(landed.0.clone(), times);
                (self.say)(&format!(
                    "{}: the check of {} had not finished when the server stopped, so it is run again.",
                    agent.0, landed.0
                ));
                Some((agent, onto, work, landed))
            })
            .collect()
    }
}

/// The landing check for a server where no agent can start: it checks nothing, and each landing's note says so.
pub struct NoAgent {
    git: Arc<dyn GitWork>,
    say: fn(&str),
}

impl NoAgent {
    /// The check that notes through `git` and says with `say` when a note could not be written.
    pub fn new(git: Arc<dyn GitWork>, say: fn(&str)) -> Self {
        NoAgent { git, say }
    }
}

impl LandingCheck for NoAgent {
    fn check(
        &self,
        agent: &AgentName,
        _onto: &CommitId,
        _work: &CommitId,
        landed: &CommitId,
        reds: &dyn Reds,
    ) -> Result<(), Fault> {
        // No run will ever say whether a fix works, so the landing does.
        reds.fixed_untested(landed, &|_| true);
        let why = "nothing can be run on the server's machine, where claude is not installed or not signed in";
        if self
            .git
            .note(landed, &not_checked_note(agent, why))
            .is_err()
        {
            (self.say)(&format!(
                "{}: the note that says {} was not checked could not be written.",
                agent.0, landed.0
            ));
        }
        Ok(())
    }

    /// A check a stopped server cut off cannot run here either, so each is handed back to be noted as not checked.
    fn unfinished(&self) -> Vec<(AgentName, CommitId, CommitId, CommitId)> {
        let noted = self.git.noted().unwrap_or_default();
        noted
            .into_iter()
            .filter_map(|(landed, note)| {
                let (agent, onto, work, _) = unfinished_of(&note)?;
                Some((agent, onto, work, landed))
            })
            .collect()
    }
}

/// How much of the end of what a program printed is kept, in bytes.
const KEPT: usize = 16 * 1024;

/// How many times a check may have started on a landing before the server stops running it again.
const TRIES: u32 = 2;

/// The first line of the note on a landing whose check is waiting or running.
const UNFINISHED: &str = "Landfall's check of this landing has not finished.";

/// The note on a landing whose check is waiting or running, with what the server needs to run it again after a stop.
fn unfinished_note(agent: &AgentName, onto: &CommitId, work: &CommitId, started: u32) -> String {
    format!(
        "{UNFINISHED}\nAgent: {}\nOnto: {}\nWork: {}\nStarted: {started}\n",
        agent.0, onto.0, work.0
    )
}

/// The agent, shared commit, work and times started that an unfinished note holds, or nothing for any other note.
fn unfinished_of(note: &str) -> Option<(AgentName, CommitId, CommitId, u32)> {
    let mut lines = note.lines();
    if lines.next()? != UNFINISHED {
        return None;
    }
    let mut field = |name: &str| lines.next()?.strip_prefix(name).map(str::to_string);
    let agent = field("Agent: ")?;
    let onto = field("Onto: ")?;
    let work = field("Work: ")?;
    let started = field("Started: ")?.parse().ok()?;
    Some((AgentName(agent), CommitId(onto), CommitId(work), started))
}

/// The note on a landing that was not checked, saying why in one sentence.
fn not_checked_note(agent: &AgentName, why: &str) -> String {
    format!("Not checked by Landfall after {} landed: {why}.\n", agent.0)
}

/// Starts the agent program with `args` in `folder` and `prompt` on its standard input, and hands back its answer and the seconds it ran, or why it failed. Each JSON line it prints before its answer is handed to `heard` as it comes. It is stopped once it runs past `limit`, or once `unwanted` says nobody needs its answer.
#[allow(clippy::too_many_arguments)]
fn run_agent(
    program: &str,
    args: &[String],
    folder: &Path,
    prompt: String,
    env: Option<&setup::Env>,
    store: &Path,
    limit: Duration,
    unwanted: &dyn Fn() -> bool,
    mut heard: impl FnMut(&Value) + Send + 'static,
) -> Result<(Value, u64), Attempt> {
    let started = Instant::now();
    let mut command = Command::new(program);
    setup::with_env(&mut command, env);
    with_own_objects(&mut command, store, folder);
    // It stays in the server's group, so Ctrl-C in the owner's terminal stops it too.
    let mut child = command
        .args(args)
        .current_dir(allowed::real(folder))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| Attempt::Failed(format!("it could not start: {program}: {e}")))?;
    // Said on disk while it runs, so a server that starts after this one was stopped can end it.
    let marker = runners::mark_running(store, folder, child.id());
    // The prompt goes in on standard input, never in the command line where other programs can read it.
    if let Some(mut stdin) = child.stdin.take() {
        let prompt = prompt.into_bytes();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&prompt);
        });
    }
    // The answer is read on its own thread, so a full pipe never holds the agent still.
    let reader: Option<JoinHandle<Option<Value>>> = child.stdout.take().map(|out| {
        std::thread::spawn(move || {
            let mut answer = None;
            for line in BufReader::new(out).split(b'\n').map_while(Result::ok) {
                let Ok(said) = serde_json::from_slice::<Value>(&line) else {
                    continue;
                };
                if said.get("type").and_then(Value::as_str) == Some("result") {
                    answer = Some(said);
                } else {
                    heard(&said);
                }
            }
            answer
        })
    });
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < limit && !unwanted() => std::thread::sleep(POLL),
            Ok(None) => {
                stop(&mut child);
                let _ = std::fs::remove_file(&marker);
                return Err(ran_past(limit));
            }
            Err(_) => {
                stop(&mut child);
                let _ = std::fs::remove_file(&marker);
                return Err(Attempt::Failed("it could not be watched".to_string()));
            }
        }
    };
    let _ = std::fs::remove_file(&marker);
    let answer = reader.and_then(|reader| reader.join().ok()).flatten();
    let secs = started.elapsed().as_secs();
    if !status.success() {
        return Err(Attempt::Failed(match status.code() {
            Some(code) => format!("it ended with exit status {code}"),
            None => "it was stopped by a signal".to_string(),
        }));
    }
    let answer = answer.ok_or_else(|| Attempt::Failed("it gave no answer".to_string()))?;
    if answer
        .get("is_error")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Err(Attempt::Failed("it reported an error".to_string()));
    }
    Ok((answer, secs))
}

/// The merge agent's arguments with its answer and its input as JSON lines, so it answers each message in turn, and the `commands` it may run.
fn stream_args(commands: &allowed::Commands, store: &Path) -> Vec<String> {
    let mut args: Vec<String> = AGENT_ARGS.iter().map(|arg| arg.to_string()).collect();
    if let Some(at) = args.iter().position(|arg| arg == "--output-format") {
        args[at + 1] = "stream-json".to_string();
    }
    args.extend(["--input-format", "stream-json", "--verbose"].map(str::to_string));
    args.extend(allowed::args(allowed::Agent::Merge, Some(commands), store));
    args
}

/// Sends one user message to the agent as a JSON line, and says whether it went in.
fn send_message(stdin: &mut Option<ChildStdin>, text: &str) -> bool {
    let line = serde_json::json!({"type": "user", "message": {"role": "user", "content": text}});
    match stdin.as_mut() {
        Some(pipe) => pipe.write_all(format!("{line}\n").as_bytes()).is_ok(),
        None => false,
    }
}

/// Takes in each fold still waiting, in the inbox or for a turn to end, and drops the agent's own lines, since the try that read them has ended.
fn keep_folds(lead: &mut Lead) {
    lead.parked.clear();
    lead.works.append(&mut lead.waiting);
    while let Ok(event) = lead.inbox.try_recv() {
        if let Event::Fold(work) = event {
            lead.works.push(work);
        }
    }
}

/// Waits for the merge agent to end once its input is closed, and fails when it ended with a non-zero status.
fn wait_end(child: &mut Child, started: Instant, limit: Duration) -> Result<(), Attempt> {
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < limit => std::thread::sleep(POLL),
            Ok(None) => return Err(ran_past(limit)),
            Err(_) => return Err(Attempt::Failed("it could not be watched".to_string())),
        }
    };
    if status.success() {
        return Ok(());
    }
    Err(Attempt::Failed(match status.code() {
        Some(code) => format!("it ended with exit status {code}"),
        None => "it was stopped by a signal".to_string(),
    }))
}

/// Waits until the leading hand-in ends its merge, then hands back the commit it made or the fault it hit.
fn wait_for(outcome: &Outcome) -> Result<CommitId, Fault> {
    let mut slot = lock(&outcome.slot);
    loop {
        if let Some(done) = slot.as_ref() {
            return done.clone().map_err(Fault);
        }
        slot = outcome
            .ready
            .wait(slot)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
    }
}

/// The tests the agent said it ran, each once, as it went the last time.
fn tests_of(answer: &Value) -> Vec<Ran> {
    let mut tests: Vec<Ran> = Vec::new();
    let list = answer
        .get("structured_output")
        .and_then(|out| out.get("tests_run"))
        .and_then(Value::as_array);
    for test in list.into_iter().flatten() {
        let command = test
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if command.is_empty() {
            continue;
        }
        tests.retain(|before| before.command != command);
        tests.push(Ran {
            command: command.to_string(),
            passed: test.get("passed").and_then(Value::as_bool).unwrap_or(false),
        });
    }
    tests
}

/// The server keeps only the end of what a failed test printed, so only the last 16 KiB is sent.
fn last_bytes(text: &str) -> &str {
    let mut start = text.len().saturating_sub(KEPT);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

/// The tokens the agent used, counting input, output and both kinds of cache, with a missing count as none.
fn tokens_of(answer: &Value) -> u64 {
    let usage = answer.get("usage");
    [
        "input_tokens",
        "output_tokens",
        "cache_creation_input_tokens",
        "cache_read_input_tokens",
    ]
    .iter()
    .map(|key| {
        usage
            .and_then(|usage| usage.get(*key))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    })
    .sum()
}

/// The log of the commits in `range` as the folder sees them, each with its full message.
fn history(store: &Path, folder: &Path, range: &str) -> Result<String, Attempt> {
    git_text(
        folder_git(store, folder),
        &["log", "--format=commit %H%n%B", range],
    )
    .map_err(|_| Attempt::Failed("its history could not be read".to_string()))
}

/// Stores a git pack in the store, fixing its thin deltas against what the store holds.
fn index_pack(store: &Path, pack: &[u8]) -> Result<(), Fault> {
    git_run(
        store_git(store),
        &["index-pack", "--stdin", "--fix-thin"],
        Some(pack),
    )
    .map(|_| ())
}

/// Whether the store holds `id` as a commit.
fn holds(store: &Path, id: &CommitId) -> Result<bool, Fault> {
    let wanted = format!("{}^{{commit}}", id.0);
    let (status, _) = git_raw(store_git(store), &["cat-file", "-e", &wanted], None)?;
    Ok(status.success())
}

/// The commit a ref names in the store, or `None` when the ref is not there.
fn ref_commit(store: &Path, name: &str) -> Result<Option<CommitId>, Fault> {
    let (status, out) = git_raw(
        store_git(store),
        &["rev-parse", "--verify", "-q", name],
        None,
    )?;
    Ok(status
        .success()
        .then(|| CommitId(String::from_utf8_lossy(&out).trim().to_string())))
}

/// Git on the store, the bare folder this part keeps for itself.
///
/// Git is told the store is its own common folder, so a `commondir` file that an agent's sandboxed command adds at the store's root cannot send it to a repository the command made, with settings that would run outside the sandbox (ADR-0073).
fn store_git(store: &Path) -> Command {
    let mut git = Command::new("git");
    git.arg("--git-dir").arg(store).env("GIT_COMMON_DIR", store);
    git
}

/// Git in an agent's folder, a worktree of the store.
///
/// Git takes its settings and hooks from the store, never from what the folder's `.git` file names: an agent's commands can rewrite that file, and a setting such as `core.fsmonitor` would then run what they chose outside the sandbox (ADR-0071).
fn folder_git(store: &Path, folder: &Path) -> Command {
    let mut git = Command::new("git");
    git.arg("-C").arg(folder).env("GIT_COMMON_DIR", store);
    git
}

/// Where git in an agent's folder writes the objects the agent makes: the folder's own part of the store, which its sandboxed commands may write, since the store's own objects are kept from them (LAND-154).
fn own_objects(store: &Path, folder: &Path) -> Option<PathBuf> {
    let place = git_text(
        folder_git(store, folder),
        &["rev-parse", "--absolute-git-dir"],
    )
    .ok()?;
    Some(PathBuf::from(place).join("objects"))
}

/// Has git that `command` starts in `folder` write new objects to the folder's own place, and read the store's as well.
fn with_own_objects(command: &mut Command, store: &Path, folder: &Path) {
    if let Some(objects) = own_objects(store, folder)
        && std::fs::create_dir_all(&objects).is_ok()
    {
        command
            .env("GIT_OBJECT_DIRECTORY", &objects)
            .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", store.join("objects"));
    }
}

/// The files in an agent's folder that git does not know: with `--directory` all of them, a folder of them as its own name, and with `--exclude-standard` those it does not ignore.
fn untracked(store: &Path, folder: &Path, which: &str) -> Result<Vec<String>, Attempt> {
    git_run(
        folder_git(store, folder),
        &["ls-files", "--others", which, "-z"],
        None,
    )
    .map(|out| names(&out))
    .map_err(|_| Attempt::Failed("its folder could not be read".to_string()))
}

/// Each name of a list whose names end in a zero byte.
fn names(list: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(list)
        .split('\0')
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

/// Runs git with `args`, and `input` on its standard input when there is some, and hands back its exit status and what it printed.
/// Git's own errors are never kept, since they can quote an address or a sign-in.
fn git_raw(
    mut git: Command,
    args: &[&str],
    input: Option<&[u8]>,
) -> Result<(ExitStatus, Vec<u8>), Fault> {
    let failed = |e: std::io::Error| Fault(format!("could not run git {}: {e}", args[0]));
    git.args(args)
        // A sign-in git cannot make on its own must fail, not wait for a person.
        .env("GIT_TERMINAL_PROMPT", "0")
        .envs(IDENTITY)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = git.spawn().map_err(failed)?;
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        stdin.write_all(input).map_err(failed)?;
    }
    let out = child.wait_with_output().map_err(failed)?;
    Ok((out.status, out.stdout))
}

/// Runs git the way `git_raw` does, and hands back what it printed when it succeeded, or a fault that names the command.
fn git_run(git: Command, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>, Fault> {
    let (status, out) = git_raw(git, args, input)?;
    if status.success() {
        Ok(out)
    } else {
        Err(Fault(format!("git {} failed ({status})", args[0])))
    }
}

/// What git printed, as text with its ends trimmed, or a fault when git did not succeed.
fn git_text(git: Command, args: &[&str]) -> Result<String, Fault> {
    Ok(String::from_utf8_lossy(&git_run(git, args, None)?)
        .trim()
        .to_string())
}

/// Asks an agent that is still running to stop, so it passes the stop on to what it started, and ends it outright if it has not ended within the grace time.
fn stop(child: &mut Child) {
    let asked = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    let since = Instant::now();
    while asked && since.elapsed() < GRACE {
        match child.try_wait() {
            Ok(None) => std::thread::sleep(POLL),
            _ => return,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// How the reason of an agent stopped at its limit starts, before how long that was.
const RAN_PAST: &str = "it ran past ";

/// Why an agent was stopped at `limit`, said in minutes when the limit is whole minutes.
fn ran_past(limit: Duration) -> Attempt {
    let secs = limit.as_secs();
    Attempt::Failed(match (secs % 60, secs / 60) {
        (0, 1) => format!("{RAN_PAST}1 minute"),
        (0, minutes) if minutes > 0 => format!("{RAN_PAST}{minutes} minutes"),
        _ => format!("{RAN_PAST}{secs} seconds"),
    })
}

/// Takes the lock, carrying on when an earlier holder panicked, since the value is still whole.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
