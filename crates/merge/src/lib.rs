//! Landfall's merge part. When hand-ins clash as text with work already on
//! the shared branch, one merge agent combines them all in a folder of its own,
//! taking in each clash that arrives while it runs, and the commit it makes goes
//! back to the server to land. After every clean
//! landing, one check agent runs the tests the change could break, and the tests
//! it and work that landed since its base could break together, and its record
//! becomes a git note on the landing. Each test the landing broke, whichever agent saw it
//! fail, is reported to the server as a red.
//! The part keeps a bare git folder of its own, and brings commits into it only
//! through the git part.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use landfall_core::{AgentName, CommitId, Fault, GitWork, LandingCheck, Merge, MergeStep, Reds};
use serde_json::Value;

mod copies;
mod proof;
mod setup;

use proof::{Place, Proved, Ran};

pub use setup::take_down;

/// How long one merge or check agent may run before it is asked to stop, unless the owner sets another limit.
const LIMIT: Duration = Duration::from_secs(600);
/// How long an agent asked to stop is given to end, so what it started can clean up while its folder is still there.
const GRACE: Duration = Duration::from_secs(30);
/// How often a running merge agent is looked at to see whether it has ended.
const POLL: Duration = Duration::from_millis(500);
/// Counts the folders made, so each merge agent gets a folder of its own.
static FOLDERS: AtomicUsize = AtomicUsize::new(0);

/// The arguments of each merge agent: Haiku at high effort, with the owner's settings kept out and only the tools a merge needs.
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
    "--allowedTools",
    "Bash Read Edit Write Glob Grep",
    "--disallowedTools",
    "Bash(git push:*)",
    "--json-schema",
    r#"{"type":"object","properties":{"tests_run":{"type":"array","items":{"type":"object","properties":{"command":{"type":"string"},"passed":{"type":"boolean"},"printed":{"type":"string"}},"required":["command","passed"]}}},"required":["tests_run"]}"#,
];

/// The arguments of each check agent: the merge agent's, but with no tool that edits a file, since a check changes nothing.
const CHECK_ARGS: &[&str] = &[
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
    "--allowedTools",
    "Bash Read Glob Grep",
    "--disallowedTools",
    "Bash(git push:*)",
    "--json-schema",
    r#"{"type":"object","properties":{"tests_run":{"type":"array","items":{"type":"object","properties":{"command":{"type":"string"},"passed":{"type":"boolean"},"printed":{"type":"string"}},"required":["command","passed"]}},"tests_in_repository":{"type":"integer"}},"required":["tests_run","tests_in_repository"]}"#,
];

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

/// The merge part that starts a Claude Code merge agent on a text clash, and a check agent after every clean landing.
pub struct AgentMerge {
    program: String,
    store: PathBuf,
    git: Arc<dyn GitWork>,
    say: fn(&str),
    /// How long one agent may run before it is asked to stop.
    limit: Duration,
    /// Held while commits are brought into the store, so two merges never bring at once.
    bringing: Mutex<()>,
    /// The merges being combined now, so a clash on their files joins the one already running.
    open: Mutex<Vec<Open>>,
    /// The setup line, once it is known in this run of the server.
    setup: Mutex<Option<String>>,
    /// The built copies no agent is using now, ready to be used again.
    copies: Mutex<Vec<PathBuf>>,
    /// Held by the one check agent running now, so each check uses the kept copy, and what its setup brought up, again.
    checking: Mutex<()>,
    /// Held while what the tests need is brought up, so two agents never run that line in the server's own folder at once.
    bringing_up: Mutex<()>,
    /// How many times a check had started on a landing whose check never finished, read from its note when the server starts.
    started: Mutex<HashMap<String, u32>>,
    /// The tests each merge agent ran on the work it combined, by the combined commit, until that work's landing is noted.
    merged: Mutex<HashMap<String, Vec<Ran>>>,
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
}

impl AgentMerge {
    /// The merge part that runs `program`, keeps its git folder at `store`, and says each step with `say`.
    pub fn new(program: String, store: PathBuf, git: Arc<dyn GitWork>, say: fn(&str)) -> Self {
        AgentMerge {
            program,
            git,
            say,
            limit: LIMIT,
            bringing: Mutex::default(),
            open: Mutex::default(),
            setup: Mutex::default(),
            copies: Mutex::new(Self::kept_copies(&store)),
            checking: Mutex::default(),
            bringing_up: Mutex::default(),
            started: Mutex::default(),
            merged: Mutex::default(),
            store,
        }
    }

