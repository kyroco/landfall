//! What happens to a landing after it is answered. Every landing still waiting
//! is cleared by one run on the newest of them: the repository names the tests
//! in doubt, several runners share them out, each in a built folder of its own,
//! and a test that fails is run on the landings since it last passed, to find
//! the one that broke it (docs/adr/ADR-0055). Landfall starts no database.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::File;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use landfall_core::{AgentName, CheckName, CommitId, KeptRed, Red, Reds};
use serde_json::{Value, json};

use super::settings::{self, AfterLanding};
use super::{
    AgentMerge, Attempt, GRACE, POLL, folder_git, git_run, git_text, last_bytes, lock, setup,
    store_git,
};

/// The file in the store that keeps where each test last passed.
const SAVED: &str = "landfall-passed.json";
/// The exit code a command ends with when what it was given cannot run on this machine, such as a test that needs a database.
const NOT_HERE: i32 = 77;
/// How often a running command is looked at to see whether it has ended: often, since most end within seconds and a run has many.
const LOOK: Duration = Duration::from_millis(50);
/// How many smaller groups one group that failed is split into before the rest is left for the next run, so a run where everything fails still ends.
const SPLITS: usize = 48;
/// How far back a landing that broke a test is looked for.
const BACK: &str = "--max-count=500";
/// How many names one line of a note lists.
const LISTED: usize = 20;
/// The name a red has when the repository's folder can no longer be made ready.
const SETUP: &str = "making a folder ready";

/// A landing waiting to be cleared.
pub(crate) struct Waiting {
    pub agent: AgentName,
    pub onto: CommitId,
    pub work: CommitId,
    pub landed: CommitId,
    /// How many times a run had started on it before the server stopped.
    pub started: u32,
}

/// What Landfall remembers between runs.
#[derive(Default)]
struct Memory {
    /// The landing the last run was on.
    since: Option<CommitId>,
    /// Where each test last passed.
    passed: BTreeMap<String, CommitId>,
    /// Each test that failed when it last ran.
    failing: BTreeSet<String>,
    /// Each test that could not run on this machine.
    apart: BTreeSet<String>,
    /// Each test a run left without an answer.
    doubt: BTreeSet<String>,
}

/// What came of one test.
enum Outcome {
    Passed,
    /// It failed, then passed when run again.
    Flaky,
    /// It failed twice, with the end of what it printed.
    Failed(String),
    NotHere,
    /// It ran past the limit or could not start, or its group was never told apart.
    Unfinished,
}

/// Where a failure came from.
enum Origin {
    /// One of these landings broke it, after the commit named first.
    Broke(Vec<CommitId>),
    Before,
}

/// How one command ended.
enum Ended {
    Passed,
    Failed(String),
    NotHere,
    Unfinished,
}

/// One thing for a runner to do: a check run whole, or a group of tests given to the run command.
struct Job {
    command: String,
    names: Vec<String>,
    whole: bool,
}

/// A folder made ready, and the environment that left.
struct Runner {
    folder: PathBuf,
    env: Option<setup::Env>,
    /// Whether everything it ran ended by itself, so nothing is left in the folder.
    clean: bool,
}

/// What the runners found.
#[derive(Default)]
struct Found {
    outcomes: BTreeMap<String, Outcome>,
    /// How many groups failed together and passed once split.
    split: usize,
}

impl Memory {
    fn read(store: &Path) -> Self {
        let saved: Value = std::fs::read(store.join(SAVED))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let names = |key: &str| {
            let list = saved.get(key).and_then(Value::as_array);
            list.into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        };
        Memory {
            since: saved
                .get("since")
                .and_then(Value::as_str)
                .map(|id| CommitId(id.to_string())),
            passed: saved
                .get("passed")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .filter_map(|(name, at)| Some((name.clone(), CommitId(at.as_str()?.to_string()))))
                .collect(),
            failing: names("failing"),
            apart: names("apart"),
            doubt: names("doubt"),
        }
    }

    fn save(&self, store: &Path) -> std::io::Result<()> {
        let passed: BTreeMap<&str, &str> = self
            .passed
            .iter()
            .map(|(name, at)| (name.as_str(), at.0.as_str()))
            .collect();
        let saved = json!({
            "since": self.since.as_ref().map(|at| &at.0),
            "passed": passed,
            "failing": self.failing,
            "apart": self.apart,
            "doubt": self.doubt,
        });
        // Written beside and then moved, so a server stopped meanwhile leaves the old one whole.
        let beside = store.join(format!("{SAVED}.new"));
        std::fs::write(&beside, saved.to_string())?;
        std::fs::rename(beside, store.join(SAVED))
    }