    /// The same part, with each agent asked to stop once it has run for `limit`.
    pub fn with_limit(mut self, limit: Duration) -> Self {
        self.limit = limit;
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
        git_run(
            Command::new("git"),
            &[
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
        let line = self.setup_line(&lead.onto);
        let folder = self.folder_at("merge", &lead.onto, &line)?;
        let tried = self.merge_in(&folder, lead, &line);
        let _ = std::fs::remove_file(folder.with_extension("setup-made"));
        // A folder whose try failed is taken away, so the next try starts clean.
        self.hand_back(&folder, &line, tried.is_ok());
        tried
    }

    /// Sets up the folder with every side of the merge, runs the agent in it, and commits what it made.
    fn merge_in(&self, folder: &Path, lead: &mut Lead, line: &str) -> Result<CommitId, Attempt> {
        // Git exits non-zero when the merge leaves conflict markers, which the agent is there to fix, so its status is not read.
        git_raw(
            folder_git(folder),
            &[
                "merge",
                "-q",
                "--no-ff",
                "--no-commit",
                &lead.works[0].work.0,
            ],
            None,
        )
        .map_err(|_| Attempt::Failed("its folder could not be made".to_string()))?;
        let services = self.bring_up(&lead.onto)?;
        let env = setup::run_setup(folder, line, self.limit, services.as_ref())?;
        // What the setup wrote is kept out of the merge's commit, since only the agent's combining lands.
        let made = git_run(
            folder_git(folder),
            &["ls-files", "--others", "--exclude-standard", "--directory"],
            None,
        )
        .map_err(|_| Attempt::Failed("its folder could not be read".to_string()))?;
        let kept_out = folder.with_extension("setup-made");
        let anchored: String = String::from_utf8_lossy(&made)
            .lines()
            .map(|file| format!("/{file}\n"))
            .collect();
        std::fs::write(&kept_out, anchored)
            .map_err(|_| Attempt::Failed("its folder could not be made".to_string()))?;
        let first = &lead.works[0];
        let agent = first.agent.0.clone();
        let landed = history(folder, &format!("{}..{}", first.work.0, lead.onto.0))?;
        let handed = history(folder, &format!("{}..{}", lead.onto.0, first.work.0))?;
        let listed = first.files.join(", ");
        let mut prompt = format!(
            "You are Landfall's merge agent. The work of agent {agent} clashes as text with work already landed on the shared branch, in these files: {listed}.\n\n\
             This folder holds the shared branch with that work merged in, and git's conflict markers are in those files. Combine both sides so each keeps what it did, and never undo a landed change.\n\n\
             Then run only the tests that cover the clashed files, the few that show the combination works, not the whole suite. Do not commit and do not push, since Landfall commits and lands the result. Report each test you ran as the command it ran and whether it passed. {REPORT} Landfall lands the result even when a test fails, and announces each test the combination broke. A command that could not run its tests at all is not a failed test: find the right way, run it again, and do not report the run that could not start.\n\n\
             What each landing you combine with says it did and why:\n{landed}\n\n\
             What the work being handed in says it did and why:\n{handed}\n",
        );
        for other in &lead.works[1..] {
            let paragraph = self.paragraph(folder, &lead.onto, other)?;
            prompt.push('\n');
            prompt.push_str(&paragraph);
            prompt.push('\n');
        }
        (self.say)(&format!(
            "{agent} clashed with the shared branch in {listed}; a merge agent started on it."
        ));
        let (mut tests, tokens, secs) = self.run_stream(folder, lead, prompt, env.as_ref())?;
        // Git's list of clashed files is read before the add, since the add clears it.
        let unmerged = git_text(
            folder_git(folder),
            &["diff", "--name-only", "--diff-filter=U"],
        )
        .map_err(|_| Attempt::Failed("its folder could not be read".to_string()))?;
        let mut add = folder_git(folder);
        add.arg("-c")
            .arg(format!("core.excludesFile={}", kept_out.display()));
        git_run(add, &["add", "-A"], None)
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
        let tree = git_text(folder_git(folder), &["write-tree"])?;
        let mut args: Vec<&str> = vec!["commit-tree", tree.as_str(), "-p", lead.onto.0.as_str()];
        for work in &lead.works {
            args.push("-p");
            args.push(work.work.0.as_str());
        }
        let names: Vec<&str> = lead.works.iter().map(|work| work.work.0.as_str()).collect();
        let mut message = format!(
            "Land {}\n\nCombined by Landfall's merge agent.\n",
            names.join(", ")
        );
        let mut subjects = String::new();
        for work in &lead.works {
            let range = format!("{}..{}", lead.onto.0, work.work.0);
            let text = git_text(
                folder_git(folder),
                &["log", "--reverse", "--format=%s", &range],
            )?;
            for subject in text.lines() {
                subjects.push_str(subject);
                subjects.push('\n');
            }
        }
        if !subjects.is_empty() {
            message.push('\n');
            message.push_str(&subjects);
        }
        let output = git_run(folder_git(folder), &args, Some(message.as_bytes()))?;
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
        let ran = listed_of(&proof::unproved(&tests, &lead.onto, &combined).lines);
        let mut merged = lock(&self.merged);
        for work in &lead.works {
            // Work combined once and clashing again brings what was found on it, so a break seen then is still proved.
            for before in merged.remove(&work.work.0).unwrap_or_default() {
                if !tests.iter().any(|test| test.command == before.command) {
                    tests.push(before);
                }
            }
        }
        merged.insert(combined.0.clone(), tests);
        drop(merged);
        (self.say)(&format!(
            "{agent}: the merge agent combined the work in {secs} seconds, ran {ran}, and used {tokens} tokens."
        ));
        Ok(combined)
    }

    /// Words that tell the agent about one more work that clashes in the same files, with its commits and the diff to fold it in from.
    fn paragraph(&self, folder: &Path, onto: &CommitId, work: &Work) -> Result<String, Attempt> {
        let agent = &work.agent.0;
        let commit = &work.work.0;
        let base = git_text(store_git(&self.store), &["merge-base", &onto.0, commit])?;
        let handed = history(folder, &format!("{}..{}", onto.0, commit))?;
        let listed = work.files.join(", ");
        Ok(format!(
            "The work of agent {agent} also changes {listed}, and it is commit {commit}. `git diff {base} {commit}` shows what it changed. Fold its changes in too, so every side keeps what it did, and never undo a landed change. What it says it did and why:\n{handed}"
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

    /// Starts the merge agent that reads messages on its input, sends the first one, and hands back its tests, tokens and seconds.
    fn run_stream(
        &self,
        folder: &Path,
        lead: &mut Lead,
        first: String,
        env: Option<&setup::Env>,
    ) -> Result<(Vec<Ran>, u64, u64), Attempt> {
        let started = Instant::now();
        let mut command = Command::new(&self.program);
        setup::with_env(&mut command, env);
        let mut child = command
            .args(stream_args())
            .current_dir(folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| Attempt::Failed("it could not start".to_string()))?;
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
                Event::Fold(work) => lead.waiting.push(work),
                Event::Line(text) => {
                    let Ok(answer) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    if answer.get("type").and_then(Value::as_str) != Some("result") {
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
        files: &[String],
    ) -> Result<Merge, Fault> {
        self.ensure_store(onto)?;
        self.bring(onto, work)?;
        let own = Work {
            agent: agent.clone(),
            work: work.clone(),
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
    /// The turn of the one check agent, or of the copy made ready at start, waited for when another holds it, which the log says for `agent`.
    pub(crate) fn turn(
        &self,
        agent: Option<&AgentName>,
        waits: impl FnOnce(),
    ) -> MutexGuard<'_, ()> {
        if let Ok(turn) = self.checking.try_lock() {
            return turn;
        }
        waits();
        if let Some(agent) = agent {
            (self.say)(&format!(
                "{}: its check agent waits its turn, since one check agent runs at a time.",
                agent.0
            ));
        }
        lock(&self.checking)
    }

    /// Makes a folder of its own at the landing, in the check agents' turn, runs `run` in it, which says whether it ended well, and takes the folder away again whatever happened.
    fn at_landing(
        &self,
        landing: &Landed,
        started: u32,
        run: impl FnOnce(&Path) -> Result<(Checked, bool), Attempt>,
    ) -> Result<Checked, Attempt> {
        // The landing's note says its check has not finished from the moment it waits or starts, so a server that stops meanwhile finds it again.
        let unfinished = |times: u32| {
            let note = unfinished_note(landing.agent, landing.onto, landing.work, times);
            let _ = self.git.note(landing.landed, &note);
        };
        let _turn = self.turn(Some(landing.agent), || unfinished(started));
        unfinished(started + 1);
        let line = self.setup_line(landing.landed);
        let folder = self.folder_at("check", landing.landed, &line)?;
        let ran = run(&folder);
        // A folder whose check failed or ran out of time is taken away, since what its agent started may still be in it.
        self.hand_back(&folder, &line, matches!(ran, Ok((_, true))));
        ran.map(|(checked, _)| checked)
    }

    /// Sets up the folder at the landing, runs the check agent in it, proves what it found, and hands back the record of both and whether both ended in time.
    fn check_in(
        &self,
        folder: &Path,
        landing: &Landed,
        base: &CommitId,
        reds: &dyn Reds,
    ) -> Result<(Checked, bool), Attempt> {
        let Landed {
            agent,
            onto,
            work,
            landed,
        } = *landing;
        // The line is known by now, since the folder was chosen by it.
        let line = self.setup_line(landed);
        let services = self.bring_up(landed)?;
        let env = setup::run_setup(folder, &line, self.limit, services.as_ref())?;
        // The agent is told how its folder was made ready, so it runs tests the same way and builds nothing again.
        let ready = if line.is_empty() {
            String::new()
        } else {
            format!(
                " The folder is already made ready for you by `{line}`, and you start with the environment that left: do not build or set it up again, and run each test with the tools and from the folder that line and the repository's instructions use."
            )
        };
        let place = Place {
            folder,
            line: &line,
            env: env.as_ref(),
            services: services.as_ref(),
        };
        let open = proof::open_reds(reds);
        // An open red ends when its own command passes, so the agent is given each one word for word.
        let red_tests = if open.is_empty() {
            String::new()
        } else {
            let listed: Vec<String> = open
                .iter()
                .map(|kept| format!("- {}\n", kept.red.check.0))
                .collect();
            format!(
                "These tests are known to fail on the shared branch. When this change could mend or break one, run it with exactly this command. Skip one that is not a command:\n{}\n",
                listed.concat()
            )
        };
        let handed_history = history(folder, &format!("{}..{}", onto.0, work.0))?;
        // The work holds the shared commit when nothing landed after its base, so there is one change to check, not two.
        let alone = base.0 == onto.0;
        let (situation, changes, pick, landed_part, since) = if alone {
            (
                "on the newest shared commit, so it landed alone".to_string(),
                format!("The work's change is `git diff {} {}`.", base.0, work.0),
                "Read the change, then run only the tests that this change could break: not the whole suite. When the change can break no test, as a change to a document cannot, run none.",
                String::new(),
                format!("Landed alone on: {}", onto.0),
            )
        } else {
            let landed_history = history(folder, &format!("{}..{}", work.0, onto.0))?;
            (
                "on top of work that landed after that work's base, and nobody has run the two together yet".to_string(),
                format!(
                    "The work's own change is `git diff {base} {work}`, and what landed since its base is `git diff {base} {onto}`.",
                    base = base.0,
                    work = work.0,
                    onto = onto.0
                ),
                "Read both changes, then run the tests that the work's own change could break, and the tests that the two changes could break together: not the whole suite, and not a test that only what landed since its base could break, since that work had a check of its own. When the work's own change can break no test, as a change to a document cannot, run only the tests the two could break together, or none.",
                format!("What the work that landed since its base says it did and why:\n{landed_history}\n\n"),
                format!("Landed since its base: {}..{}", base.0, onto.0),
            )
        };
        let prompt = format!(
            "You are Landfall's check agent. The work of agent {agent} has just landed on the shared branch by a clean merge, {situation}.\n\n\
             This folder holds the shared branch as it landed, commit {landed}.{ready} {changes}\n\n\
             {pick} Run tests only: skip lint, format and every other check that is not a test. Before you run any test, append one line `picked <command>` for each test command you picked to the file named in the environment variable LANDFALL_TESTS, and after each test ends append `passed <command>` or `failed <command>` there, so Landfall knows what ran if you run out of time. Run each test in the foreground and wait for it to end, however long it takes, and never sleep to wait for one. Change, commit and push nothing in this folder, since Landfall writes your report as a note on the landing. A command that could not run its tests at all, because of the folder it ran in or of something missing around it, is not a failed test: find the right way, run it again, and neither list nor report the run that could not start. Report each test you ran as the command it ran and whether it passed, and how many tests the repository holds in all, as you counted them. {REPORT} Landfall runs each failed test again, on this landing and before it, and announces the ones this landing broke; you fix nothing.\n\n\
             {red_tests}{landed_part}What the work just landed says it did and why:\n{handed_history}\n",
            agent = agent.0,
            landed = landed.0,
        );
        (self.say)(&format!(
            "{}: a check agent started on {}{}.",
            agent.0,
            landed.0,
            if alone {
                ", which landed alone"
            } else {
                ", since work landed after its base"
            }
        ));
        let tests_file = PathBuf::from(format!("{}.tests", folder.display()));
        let started = Instant::now();
        let answer = run_agent(
            &self.program,
            CHECK_ARGS,
            folder,
            prompt,
            self.limit,
            env.as_ref(),
            Some(&tests_file),
        );
        let listed = std::fs::read_to_string(&tests_file).unwrap_or_default();
        let _ = std::fs::remove_file(&tests_file);
        let head = format!(
            "Checked by Landfall's check agent after {} landed.\nWork: {}\n{since}\n",
            agent.0, work.0
        );
        let (answer, secs) = match answer {
            Ok(done) => done,
            // An agent stopped at its limit still leaves its list, so the note says what it ran and what it picked and did not run, and each test it saw fail is proved as any other.
            Err(Attempt::Failed(reason)) if started.elapsed() >= self.limit => {
                let (mut ran, left) = picked_of(&listed);
                let proved = self.prove(agent, &place, &mut ran, reds, onto, landed);
                (self.say)(&format!(
                    "{}: the check agent failed ({reason}), after it ran {} of the {} tests it picked: {}.",
                    agent.0,
                    ran.len(),
                    ran.len() + left.len(),
                    listed_of(&proved.lines)
                ));
                let mut record = format!(
                    "{head}The agent ran out of time ({reason}). It ran {} of the {} tests it picked:\n",
                    ran.len(),
                    ran.len() + left.len()
                );
                record.push_str(&lines(&proved.lines));
                record.push_str("Picked and not run:\n");
                // The note cuts each command as `Ran::short` does.
                let left: Vec<String> = left
                    .iter()
                    .map(|test| test.chars().take(80).collect())
                    .collect();
                record.push_str(&lines(&left));
                return Ok((Checked { record, proved }, false));
            }
            Err(other) => return Err(other),
        };
        let mut tests = tests_of(&answer);
        let proved = self.prove(agent, &place, &mut tests, reds, onto, landed);
        let total = answer
            .get("structured_output")
            .and_then(|out| out.get("tests_in_repository"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        (self.say)(&format!(
            "{}: the check agent ran {}, {} of the {total} tests it counted in the repository (its own count, not checked by Landfall), in {secs} seconds, and used {} tokens.",
            agent.0,
            listed_of(&proved.lines),
            tests.len(),
            tokens_of(&answer)
        ));
        let record = format!(
            "{head}Ran {} of the {total} tests the agent counted in the repository (its own count, not checked by Landfall):\n{}",
            tests.len(),
            lines(&proved.lines)
        );
        let ended_well = proved.ended_well;
        Ok((Checked { record, proved }, ended_well))
    }

    /// Brings the landing and what it landed on into the store, and hands back the base its work grew from.
    fn bring_landing(&self, landing: &Landed) -> Result<CommitId, Attempt> {
        let Landed {
            onto, work, landed, ..
        } = *landing;
        let filled = |_: Fault| Attempt::Failed("its copy could not be filled".to_string());
        self.ensure_store(onto).map_err(filled)?;
        self.bring(onto, work).map_err(filled)?;
        {
            let _bringing = lock(&self.bringing);
            if !holds(&self.store, landed).map_err(filled)? {
                let pack = self.git.pack(landed, Some(onto)).map_err(filled)?;
                index_pack(&self.store, &pack).map_err(filled)?;
            }
        }
        let text = git_text(store_git(&self.store), &["merge-base", &onto.0, &work.0]);
        Ok(CommitId(text.map_err(filled)?))
    }

    /// Runs the check at the landing and hands back its record, or the reason it did not finish.
    fn checked(&self, landing: &Landed, started: u32, reds: &dyn Reds) -> Result<Checked, Attempt> {
        let base = self.bring_landing(landing)?;
        self.at_landing(landing, started, |folder| {
            self.check_in(folder, landing, &base, reds)
        })
    }

    /// Proves, in a folder at the landing, what the merge agent's own tests found on the work it combined.
    fn prove_merge(
        &self,
        landing: &Landed,
        tests: &[Ran],
        reds: &dyn Reds,
    ) -> Result<Proved, Attempt> {
        self.bring_landing(landing)?;
        let checked = self.at_landing(landing, 0, |folder| {
            let line = self.setup_line(landing.landed);
            let services = self.bring_up(landing.landed)?;
            let env = setup::run_setup(folder, &line, self.limit, services.as_ref())?;
            let place = Place {
                folder,
                line: &line,
                env: env.as_ref(),
                services: services.as_ref(),
            };
            let mut tests = tests.to_vec();
            let proved = self.prove(
                landing.agent,
                &place,
                &mut tests,
                reds,
                landing.onto,
                landing.landed,
            );
            let ended_well = proved.ended_well;
            Ok((
                Checked {
                    record: String::new(),
                    proved,
                },
                ended_well,
            ))
        })?;
        Ok(checked.proved)
    }

    /// Writes the record as the landing's note, then reports each red `kind` agent's tests opened, and each open red they ended.
    fn settle(&self, kind: &str, landing: &Landed, checked: Checked, reds: &dyn Reds) {
        let (agent, landed) = (&landing.agent.0, landing.landed);
        if self.git.note(landed, &checked.record).is_err() {
            (self.say)(&format!(
                "{agent}: the {kind} agent's note could not be written on {}.",
                landed.0
            ));
        }
        for red in checked.proved.reds {
            let cut: String = red.check.0.chars().take(80).collect();
            match reds.report(red) {
                Ok(kept) => (self.say)(&format!(
                    "{agent}: the {kind} agent's failed test {cut} was reported as red {} on {}.",
                    kept.number, landed.0
                )),
                Err(_) => (self.say)(&format!(
                    "{agent}: the {kind} agent's failed test {cut} could not be reported as a red on {}.",
                    landed.0
                )),
            }
        }
        for number in checked.proved.passed {
            match reds.passed(number, landed) {
                Ok(true) => (self.say)(&format!(
                    "{agent}: the test of red {number} passes on {}, so the red is fixed.",
                    landed.0
                )),
                Ok(false) => {}
                Err(_) => (self.say)(&format!(
                    "{agent}: the test of red {number} passes on {}, but the red could not be marked fixed.",
                    landed.0
                )),
            }
        }
    }

    /// Writes on `landed` that it was not checked, and why, so no reader waits for a check that will not come.
    fn not_checked(&self, agent: &AgentName, landed: &CommitId, why: &str) {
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
    /// Checks `work` as it landed, with the work that landed since its base if any, and logs every failure itself, since the core keeps no log.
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
            (self.say)(&format!(
                "{}: the server stopped twice while {} was checked, so its note says it was not checked.",
                agent.0, landed.0
            ));
            return Ok(());
        }
        let landing = Landed {
            agent,
            onto,
            work,
            landed,
        };
        match self.checked(&landing, started, reds) {
            Ok(checked) => {
                self.settle("check", &landing, checked, reds);
                Ok(())
            }
            Err(Attempt::Failed(reason)) => {
                self.not_checked(agent, landed, &format!("the check agent failed ({reason})"));
                (self.say)(&format!(
                    "{}: the check agent failed ({reason}), so the note on {} says it was not checked.",
                    agent.0, landed.0
                ));
                Ok(())
            }
            Err(Attempt::Stop(_)) => {
                self.not_checked(
                    agent,
                    landed,
                    "the check agent failed (its folder could not be read)",
                );
                (self.say)(&format!(
                    "{}: the check agent failed (its folder could not be read), so the note on {} says it was not checked.",
                    agent.0, landed.0
                ));
                Ok(())
            }
        }
    }

    fn combined(
        &self,
        agent: &AgentName,
        onto: &CommitId,
        work: &CommitId,
        landed: &CommitId,
        reds: &dyn Reds,
    ) {
        let landing = Landed {
            agent,
            onto,
            work,
            landed,
        };
        let tests = lock(&self.merged).remove(&work.0).unwrap_or_default();
        let open = proof::open_reds(reds);
        let mut proved = proof::unproved(&tests, onto, landed);
        // A merge whose every test passed needs no folder, so its note is written at once.
        if proof::needs_proof(&tests, &open) {
            match self.prove_merge(&landing, &tests, reds) {
                Ok(done) => proved = done,
                // The agent's word stands when Landfall cannot run its tests again, so no break goes unannounced.
                Err(_) => (self.say)(&format!(
                    "{}: the merge agent's tests could not be run again on {}, so each that failed is taken as a new break.",
                    agent.0, landed.0
                )),
            }
        }
        (self.say)(&format!(
            "{}: the merge agent's tests on {}: {}.",
            agent.0,
            landed.0,
            listed_of(&proved.lines)
        ));
        let why = "a merge agent combined this work with work already landed, and ran the tests around the clash";
        let record = format!("{}{}", not_checked_note(agent, why), lines(&proved.lines));
        self.settle("merge", &landing, Checked { record, proved }, reds);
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
        _reds: &dyn Reds,
    ) -> Result<(), Fault> {
        let why = "no check agent can start on the server's machine, where claude is not installed or not signed in";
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
}

/// One landing being checked: whose work it is, the shared commit it landed on, the work, and the commit it landed as.
struct Landed<'a> {
    agent: &'a AgentName,
    onto: &'a CommitId,
    work: &'a CommitId,
    landed: &'a CommitId,
}

/// What a check leaves: the record that becomes the landing's note, and what its tests proved.
struct Checked {
    record: String,
    proved: Proved,
}

/// How an agent reports a test so Landfall can run it again.
const REPORT: &str = "Write each command on one line, so that it runs again with `sh` from the top of this folder, with any `cd` it needs in it. Never write a password, a token or an address that holds one into a command: what the setup line exports is set when it runs again. For each test that failed, give the end of what it printed as `printed`, copied and not retold.";

/// Each of `items` on a line of its own.
fn lines(items: &[String]) -> String {
    items.iter().map(|item| format!("{item}\n")).collect()
}

/// Each of `tests` in one line for the log.
fn listed_of(tests: &[String]) -> String {
    if tests.is_empty() {
        "no tests".to_string()
    } else {
        tests.join(", ")
    }
}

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

/// Starts the agent program with `args` in `folder` and `prompt` on its standard input, and hands back its answer and the seconds it ran, or why it failed.
fn run_agent(
    program: &str,
    args: &[&str],
    folder: &Path,
    prompt: String,
    limit: Duration,
    env: Option<&setup::Env>,
    tests_file: Option<&Path>,
) -> Result<(Value, u64), Attempt> {
    let started = Instant::now();
    let mut command = Command::new(program);
    setup::with_env(&mut command, env);
    if let Some(file) = tests_file {
        command.env("LANDFALL_TESTS", file);
    }
    let mut child = command
        .args(args)
        .current_dir(folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Attempt::Failed("it could not start".to_string()))?;
    // The prompt goes in on standard input, never in the command line where other programs can read it.
    if let Some(mut stdin) = child.stdin.take() {
        let prompt = prompt.into_bytes();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&prompt);
        });
    }
    // The answer is read on its own thread, so a full pipe never holds the agent still.
    let reader: Option<JoinHandle<Vec<u8>>> = child.stdout.take().map(|mut out| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = out.read_to_end(&mut bytes);
            bytes
        })
    });
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < limit => std::thread::sleep(POLL),
            Ok(None) => {
                stop(&mut child);
                return Err(ran_past(limit));
            }
            Err(_) => {
                stop(&mut child);
                return Err(Attempt::Failed("it could not be watched".to_string()));
            }
        }
    };
    let printed = reader
        .and_then(|reader| reader.join().ok())
        .unwrap_or_default();
    let secs = started.elapsed().as_secs();
    if !status.success() {
        return Err(Attempt::Failed(match status.code() {
            Some(code) => format!("it ended with exit status {code}"),
            None => "it was stopped by a signal".to_string(),
        }));
    }
    let answer: Value = serde_json::from_slice(&printed)
        .map_err(|_| Attempt::Failed("its answer was not JSON".to_string()))?;
    if answer
        .get("is_error")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Err(Attempt::Failed("it reported an error".to_string()));
    }
    Ok((answer, secs))
}