    fn knows(&self, name: &str) -> bool {
        self.passed.contains_key(name)
            || self.failing.contains(name)
            || self.apart.contains(name)
            || self.doubt.contains(name)
    }
}

impl AgentMerge {
    /// Clears `landings` with one run on `newest`, which holds them all: writes each its note, opens and ends reds, and remembers what passed. Hands back why when nothing could be run.
    pub(crate) fn clear(
        &self,
        newest: &Waiting,
        landings: &[Waiting],
        reds: &dyn Reds,
    ) -> Result<(), Attempt> {
        let begun = Instant::now();
        let at = &newest.landed;
        let unfilled = |_| Attempt::Failed("its commits could not be brought in".to_string());
        self.ensure_store(at).map_err(unfilled)?;
        self.bring(at, at).map_err(unfilled)?;
        let bytes = self
            .git
            .read(at, settings::FILE)
            .map_err(|_| Attempt::Failed(format!("{} could not be read", settings::FILE)))?;
        let after = settings::after_landing(&bytes.unwrap_or_default())
            .map_err(Attempt::Failed)?
            .ok_or_else(|| {
                Attempt::Failed(format!(
                    "{} names nothing to run after a landing",
                    settings::FILE
                ))
            })?;
        let mut memory = Memory::read(&self.store);
        let chain = self.chain(at)?;
        // Memory of a branch that was since rewritten says nothing of this one.
        if memory.since.as_ref().is_some_and(|since| {
            !chain.contains(since) && !self.git.holds(at, since).unwrap_or(false)
        }) {
            memory = Memory::default();
        }
        let line = self.setup_line(at);
        let mut first = match self.runner(at, &line) {
            Ok(runner) => runner,
            Err(Attempt::Failed(reason)) if memory.passed.contains_key(SETUP) => {
                return self.setup_broke(newest, landings, reds, memory, &chain, &line, &reason);
            }
            Err(other) => return Err(other),
        };
        let asked = self.names(&mut first, &after, memory.since.as_ref());
        let (every, mut doubt) = match asked {
            Ok(asked) => asked,
            Err(reason) => {
                self.hand_back(&first.folder, &line, first.clean);
                return Err(Attempt::Failed(reason));
            }
        };
        let kept = reds.kept().unwrap_or_default();
        let standing = |name: &str| {
            kept.iter().any(|kept| {
                kept.red.check.0 == name
                    && kept.fixed.as_ref().is_none_or(|fixed| {
                        // A fix that landed in this run is what this run is about to see.
                        landings.iter().any(|landing| landing.landed == *fixed)
                    })
            })
        };
        for name in &every {
            let again =
                memory.doubt.contains(name) || (memory.failing.contains(name) && standing(name));
            if again && !doubt.contains(name) {
                doubt.push(name.clone());
            }
        }
        let jobs = jobs(&after, &doubt, &memory);
        let count = after.runners.min(jobs.len()).max(1);
        (self.say)(&format!(
            "The runners started on {}, for {}: {} of {} tests in doubt and {} checks, on {count} runners.",
            at.0,
            counted(landings.len(), "landing"),
            doubt.len(),
            every.len(),
            after.checks.len()
        ));
        let (mut runners, found) = self.share_out(first, count, at, &line, jobs, &memory);
        let mut first = runners.remove(0);
        for runner in runners {
            self.hand_back(&runner.folder, &line, runner.clean);
        }
        // Each failure that had passed before is traced to the landing that broke it.
        let failed: Vec<&String> = found
            .outcomes
            .iter()
            .filter(|(_, outcome)| matches!(outcome, Outcome::Failed(_)))
            .map(|(name, _)| name)
            .collect();
        let mut origins: BTreeMap<String, Origin> = BTreeMap::new();
        let mut traced = BTreeMap::new();
        for name in failed {
            if memory.failing.contains(name) {
                origins.insert(name.clone(), Origin::Before);
            } else if let Some(passed) = memory.passed.get(name) {
                traced.insert(
                    name.clone(),
                    chain.iter().position(|seen| seen == passed).unwrap_or(0),
                );
            } else if let (Some(since), false) = (&memory.since, memory.knows(name)) {
                // A test nobody named before came with one of these landings.
                let from = chain.iter().position(|seen| seen == since).unwrap_or(0);
                origins.insert(name.clone(), Origin::Broke(chain[from..].to_vec()));
            } else {
                origins.insert(name.clone(), Origin::Before);
            }
        }
        if !traced.is_empty() {
            (self.say)(&format!(
                "Looking for the landing that broke {}.",
                listed(traced.keys())
            ));
            let mut test = |at: &CommitId, names: &[String]| {
                if !self.move_to(&mut first, &line, at) {
                    return vec![None; names.len()];
                }
                self.pass_there(&mut first, &after, names)
            };
            let names: Vec<String> = traced.keys().cloned().collect();
            trace(
                &chain,
                &traced,
                names,
                0,
                chain.len() - 1,
                &mut test,
                &mut origins,
            );
        }
        self.hand_back(&first.folder, &line, first.clean);
        self.tell_reds(newest, &found, &origins, &kept, &standing, reds);
        self.remember(&mut memory, &every, &after, at, &found);
        self.write_notes(landings, at, &found, &origins, every.len());
        if memory.save(&self.store).is_err() {
            (self.say)("What passed could not be saved, so the next run looks further back.");
        }
        let of = |wanted: fn(&Outcome) -> bool| {
            found
                .outcomes
                .values()
                .filter(|outcome| wanted(outcome))
                .count()
        };
        (self.say)(&format!(
            "The runners cleared {} on {} in {} seconds: {} passed, {} failed, {} could not run here, {} without an answer.",
            counted(landings.len(), "landing"),
            at.0,
            begun.elapsed().as_secs(),
            of(|outcome| matches!(outcome, Outcome::Passed | Outcome::Flaky)),
            of(|outcome| matches!(outcome, Outcome::Failed(_))),
            of(|outcome| matches!(outcome, Outcome::NotHere)),
            of(|outcome| matches!(outcome, Outcome::Unfinished)),
        ));
        Ok(())
    }