/// The merge agent's arguments with its answer and its input as JSON lines, so it answers each message in turn.
fn stream_args() -> Vec<&'static str> {
    let mut args = AGENT_ARGS.to_vec();
    if let Some(at) = args.iter().position(|arg| *arg == "--output-format") {
        args[at + 1] = "stream-json";
    }
    args.extend(["--input-format", "stream-json", "--verbose"]);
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
        let printed = test.get("printed").and_then(Value::as_str).unwrap_or("");
        tests.retain(|before| before.command != command);
        tests.push(Ran {
            command: command.to_string(),
            passed: test.get("passed").and_then(Value::as_bool).unwrap_or(false),
            printed: last_bytes(printed).to_string(),
        });
    }
    tests
}

/// From the list a check agent kept as it went, each test it ran, each once, as it went the last time, and each test it picked and did not run.
fn picked_of(listed: &str) -> (Vec<Ran>, Vec<String>) {
    let mut picked: Vec<String> = Vec::new();
    let mut ran: Vec<Ran> = Vec::new();
    for line in listed.lines() {
        let Some((word, command)) = line.split_once(' ') else {
            continue;
        };
        let command = command.trim().to_string();
        match word {
            "picked" if !picked.contains(&command) => picked.push(command),
            "passed" | "failed" if !command.is_empty() => {
                ran.retain(|before| before.command != command);
                ran.push(Ran {
                    command,
                    passed: word == "passed",
                    printed: String::new(),
                });
            }
            _ => {}
        }
    }
    let left = picked
        .into_iter()
        .filter(|command| !ran.iter().any(|done| done.command == *command))
        .collect();
    (ran, left)
}