    /// The shared branch's landings up to `at`, oldest first.
    fn chain(&self, at: &CommitId) -> Result<Vec<CommitId>, Attempt> {
        let text = git_text(
            store_git(&self.store),
            &["rev-list", "--first-parent", BACK, &at.0],
        )
        .map_err(|_| Attempt::Failed("its history could not be read".to_string()))?;
        let mut chain: Vec<CommitId> = text.lines().map(|id| CommitId(id.to_string())).collect();
        chain.reverse();
        Ok(chain)
    }

    /// A folder at `at`, made ready by `line`, which is tried twice, since a download can fail once.
    fn runner(&self, at: &CommitId, line: &str) -> Result<Runner, Attempt> {
        let folder = self.folder_at("check", at, line)?;
        let ready = setup::run_setup(&folder, line, self.limit)
            .or_else(|_| setup::run_setup(&folder, line, self.limit));
        match ready {
            Ok(env) => Ok(Runner {
                folder,
                env,
                clean: true,
            }),
            Err(why) => {
                self.hand_back(&folder, line, false);
                Err(why)
            }
        }
    }

    /// Every test the repository names, and those the landings after `since` put in doubt: all of them when there was no run before.
    fn names(
        &self,
        runner: &mut Runner,
        after: &AfterLanding,
        since: Option<&CommitId>,
    ) -> Result<(Vec<String>, Vec<String>), String> {
        let Some((list, _)) = &after.tests else {
            return Ok((vec![], vec![]));
        };
        let mut ask = |since: &str| {
            let file = beside(&runner.folder, "names");
            let ended = self.run(runner, list, &[since.to_string()], &file, false);
            let printed = std::fs::read(&file).unwrap_or_default();
            let _ = std::fs::remove_file(&file);
            if !matches!(ended, Ended::Passed) {
                return Err(format!(
                    "the list command of [after_landing] in {} failed",
                    settings::FILE
                ));
            }
            let mut names: Vec<String> = vec![];
            let mut seen = BTreeSet::new();
            for name in String::from_utf8_lossy(&printed).lines().map(str::trim) {
                if !name.is_empty() && seen.insert(name.to_string()) {
                    names.push(name.to_string());
                }
            }
            Ok(names)
        };
        let every = ask("")?;
        let doubt = match since {
            None => every.clone(),
            Some(since) => {
                // A test the list names only as in doubt still counts as one the repository has.
                let known: BTreeSet<&String> = every.iter().collect();
                let mut doubt = ask(&since.0)?;
                doubt.retain(|name| known.contains(name));
                doubt
            }
        };
        Ok((every, doubt))
    }