/// The server keeps only the end of what a failed test printed, so only the last 16 KiB is sent.
fn last_bytes(text: &str) -> &str {
    const KEPT: usize = 16 * 1024;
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
fn history(folder: &Path, range: &str) -> Result<String, Attempt> {
    git_text(
        folder_git(folder),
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
fn store_git(store: &Path) -> Command {
    let mut git = Command::new("git");
    git.arg("--git-dir").arg(store);
    git
}

/// Git in an agent's folder, a worktree of the store.
fn folder_git(folder: &Path) -> Command {
    let mut git = Command::new("git");
    git.arg("-C").arg(folder);
    git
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
        .env("GIT_AUTHOR_NAME", "Landfall")
        .env("GIT_AUTHOR_EMAIL", "landfall@localhost")
        .env("GIT_COMMITTER_NAME", "Landfall")
        .env("GIT_COMMITTER_EMAIL", "landfall@localhost")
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

/// Why an agent was stopped at `limit`, said in minutes when the limit is whole minutes.
fn ran_past(limit: Duration) -> Attempt {
    let secs = limit.as_secs();
    Attempt::Failed(match (secs % 60, secs / 60) {
        (0, 1) => "it ran past 1 minute".to_string(),
        (0, minutes) if minutes > 0 => format!("it ran past {minutes} minutes"),
        _ => format!("it ran past {secs} seconds"),
    })
}

/// Takes the lock, carrying on when an earlier holder panicked, since the value is still whole.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