    /// Shares `jobs` out over `count` runners at `at`, the first of them ready already, and hands back the runners, the first one first, with what they found.
    fn share_out(
        &self,
        first: Runner,
        count: usize,
        at: &CommitId,
        line: &str,
        jobs: VecDeque<Job>,
        memory: &Memory,
    ) -> (Vec<Runner>, Found) {
        let jobs = Mutex::new(jobs);
        let found = Mutex::new(Found::default());
        let work = |mut runner: Runner| {
            loop {
                let Some(job) = lock(&jobs).pop_front() else {
                    return runner;
                };
                let mut mine = Found::default();
                let mut left = SPLITS;
                self.sort_out(&mut runner, &job, &job.names, memory, &mut left, &mut mine);
                let mut all = lock(&found);
                all.outcomes.append(&mut mine.outcomes);
                all.split += mine.split;
            }
        };
        let runners = std::thread::scope(|scope| {
            let more: Vec<_> = (1..count)
                .map(|_| {
                    scope.spawn(|| match self.runner(at, line) {
                        Ok(runner) => Some(work(runner)),
                        // The others do its share.
                        Err(_) => {
                            (self.say)("One runner's folder could not be made ready, so the others do its share.");
                            None
                        }
                    })
                })
                .collect();
            let mut runners = vec![work(first)];
            runners.extend(more.into_iter().filter_map(|one| one.join().ok().flatten()));
            runners
        });
        let found = found.into_inner().unwrap_or_else(|held| held.into_inner());
        (runners, found)
    }

    /// Runs `names` of `job` together, and splits them in halves when they fail, until each that fails is known by name.
    fn sort_out(
        &self,
        runner: &mut Runner,
        job: &Job,
        names: &[String],
        memory: &Memory,
        left: &mut usize,
        found: &mut Found,
    ) {
        let all = |found: &mut Found, outcome: fn() -> Outcome| {
            for name in names {
                found.outcomes.insert(name.clone(), outcome());
            }
        };
        let ended = self.run_job(runner, job, names);
        match ended {
            Ended::Passed => {
                all(found, || Outcome::Passed);
                return;
            }
            Ended::Unfinished => {
                all(found, || Outcome::Unfinished);
                return;
            }
            Ended::NotHere if names.iter().all(|name| memory.apart.contains(name)) => {
                all(found, || Outcome::NotHere);
                return;
            }
            _ => {}
        }
        if let [name] = names {
            let outcome = match ended {
                Ended::NotHere => Outcome::NotHere,
                // Run once more alone, so one bad moment opens no red.
                _ => match self.run_job(runner, job, names) {
                    Ended::Passed => Outcome::Flaky,
                    Ended::Failed(printed) => Outcome::Failed(printed),
                    Ended::NotHere => Outcome::NotHere,
                    Ended::Unfinished => Outcome::Unfinished,
                },
            };
            found.outcomes.insert(name.clone(), outcome);
            return;
        }
        if *left < 2 {
            all(found, || Outcome::Unfinished);
            return;
        }
        *left -= 2;
        let (one, other) = names.split_at(names.len() / 2);
        self.sort_out(runner, job, one, memory, left, found);
        self.sort_out(runner, job, other, memory, left, found);
        if names
            .iter()
            .all(|name| matches!(found.outcomes.get(name), Some(Outcome::Passed)))
        {
            found.split += 1;
        }
    }

    fn run_job(&self, runner: &mut Runner, job: &Job, names: &[String]) -> Ended {
        let file = beside(&runner.folder, "printed");
        let args = if job.whole { &[] } else { names };
        let ended = self.run(runner, &job.command, args, &file, true);
        let _ = std::fs::remove_file(&file);
        ended
    }

    /// Runs `command` with `sh` in the runner's folder, with `args` as `$1` and on, printing into `file`, its errors too when `errors` says so.
    fn run(
        &self,
        runner: &mut Runner,
        command: &str,
        args: &[String],
        file: &Path,
        errors: bool,
    ) -> Ended {
        // What it prints goes to a file, since a program it leaves running would hold a pipe open for good.
        let Ok(out) = File::create(file) else {
            return Ended::Unfinished;
        };
        let errors = match out.try_clone() {
            Ok(out) if errors => Stdio::from(out),
            _ => Stdio::null(),
        };
        let mut shell = Command::new("sh");
        setup::with_env(&mut shell, runner.env.as_ref());
        let child = shell
            .args(["-c", command, "landfall"])
            .args(args)
            .current_dir(&runner.folder)
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(errors)
            // A group of its own, so a test that hangs is stopped with everything it started.
            .process_group(0)
            .spawn();
        let Ok(mut child) = child else {
            return Ended::Unfinished;
        };
        let started = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if started.elapsed() < self.limit => std::thread::sleep(LOOK),
                _ => {
                    stop_group(&mut child);
                    runner.clean = false;
                    return Ended::Unfinished;
                }
            }
        };
        match status.code() {
            Some(0) => Ended::Passed,
            Some(NOT_HERE) => Ended::NotHere,
            // The shell's own answers for a command it cannot run or cannot find, which say nothing of a test.
            Some(126 | 127) => Ended::Unfinished,
            _ => {
                let printed = std::fs::read(file).unwrap_or_default();
                Ended::Failed(last_bytes(&String::from_utf8_lossy(&printed)).to_string())
            }
        }
    }

    /// Brings the runner's folder to `at` and makes it ready there, and says whether it could.
    fn move_to(&self, runner: &mut Runner, line: &str, at: &CommitId) -> bool {
        // A folder that lost its .git file is not reset, since git run in it could reach a repository around it.
        let moved = runner.folder.join(".git").is_file()
            && git_run(
                folder_git(&runner.folder),
                &["reset", "-q", "--hard", &at.0],
                None,
            )
            .and_then(|_| {
                git_run(
                    folder_git(&runner.folder),
                    &["clean", "-q", "-f", "-d"],
                    None,
                )
            })
            .is_ok();
        match setup::run_setup(&runner.folder, line, self.limit) {
            Ok(env) if moved => {
                runner.env = env;
                true
            }
            _ => false,
        }
    }

    /// Whether each of `names` passes where the runner's folder is now, or nothing for one that gave no answer there.
    fn pass_there(
        &self,
        runner: &mut Runner,
        after: &AfterLanding,
        names: &[String],
    ) -> Vec<Option<bool>> {
        let answer = |ended: Ended| match ended {
            Ended::Passed => Some(true),
            Ended::Failed(_) => Some(false),
            Ended::NotHere | Ended::Unfinished => None,
        };
        let job_of = |name: &String| match (after.checks.get(name), &after.tests) {
            (Some(command), _) => Some((command.clone(), true)),
            (None, Some((_, run))) => Some((run.clone(), false)),
            (None, None) => None,
        };
        names
            .iter()
            .map(|name| {
                let (command, whole) = job_of(name)?;
                let job = Job {
                    command,
                    names: vec![name.clone()],
                    whole,
                };
                answer(self.run_job(runner, &job, &job.names))
            })
            .collect()
    }

    /// Reports each break to `reds`, adds a landing to each open red that still fails, and ends each whose test passed.
    fn tell_reds(
        &self,
        newest: &Waiting,
        found: &Found,
        origins: &BTreeMap<String, Origin>,
        kept: &[KeptRed],
        standing: &dyn Fn(&str) -> bool,
        reds: &dyn Reds,
    ) {
        // This run had its folders, so a red for making one ready ends too.
        let ready = (SETUP.to_string(), Outcome::Passed);
        let outcomes = found.outcomes.iter().chain([(&ready.0, &ready.1)]);
        for (name, outcome) in outcomes {
            match outcome {
                Outcome::Failed(printed) => {
                    let landings = match origins.get(name) {
                        Some(Origin::Broke(landings)) => landings.clone(),
                        // An open red takes each later failure of its test (ADR-0048).
                        _ if standing(name) => vec![newest.onto.clone(), newest.landed.clone()],
                        _ => continue,
                    };
                    self.open_red(name, printed, landings, reds);
                }
                Outcome::Passed => {
                    for red in kept {
                        if red.red.check.0 == *name
                            && red.fixed.is_none()
                            && matches!(reds.passed(red.number, &newest.landed), Ok(true))
                        {
                            (self.say)(&format!(
                                "The test of red {} passes on {}, so the red is fixed.",
                                red.number, newest.landed.0
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn open_red(&self, name: &str, printed: &str, landings: Vec<CommitId>, reds: &dyn Reds) {
        let last = landings.last().map_or("", |at| at.0.as_str()).to_string();
        let red = Red {
            check: CheckName(name.to_string()),
            printed: printed.to_string(),
            landings,
        };
        match reds.report(red) {
            Ok(kept) => (self.say)(&format!(
                "{} failed and was reported as red {} on {last}.",
                cut(name),
                kept.number
            )),
            Err(_) => (self.say)(&format!(
                "{} failed on {last}, and could not be reported as a red.",
                cut(name)
            )),
        }
    }

    /// Takes what was found into the memory, now that `at` was run.
    fn remember(
        &self,
        memory: &mut Memory,
        every: &[String],
        after: &AfterLanding,
        at: &CommitId,
        found: &Found,
    ) {
        for (name, outcome) in &found.outcomes {
            memory.doubt.remove(name);
            match outcome {
                Outcome::Passed | Outcome::Flaky => {
                    memory.failing.remove(name);
                    memory.apart.remove(name);
                    memory.passed.insert(name.clone(), at.clone());
                }
                Outcome::Failed(_) => {
                    memory.apart.remove(name);
                    memory.passed.remove(name);
                    memory.failing.insert(name.clone());
                }
                Outcome::NotHere => {
                    memory.failing.remove(name);
                    memory.passed.remove(name);
                    memory.apart.insert(name.clone());
                }
                Outcome::Unfinished => {
                    memory.doubt.insert(name.clone());
                }
            }
        }
        // A test the repository no longer has is forgotten.
        let named: BTreeSet<&String> = every.iter().chain(after.checks.keys()).collect();
        memory.passed.retain(|name, _| named.contains(name));
        for names in [&mut memory.failing, &mut memory.apart, &mut memory.doubt] {
            names.retain(|name| named.contains(name));
        }
        memory.passed.insert(SETUP.to_string(), at.clone());
        memory.since = Some(at.clone());
    }

    /// Writes each landing its note. Masthead reads the first line and how each line ends, so both keep their words (ADR-0055).
    fn write_notes(
        &self,
        landings: &[Waiting],
        at: &CommitId,
        found: &Found,
        origins: &BTreeMap<String, Origin>,
        every: usize,
    ) {
        let of = |wanted: fn(&Outcome) -> bool| -> Vec<&String> {
            found
                .outcomes
                .iter()
                .filter(|(_, outcome)| wanted(outcome))
                .map(|(name, _)| name)
                .collect()
        };
        let apart = of(|outcome| matches!(outcome, Outcome::NotHere));
        let unfinished = of(|outcome| matches!(outcome, Outcome::Unfinished));
        let passed = of(|outcome| matches!(outcome, Outcome::Passed)).len();
        for landing in landings {
            let mut note = format!(
                "Checked by Landfall's check agent after {} landed.\nWork: {}\nRan {} on {}, where the repository names {every} tests",
                landing.agent.0,
                landing.work.0,
                counted(
                    found.outcomes.len() - apart.len() - unfinished.len(),
                    "test or check"
                ),
                at.0
            );
            if !apart.is_empty() {
                note.push_str(&format!(
                    "; {} could not run here: {}",
                    apart.len(),
                    listed(apart.iter().copied())
                ));
            }
            note.push_str(&format!(
                "\n{} (passed)\n",
                counted(passed, "test or check")
            ));
            for name in of(|outcome| matches!(outcome, Outcome::Flaky)) {
                note.push_str(&format!(
                    "{} (failed, then passed when run again)\n",
                    cut(name)
                ));
            }
            if found.split > 0 {
                note.push_str(&format!(
                    "{} of tests (failed, then passed when run again)\n",
                    counted(found.split, "group")
                ));
            }
            for name in of(|outcome| matches!(outcome, Outcome::Failed(_))) {
                let broke = match origins.get(name) {
                    Some(Origin::Broke(blamed)) => blamed[1..].contains(&landing.landed),
                    _ => false,
                };
                // One landing broke it, so the landings before that one are told nothing of it.
                let earlier = match origins.get(name) {
                    Some(Origin::Broke(blamed)) => {
                        !broke && !self.git.holds(&landing.landed, &blamed[0]).unwrap_or(true)
                            || blamed[0] == landing.landed
                    }
                    _ => false,
                };
                if !earlier {
                    let ending = if broke {
                        "failed"
                    } else {
                        "failing before this landing"
                    };
                    note.push_str(&format!("{} ({ending})\n", cut(name)));
                }
            }
            if !unfinished.is_empty() {
                note.push_str(&format!(
                    "No answer from {}: {}\n",
                    counted(unfinished.len(), "test or check"),
                    listed(unfinished.iter().copied())
                ));
            }
            self.write_note(&landing.agent, &landing.landed, &note);
        }
    }

    /// Finds the landing after which a folder can no longer be made ready, and reports that as one red, since nothing else can run.
    #[allow(clippy::too_many_arguments)]
    fn setup_broke(
        &self,
        newest: &Waiting,
        landings: &[Waiting],
        reds: &dyn Reds,
        mut memory: Memory,
        chain: &[CommitId],
        line: &str,
        reason: &str,
    ) -> Result<(), Attempt> {
        let name = SETUP.to_string();
        let mut origins = BTreeMap::new();
        if !memory.failing.contains(SETUP) {
            let last = memory
                .passed
                .get(SETUP)
                .and_then(|passed| chain.iter().position(|seen| seen == passed))
                .unwrap_or(0);
            let mut test = |at: &CommitId, _: &[String]| {
                let ready = self.runner(at, line);
                if let Ok(runner) = &ready {
                    self.hand_back(&runner.folder, line, true);
                }
                vec![Some(ready.is_ok())]
            };
            trace(
                chain,
                &BTreeMap::from([(name.clone(), last)]),
                vec![name.clone()],
                0,
                chain.len() - 1,
                &mut test,
                &mut origins,
            );
            // It fails where it worked before too, so the machine changed and not the repository.
            if matches!(origins.get(SETUP), Some(Origin::Before)) {
                return Err(Attempt::Failed(reason.to_string()));
            }
        }
        let landed = match origins.get(SETUP) {
            Some(Origin::Broke(blamed)) => blamed.clone(),
            _ => vec![newest.onto.clone(), newest.landed.clone()],
        };
        self.open_red(SETUP, reason, landed.clone(), reds);
        memory.failing.insert(name);
        for landing in landings {
            let ending = if landed[1..].contains(&landing.landed) {
                "failed"
            } else {
                "failing before this landing"
            };
            self.write_note(
                &landing.agent,
                &landing.landed,
                &format!(
                    "Checked by Landfall's check agent after {} landed.\nWork: {}\nRan no test, since no folder could be made ready\n{SETUP} ({ending})\n",
                    landing.agent.0, landing.work.0
                ),
            );
        }
        let _ = memory.save(&self.store);
        Ok(())
    }

    fn write_note(&self, agent: &AgentName, landed: &CommitId, note: &str) {
        if self.git.note(landed, note).is_err() {
            (self.say)(&format!(
                "{}: the note on {} could not be written.",
                agent.0, landed.0
            ));
        }
    }
}

/// The jobs of a run: each check whole, each test known to fail alone, those that could not run here before together, and the rest in groups.
fn jobs(after: &AfterLanding, doubt: &[String], memory: &Memory) -> VecDeque<Job> {
    let mut jobs: VecDeque<Job> = after
        .checks
        .iter()
        .map(|(name, command)| Job {
            command: command.clone(),
            names: vec![name.clone()],
            whole: true,
        })
        .collect();
    let Some((_, run)) = &after.tests else {
        return jobs;
    };
    let mut add = |names: &[String]| {
        jobs.push_back(Job {
            command: run.clone(),
            names: names.to_vec(),
            whole: false,
        });
    };
    let (failing, others): (Vec<String>, Vec<String>) = doubt
        .iter()
        .cloned()
        .partition(|name| memory.failing.contains(name));
    let (apart, others): (Vec<String>, Vec<String>) = others
        .into_iter()
        .partition(|name| memory.apart.contains(name));
    failing.chunks(1).for_each(&mut add);
    apart.chunks(after.together).for_each(&mut add);
    others.chunks(after.together).for_each(&mut add);
    jobs
}

/// Whether each name passes at a commit, or nothing for one that gave no answer there.
type Test<'a> = dyn FnMut(&CommitId, &[String]) -> Vec<Option<bool>> + 'a;

/// Finds, for each of `names`, all failing at `chain[hi]` and passing at or after `chain[lo]`, the landing that broke it. `last` says where each last passed, which is run again before a landing is blamed, and `test` says whether each name passes at a commit.
fn trace(
    chain: &[CommitId],
    last: &BTreeMap<String, usize>,
    names: Vec<String>,
    lo: usize,
    hi: usize,
    test: &mut Test,
    origins: &mut BTreeMap<String, Origin>,
) {
    // It passed on this very landing before, so no landing broke it.
    let (names, same): (Vec<String>, Vec<String>) =
        names.into_iter().partition(|name| last[name] < hi);
    for name in same {
        origins.insert(name, Origin::Before);
    }
    if names.is_empty() {
        return;
    }
    let lo = lo.max(names.iter().map(|name| last[name]).min().unwrap_or(lo));
    if hi - lo == 1 {
        let (unsure, sure): (Vec<String>, Vec<String>) =
            names.into_iter().partition(|name| last[name] >= lo);
        let said = if unsure.is_empty() {
            vec![]
        } else {
            test(&chain[lo], &unsure)
        };
        for (name, passes) in unsure.into_iter().zip(said) {
            let origin = match passes {
                // It fails now where it passed before, so something other than a landing changed.
                Some(false) => Origin::Before,
                _ => Origin::Broke(chain[lo..=hi].to_vec()),
            };
            origins.insert(name, origin);
        }
        for name in sure {
            origins.insert(name, Origin::Broke(chain[lo..=hi].to_vec()));
        }
        return;
    }
    let mid = lo + (hi - lo) / 2;
    let (mut after, ask): (Vec<String>, Vec<String>) =
        names.into_iter().partition(|name| last[name] >= mid);
    let said = if ask.is_empty() {
        vec![]
    } else {
        test(&chain[mid], &ask)
    };
    let mut before = vec![];
    for (name, passes) in ask.into_iter().zip(said) {
        match passes {
            Some(true) => after.push(name),
            Some(false) => before.push(name),
            None => {
                origins.insert(name, Origin::Broke(chain[lo..=hi].to_vec()));
            }
        }
    }
    trace(chain, last, before, lo, mid, test, origins);
    trace(chain, last, after, mid, hi, test, origins);
}

/// A file of Landfall's own beside `folder`, so nothing it writes is in the folder.
fn beside(folder: &Path, what: &str) -> PathBuf {
    PathBuf::from(format!("{}.{what}", folder.display()))
}

/// The first line of a name, at most 80 characters of it.
pub(crate) fn cut(name: &str) -> String {
    name.lines().next().unwrap_or("").chars().take(80).collect()
}

/// The names in one line, the first `LISTED` of them.
fn listed<'a>(names: impl ExactSizeIterator<Item = &'a String>) -> String {
    let more = names.len().saturating_sub(LISTED);
    let mut line = names
        .take(LISTED)
        .map(|name| cut(name))
        .collect::<Vec<_>>()
        .join(", ");
    if more > 0 {
        line.push_str(&format!(" and {more} more"));
    }
    line
}

/// How many there are of `what`, in words.
fn counted(number: usize, what: &str) -> String {
    match (number, what) {
        (1, _) => format!("1 {what}"),
        (_, "test or check") => format!("{number} tests or checks"),
        _ => format!("{number} {what}s"),
    }
}

/// Asks `child` and every program in its group to stop, so a test can clean up, and ends any still running after `GRACE`.
fn stop_group(child: &mut Child) {
    let signal = |name: &str| {
        Command::new("kill")
            .args([name, "--", &format!("-{}", child.id())])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    };
    signal("-TERM");
    let since = Instant::now();
    // The group is there while any program in it is, so this waits for the test and not only for its shell.
    while since.elapsed() < GRACE {
        let _ = child.try_wait();
        let there = Command::new("kill")
            .args(["-0", "--", &format!("-{}", child.id())])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        if !there {
            return;
        }
        std::thread::sleep(POLL);
    }
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{}", child.id())])
        .status();
    let _ = child.wait();
}
