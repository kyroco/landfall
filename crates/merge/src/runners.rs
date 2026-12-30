//! What happens to a landing after it is answered. Every landing still waiting
//! is cleared by one run on the newest of them: the repository names the tests
//! in doubt, several runners share them out, each in a built folder of its own,
//! and a test that fails is run on the landings since it last passed, to find
//! the one that broke it (docs/adr/ADR-0055). Landfall starts no database.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use landfall_core::{
    AgentName, CheckName, CommitId, Event, JobKind, KeptRed, Red, Reds, Shown, Untested,
    landed_agents,
};
use serde_json::{Value, json};

use super::settings::{self, AfterLanding};
use super::{
    AgentMerge, Attempt, GRACE, KEPT, POLL, folder_git, git_run, git_text, last_bytes, lock, setup,
    store_git,
};

/// Where each test last passed is kept beside the store, which an agent's sandboxed commands can partly write (LAND-154).
fn passed_file(store: &Path) -> PathBuf {
    store.with_extension("passed.json")
}

/// Moves where tests last passed from inside the store, where earlier versions of Landfall kept it, to beside it, unless it is there already.
fn bring_old_memory(store: &Path) {
    let old = store.join("landfall-passed.json");
    if old.exists() && !passed_file(store).exists() {
        let _ = std::fs::rename(&old, passed_file(store));
    }
    let _ = std::fs::remove_file(old);
}
/// The exit code a command ends with when what it was given cannot run on this machine, such as a test that needs a database.
const NOT_HERE: i32 = 77;
/// What starts the line in which such a command says why.
const WHY: &str = "landfall: cannot run here:";
/// How many characters of that reason are kept.
const REASON: usize = 80;
/// Why a test is without a result when its group could not be split far enough.
const UNSPLIT: &str = "too many tests failed together to tell apart, runs again next time";
/// Why a test is without a result when it failed past the `TRACED` that one run traces.
const UNTRACED: &str = "failed, and the landing that broke it is looked for next time";
/// How often a running command is looked at to see whether it has ended: often, since most end within seconds and a run has many.
const LOOK: Duration = Duration::from_millis(50);
/// How many smaller groups one group that failed is split into before the rest is left for the next run, so a run where everything fails still ends.
const SPLITS: usize = 48;
/// How far back a landing that broke a test is looked for.
const BACK: &str = "--max-count=500";
/// How many names one line of a note lists.
const LISTED: usize = 20;
/// The name a red has when the repository's folder can no longer be made ready.
pub(crate) const SETUP: &str = "making a folder ready";
/// The name a red has when the repository can no longer name its tests.
pub(crate) const LIST: &str = "naming the tests in doubt";
/// How many failures one run traces, so a landing that breaks nearly everything is told at once; the rest are left for the next run.
const TRACED: usize = 10;

/// A landing waiting to be cleared.
pub(crate) struct Waiting {
    pub agent: AgentName,
    pub onto: CommitId,
    pub work: CommitId,
    pub landed: CommitId,
    /// How many times a run had started on it before the server stopped.
    pub started: u32,
    /// Its place on the board while it waits.
    pub shown: Option<Shown>,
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
    /// The end of what each of those printed.
    printed: BTreeMap<String, String>,
    /// Each test reported as a red that has not passed since.
    red: BTreeSet<String>,
    /// Each test that could not run on this machine.
    apart: BTreeSet<String>,
    /// Each test a run left without an answer.
    doubt: BTreeSet<String>,
    /// Why each of those two kinds has no result, where that is known.
    why: BTreeMap<String, String>,
}

/// What came of one test.
enum Outcome {
    Passed,
    /// It failed, then passed when run again, with the end of what it printed the first time.
    Flaky(String),
    /// It failed twice, with the end of what it printed.
    Failed(String),
    /// It cannot run on this machine, with the reason its command gave.
    NotHere(Option<String>),
    /// Its group was never told apart, or its failure not yet traced, as this says.
    Unfinished(&'static str),
}

/// Where a failure came from.
enum Origin {
    /// One of these landings broke it, after the commit named first.
    Broke(Vec<CommitId>),
    /// It failed at the last run too, and has no red yet, so it gets one that blames nobody.
    Still,
    Before,
}

/// How one command ended.
enum Ended {
    Passed,
    Failed(String),
    /// What it was given cannot run on this machine, with the reason it gave.
    NotHere(Option<String>),
    /// It ran past the limit and was stopped, with the end of what it printed by then.
    RanOut(String),
}

/// One thing for a runner to do: a check run whole, or a group of tests given to the run command.
struct Job {
    command: String,
    names: Vec<String>,
    whole: bool,
    /// How many of them the run counts before they end: none that could not run here before.
    expected: usize,
}

/// What the repository named: every test, and those in doubt, or what the list command printed when it failed.
type Named = Result<(Vec<String>, Vec<String>), String>;

/// A folder made ready, and the environment that left.
struct Runner {
    folder: PathBuf,
    env: Option<setup::Env>,
    /// Whether everything it ran ended by itself, so nothing is left in the folder.
    clean: bool,
    /// Its place on the board.
    shown: Shown,
}

/// What the runners found.
#[derive(Default)]
struct Found {
    outcomes: BTreeMap<String, Outcome>,
    /// Each group that failed together and passed once split, with the end of what it printed the first time.
    together: Vec<(Vec<String>, String)>,
}

impl Memory {
    fn read(store: &Path) -> Self {
        // Read first by the server's start, before any agent, so watch counts the failing tests an earlier version kept too.
        bring_old_memory(store);
        let saved: Value = std::fs::read(passed_file(store))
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
        let texts = |key: &str| {
            let kept = saved.get(key).and_then(Value::as_object);
            kept.into_iter()
                .flatten()
                .filter_map(|(name, text)| Some((name.clone(), text.as_str()?.to_string())))
                .collect()
        };
        let mut memory = Memory {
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
            printed: texts("printed"),
            red: names("red"),
            apart: names("apart"),
            doubt: names("doubt"),
            why: texts("why"),
        };
        // One that failed under a Landfall that did not keep what it printed is run once more, so it can be read.
        let unread: Vec<String> = memory
            .failing
            .iter()
            .filter(|name| !memory.printed.contains_key(*name))
            .cloned()
            .collect();
        memory.doubt.extend(unread);
        memory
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
            "printed": self.printed,
            "red": self.red,
            "apart": self.apart,
            "doubt": self.doubt,
            "why": self.why,
        });
        // Written beside and then moved, so a server stopped meanwhile leaves the old one whole.
        let beside = passed_file(store).with_extension("json.new");
        std::fs::write(&beside, saved.to_string())?;
        std::fs::rename(beside, passed_file(store))?;
        self.write_failing(store)
    }

    /// Writes what each failing test or check printed where the owner of the server can read it, or takes the file away when none fails.
    fn write_failing(&self, store: &Path) -> std::io::Result<()> {
        let at = failing_file(store);
        if self.printed.is_empty() {
            return match std::fs::remove_file(at) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        let mut text =
            "What each test or check that fails now printed when it last ran.\n".to_string();
        for (name, printed) in &self.printed {
            text.push_str(&format!("\n## {name}\n\n{}\n", printed.trim_end()));
        }
        std::fs::write(at, text)
    }

    /// Forgets what was printed by each test that fails no longer.
    fn keep_failing_only(&mut self) {
        self.printed.retain(|name, _| self.failing.contains(name));
    }

    /// The tests there is no result for. One in doubt only because an earlier version did not keep what it printed when it failed is not among them.
    fn untested(&self) -> Untested {
        let told = |name: &String, unknown: &str| {
            let why = self.why.get(name).map_or(unknown, String::as_str);
            (name.clone(), why.to_string())
        };
        Untested {
            no_result: self
                .doubt
                .iter()
                .filter(|name| !self.failing.contains(*name))
                .map(|name| told(name, "runs again next time"))
                .collect(),
            not_here: self
                .apart
                .iter()
                .filter(|name| !self.doubt.contains(*name))
                .map(|name| told(name, "the test command gave no reason"))
                .collect(),
        }
    }

    /// Where a failure of this test is traced from: where it last passed, unless it could not run here since.
    fn trace_from(&self, name: &str) -> Option<&CommitId> {
        self.passed.get(name).filter(|_| !self.apart.contains(name))
    }

    fn knows(&self, name: &str) -> bool {
        self.passed.contains_key(name)
            || self.failing.contains(name)
            || self.apart.contains(name)
            || self.doubt.contains(name)
    }
}

/// The file that holds what each failing test or check printed. The log only names it, since what a test prints can hold the content of a user's files.
fn failing_file(store: &Path) -> PathBuf {
    store.with_extension("failing.txt")
}

/// The file that holds what each test, check or group that failed and then passed when run again printed the first time, at the last run where one did.
fn unreliable_file(store: &Path) -> PathBuf {
    store.with_extension("unreliable.txt")
}

/// Each test or check that failed when the runners last ran it, by what is remembered in `store`.
pub(crate) fn failing(store: &Path) -> BTreeSet<String> {
    Memory::read(store).failing
}

/// Each test or check there is no result for, by what is remembered in `store`.
pub(crate) fn untested(store: &Path) -> Untested {
    Memory::read(store).untested()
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
        let began = jiff::ZonedDateTime::now()
            .strftime("%B %-d, %Y, %-I:%M:%S %p")
            .to_string();
        let at = &newest.landed;
        let unfilled = |_| Attempt::Failed("its commits could not be brought in".to_string());
        self.ensure_store(at).map_err(unfilled)?;
        self.bring(at, at).map_err(unfilled)?;
        let after = self
            .wanted_or_why(at)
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
        let mut line = self.setup_line(at);
        // The landings before one that changed how a folder is made ready still need the line known before it.
        let before = line.clone();
        // Shown for as long as this run goes on.
        let run = Shown::new(
            &self.board,
            JobKind::Testing,
            &counted(landings.len(), "landing"),
            &[],
        );
        let mut ready = self.runner(at, &line, 1, &|| true);
        if matches!(ready, Err(Attempt::Failed(_))) && memory.passed.contains_key(SETUP) {
            // A landing may have changed how a folder is made ready, so that is learned again before anything is blamed.
            line = self.learn_again(at);
            ready = self.runner(at, &line, 1, &|| true);
        }
        let mut first = match ready {
            Ok(runner) => runner,
            Err(Attempt::Failed(reason)) if memory.passed.contains_key(SETUP) => {
                let lines = [line, before];
                return self.setup_broke(newest, landings, reds, memory, &chain, &lines, &reason);
            }
            Err(other) => return Err(other),
        };
        // A repository that names tests for the first time has each of them run, and none of them blamed on a landing.
        let since = memory
            .since
            .clone()
            .filter(|_| after.tests.is_none() || memory.passed.contains_key(LIST));
        let named = self.names(&mut first, &after, since.as_ref());
        let kept = reds.kept().unwrap_or_default();
        // Only the newest red of a test says how it stands now.
        let last = |name: &str| kept.iter().rfind(|kept| kept.red.check.0 == name);
        // A red is standing while it is open, and until its test has passed. One closed as false is not.
        let standing = |name: &str| {
            last(name).is_some_and(|kept| {
                kept.closed.is_none() && (memory.red.contains(name) || kept.fixed.is_none())
            })
        };
        // A failure that somebody said is false is told again only once the test has passed after it.
        let closed = |name: &str| {
            last(name).is_some_and(|kept| {
                let since = memory.passed.get(name).zip(kept.red.landings.last());
                kept.closed.is_some()
                    && !since
                        .is_some_and(|(passed, seen)| self.git.holds(passed, seen).unwrap_or(false))
            })
        };
        let (every, mut doubt) = match &named {
            Ok(named) => named.clone(),
            Err(_) => (vec![], vec![]),
        };
        for name in &every {
            let again =
                memory.doubt.contains(name) || memory.failing.contains(name) || standing(name);
            if again && !doubt.contains(name) {
                doubt.push(name.clone());
            }
        }
        let jobs = jobs(&after, &doubt, &memory, &standing);
        let count = after.runners.min(jobs.len()).max(1);
        (self.say)(&format!(
            "The runners started on {}, for {}: {} of {} tests in doubt and {} checks, on {count} runners.",
            at.0,
            counted(landings.len(), "landing"),
            doubt.len(),
            every.len(),
            after.checks.len()
        ));
        let (mut runners, mut found) = self.share_out(first, count, at, &line, jobs, &run);
        if let Err(printed) = &named {
            found
                .outcomes
                .insert(LIST.to_string(), Outcome::Failed(printed.clone()));
        }
        let mut first = runners.remove(0);
        for runner in runners {
            self.hand_back(&runner.folder, &line, runner.clean);
        }
        // Each failure is traced to the landing that broke it, the checks first.
        let mut failed: Vec<String> = found
            .outcomes
            .iter()
            .filter(|(_, outcome)| matches!(outcome, Outcome::Failed(_)))
            .map(|(name, _)| name.clone())
            .collect();
        failed.sort_by_key(|name| every.contains(name));
        let mut origins: BTreeMap<String, Origin> = BTreeMap::new();
        let mut traced = BTreeMap::new();
        for name in failed {
            let origin = match (&since, memory.trace_from(&name)) {
                _ if standing(&name) => Origin::Before,
                // It failed at its last run too, so no landing since is asked about.
                _ if memory.failing.contains(&name) && closed(&name) => Origin::Before,
                _ if memory.failing.contains(&name) => Origin::Still,
                // The first run blames nobody, and neither is a check named for the first time a landing's break.
                (None, None) => Origin::Before,
                (Some(since), None) if every.contains(&name) && !memory.knows(&name) => {
                    // A test nobody named before came with one of these landings.
                    Origin::Broke(chain[self.place(&chain, since)..].to_vec())
                }
                (Some(_), None) if !memory.knows(&name) => Origin::Before,
                (since, passed) => {
                    if traced.len() == TRACED {
                        found.outcomes.insert(name, Outcome::Unfinished(UNTRACED));
                        continue;
                    }
                    // One that never passed here is looked for since the last run, where it is run again before a landing is blamed.
                    let from = passed.or(since.as_ref());
                    let from = from.map_or(0, |from| self.place(&chain, from));
                    traced.insert(name, from);
                    continue;
                }
            };
            origins.insert(name, origin);
        }
        if !traced.is_empty() {
            first.shown.now("looking for the landing that broke a test");
            (self.say)(&format!(
                "Looking for the landing that broke {}.",
                listed(traced.keys())
            ));
            let mut test = |at: &CommitId, names: &[String]| {
                if ![&line, &before]
                    .into_iter()
                    .any(|line| self.move_to(&mut first, line, at))
                {
                    return vec![None; names.len()];
                }
                self.pass_there(&mut first, &after, since.as_ref(), names)
            };
            // One that never passed here is run first where the last run was, which most often settles it with no search.
            let never: Vec<String> = traced
                .keys()
                .filter(|name| memory.trace_from(name).is_none())
                .cloned()
                .collect();
            if let (Some(since), false) = (&since, never.is_empty()) {
                let said = test(since, &never);
                for (name, passes) in never.into_iter().zip(said) {
                    if passes == Some(false) {
                        traced.remove(&name);
                        origins.insert(name, Origin::Before);
                    }
                }
            }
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
        // Read again, since somebody can have closed a red as false while the tests ran.
        let kept_now = reds.kept().unwrap_or_else(|_| kept.clone());
        let reported = self.tell_reds(
            newest,
            &found,
            &origins,
            &kept_now,
            &standing,
            named.is_ok(),
            reds,
        );
        // No run on this machine will say whether a fix works when its test cannot run here, or is one the repository does not name.
        reds.fixed_untested(at, &|check| match found.outcomes.get(&check.0) {
            Some(outcome) => matches!(outcome, Outcome::NotHere(_)),
            None => {
                named.is_ok() && ![SETUP, LIST].contains(&&check.0[..]) && !every.contains(&check.0)
            }
        });
        self.remember(&mut memory, &every, &after, at, &found);
        memory.keep_failing_only();
        // One that passes again may be taken on again when it next breaks.
        lock(&self.tried).retain(|name, _| memory.failing.contains(name));
        memory.red.extend(reported);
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
        self.board.failing(memory.failing.iter().cloned().collect());
        self.board.untested(memory.untested());
        self.board.happened(Event::Tested {
            landings: landings.len(),
            passed: of(|outcome| matches!(outcome, Outcome::Passed | Outcome::Flaky(_))),
            failed: of(|outcome| matches!(outcome, Outcome::Failed(_))),
            no_result: of(|outcome| matches!(outcome, Outcome::Unfinished(_))),
            took: begun.elapsed(),
        });
        (self.say)(&format!(
            "The runners cleared {} on {} in {} seconds: {} passed, {} failed, {} could not run here, {} without an answer.",
            counted(landings.len(), "landing"),
            at.0,
            begun.elapsed().as_secs(),
            of(|outcome| matches!(outcome, Outcome::Passed | Outcome::Flaky(_))),
            of(|outcome| matches!(outcome, Outcome::Failed(_))),
            of(|outcome| matches!(outcome, Outcome::NotHere(_))),
            of(|outcome| matches!(outcome, Outcome::Unfinished(_))),
        ));
        if of(|outcome| matches!(outcome, Outcome::Failed(_))) > 0 {
            (self.say)(&format!(
                "What each failing test or check printed is in {}.",
                failing_file(&self.store).display()
            ));
        }
        self.tell_unreliable(at, &began, &found);
        Ok(())
    }

    /// Keeps what each test, check or group that failed and then passed when run again printed the first time, in a file on this machine that the next run finding one replaces, and names each in the log. The log holds no printed text, since it can hold the content of a user's files.
    fn tell_unreliable(&self, at: &CommitId, began: &str, found: &Found) {
        let alone: Vec<(&String, &String)> = found
            .outcomes
            .iter()
            .filter_map(|(name, outcome)| match outcome {
                Outcome::Flaky(printed) => Some((name, printed)),
                _ => None,
            })
            .collect();
        if alone.is_empty() && found.together.is_empty() {
            return;
        }
        let file = unreliable_file(&self.store);
        let mut text = format!(
            "What each test, check or group of tests that failed and then passed when run again printed the first time, in the run on {} that began {began}.\n",
            at.0
        );
        for (name, printed) in &alone {
            text.push_str(&format!("\n## {name}\n\n{}\n", printed.trim_end()));
        }
        for (names, printed) in &found.together {
            text.push_str(&format!(
                "\n## A group of {} tests\n\n{}\n\nWhat the group printed:\n\n{}\n",
                names.len(),
                names.join("\n"),
                printed.trim_end()
            ));
        }
        if std::fs::write(&file, text).is_err() {
            (self.say)("What the unreliable tests printed could not be kept.");
            return;
        }
        for (name, _) in &alone {
            (self.say)(&format!(
                "{} failed, then passed when run again, so it is unreliable. What it printed the first time is in {}.",
                cut(name),
                file.display()
            ));
        }
        for (names, _) in &found.together {
            (self.say)(&format!(
                "A group of {} tests failed, then passed when split, so one of them is unreliable. Its tests and what it printed the first time are in {}.",
                names.len(),
                file.display()
            ));
        }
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

    /// Where in `chain` the commit `seen` is, or, for one a person's own merge brought in from the side, the last landing it did not come after.
    fn place(&self, chain: &[CommitId], seen: &CommitId) -> usize {
        let Some(at) = chain.last() else { return 0 };
        let since = git_text(
            store_git(&self.store),
            &[
                "rev-list",
                "--count",
                "--first-parent",
                &at.0,
                &format!("^{}", seen.0),
            ],
        );
        let since: usize = since
            .ok()
            .and_then(|count| count.parse().ok())
            .unwrap_or(chain.len());
        (chain.len() - 1).saturating_sub(since)
    }

    /// Runner `number`, with a folder at `at`, made ready by `line`, which is tried twice, since a download can fail once. Fails when it is no longer `needed` while it waits for its folder.
    fn runner(
        &self,
        at: &CommitId,
        line: &str,
        number: usize,
        needed: &dyn Fn() -> bool,
    ) -> Result<Runner, Attempt> {
        let shown = Shown::new(
            &self.board,
            JobKind::Runner,
            &format!("runner {number}"),
            &[],
        );
        shown.now("making its folder ready");
        let folder = self.folder_at("check", at, line, needed)?;
        let ready = setup::run_setup(&folder, line, &self.store, self.limit, self.say)
            .or_else(|_| setup::run_setup(&folder, line, &self.store, self.limit, self.say));
        match ready {
            Ok(env) => Ok(Runner {
                folder,
                env,
                clean: true,
                shown,
            }),
            Err(why) => {
                self.hand_back(&folder, line, false);
                Err(why)
            }
        }
    }

    /// Every test the repository names, and those the landings after `since` put in doubt: all of them when there was no run before.
    fn names(&self, runner: &mut Runner, after: &AfterLanding, since: Option<&CommitId>) -> Named {
        let Some((list, _)) = &after.tests else {
            return Ok((vec![], vec![]));
        };
        runner.shown.now("listing the tests");
        let mut ask = |since: &str| {
            let file = beside(&runner.folder, "names");
            let args = [since.to_string()];
            let mut ended = self.run(runner, list, &args, &file, false);
            if !matches!(ended, Ended::Passed) {
                // Tried twice, since a held lock or a cold build can stop it once.
                ended = self.run(runner, list, &args, &file, false);
            }
            let printed = std::fs::read(&file).unwrap_or_default();
            if matches!(ended, Ended::Failed(_)) {
                // Its errors say what is wrong, and are kept out of the names until then.
                ended = match self.run(runner, list, &args, &file, true) {
                    Ended::Failed(printed) => Ended::Failed(printed),
                    _ => ended,
                };
            }
            let _ = std::fs::remove_file(&file);
            match ended {
                Ended::Passed => {}
                Ended::Failed(printed) => return Err(printed),
                Ended::NotHere(_) | Ended::RanOut(_) => {
                    return Err("the list command gave no answer".to_string());
                }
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
        let Some(since) = since else {
            return Ok((every.clone(), every));
        };
        let known: BTreeSet<&String> = every.iter().collect();
        let mut doubt = ask(&since.0)?;
        doubt.retain(|name| known.contains(name));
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
        run: &Shown,
    ) -> (Vec<Runner>, Found) {
        let expected: usize = jobs.iter().map(|job| job.expected).sum();
        // A test that cannot run here is in neither number, so one found only now makes the second one smaller.
        let tell = |done: usize, left: usize| {
            run.now(&match done + left {
                0 => String::new(),
                total => format!("{done} of {total} done"),
            });
        };
        tell(0, expected);
        let progress = Mutex::new((0, expected));
        let jobs = Mutex::new(jobs);
        let found = Mutex::new(Found::default());
        let work = |mut runner: Runner| {
            loop {
                let Some(job) = lock(&jobs).pop_front() else {
                    runner.shown.now("done");
                    return runner;
                };
                let mut mine = Found::default();
                let mut left = SPLITS;
                self.sort_out(&mut runner, &job, &job.names, &mut left, &mut mine);
                {
                    let ended = mine.outcomes.values();
                    let ran = ended.filter(|outcome| !matches!(outcome, Outcome::NotHere(_)));
                    // Told under the lock, so what is done never goes back.
                    let mut progress = lock(&progress);
                    progress.0 += ran.count();
                    progress.1 -= job.expected;
                    tell(progress.0, progress.1);
                }
                let mut all = lock(&found);
                all.outcomes.append(&mut mine.outcomes);
                all.together.append(&mut mine.together);
            }
        };
        let runners = std::thread::scope(|scope| {
            let more: Vec<_> = (1..count)
                .map(|number| {
                    let work = &work;
                    // A run does not wait for a folder that is being built once the others have taken every job.
                    let needed = || !lock(&jobs).is_empty();
                    scope.spawn(move || match self.runner(at, line, number + 1, &needed) {
                        Ok(runner) => Some(work(runner)),
                        Err(_) if !needed() => None,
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
        left: &mut usize,
        found: &mut Found,
    ) {
        let ended = self.run_job(runner, job, names);
        if matches!(ended, Ended::Passed) {
            for name in names {
                found.outcomes.insert(name.clone(), Outcome::Passed);
            }
            return;
        }
        if let [name] = names {
            let ended = match ended {
                // Run once more alone, so one bad moment opens no red.
                Ended::Failed(first) => match self.run_job(runner, job, names) {
                    Ended::Passed => {
                        found.outcomes.insert(name.clone(), Outcome::Flaky(first));
                        return;
                    }
                    again => again,
                },
                ended => ended,
            };
            let outcome = match ended {
                Ended::Passed => Outcome::Passed,
                Ended::Failed(printed) => Outcome::Failed(printed),
                Ended::NotHere(why) => Outcome::NotHere(why),
                // A test that never ends is as broken as one that fails, and waiting for it twice helps nobody.
                Ended::RanOut(printed) => Outcome::Failed(
                    format!(
                        "{}\nIt ran past {} seconds and was stopped.",
                        printed.trim_end(),
                        self.limit.as_secs()
                    )
                    .trim_start()
                    .to_string(),
                ),
            };
            found.outcomes.insert(name.clone(), outcome);
            return;
        }
        if matches!(ended, Ended::RanOut(_)) {
            // One of them never ends. Each is run alone, so the limit is waited for once more and not once for each half.
            for name in names {
                self.sort_out(runner, job, std::slice::from_ref(name), left, found);
            }
            return;
        }
        // A group where nothing failed is always told apart. Each test that cannot run here is alone from the next run on, so that is done once.
        let failed = matches!(ended, Ended::Failed(_));
        if failed && *left < 2 {
            for name in names {
                found
                    .outcomes
                    .insert(name.clone(), Outcome::Unfinished(UNSPLIT));
            }
            return;
        }
        if failed {
            *left -= 2;
        }
        let (one, other) = names.split_at(names.len() / 2);
        self.sort_out(runner, job, one, left, found);
        self.sort_out(runner, job, other, left, found);
        if names
            .iter()
            .all(|name| matches!(found.outcomes.get(name), Some(Outcome::Passed)))
        {
            let printed = match ended {
                Ended::Failed(printed) => printed,
                _ => String::new(),
            };
            found.together.push((names.to_vec(), printed));
        }
    }

    fn run_job(&self, runner: &mut Runner, job: &Job, names: &[String]) -> Ended {
        runner.shown.now(&match names {
            [name] => cut(name),
            [name, ..] => format!("{} and {} more", cut(name), names.len() - 1),
            [] => String::new(),
        });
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
            return Ended::Failed("Landfall could not write beside its folder.".to_string());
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
            return Ended::Failed("The shell could not be started.".to_string());
        };
        // Said on disk while it runs, so a server that starts after this one was stopped can end it.
        let marker = mark_running(&self.store, &runner.folder, child.id());
        let printed = || {
            let end = end_of(file).unwrap_or_default();
            last_bytes(&String::from_utf8_lossy(&end)).to_string()
        };
        let started = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if started.elapsed() < self.limit => std::thread::sleep(LOOK),
                _ => {
                    stop_group(&mut child);
                    let _ = std::fs::remove_file(&marker);
                    runner.clean = false;
                    return Ended::RanOut(printed());
                }
            }
        };
        let _ = std::fs::remove_file(&marker);
        match status.code() {
            Some(0) => Ended::Passed,
            Some(NOT_HERE) => Ended::NotHere(reason(&end_of(file).unwrap_or_default())),
            _ => Ended::Failed(printed()),
        }
    }

    /// Brings the runner's folder to `at` and makes it ready there, and says whether it could.
    fn move_to(&self, runner: &mut Runner, line: &str, at: &CommitId) -> bool {
        // A folder that lost its .git file is not reset, since git run in it could reach a repository around it.
        let moved = runner.folder.join(".git").is_file()
            && git_run(
                folder_git(&self.store, &runner.folder),
                &["reset", "-q", "--hard", &at.0],
                None,
            )
            .and_then(|_| {
                git_run(
                    folder_git(&self.store, &runner.folder),
                    &["clean", "-q", "-f", "-d"],
                    None,
                )
            })
            .is_ok();
        match setup::run_setup(&runner.folder, line, &self.store, self.limit, self.say) {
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
        since: Option<&CommitId>,
        names: &[String],
    ) -> Vec<Option<bool>> {
        let answer = |ended: Ended| match ended {
            Ended::Passed => Some(true),
            Ended::Failed(_) | Ended::RanOut(_) => Some(false),
            Ended::NotHere(_) => None,
        };
        let job_of = |name: &String| match (after.checks.get(name), &after.tests) {
            (Some(command), _) => Some((command.clone(), true)),
            (None, Some((_, run))) => Some((run.clone(), false)),
            (None, None) => None,
        };
        names
            .iter()
            .map(|name| {
                if name == LIST {
                    // It names every test and then those in doubt, and either half can be the broken one.
                    let list = after.tests.as_ref()?.0.clone();
                    let file = beside(&runner.folder, "names");
                    let asked = ["", since.map_or("", |since| &since.0)];
                    let named = asked.iter().all(|since| {
                        let args = [since.to_string()];
                        matches!(self.run(runner, &list, &args, &file, false), Ended::Passed)
                    });
                    let _ = std::fs::remove_file(&file);
                    return Some(named);
                }
                let (command, whole) = job_of(name)?;
                let job = Job {
                    command,
                    names: vec![name.clone()],
                    whole,
                    expected: 1,
                };
                answer(self.run_job(runner, &job, &job.names))
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    /// Reports each break to `reds`, adds a landing to each open red that still fails, and ends each whose test passed.
    fn tell_reds(
        &self,
        newest: &Waiting,
        found: &Found,
        origins: &BTreeMap<String, Origin>,
        kept: &[KeptRed],
        standing: &dyn Fn(&str) -> bool,
        named: bool,
        reds: &dyn Reds,
    ) -> BTreeSet<String> {
        let mut reported = BTreeSet::new();
        let closed = |name: &str| {
            let last = kept.iter().rfind(|kept| kept.red.check.0 == name);
            last.is_some_and(|kept| kept.closed.is_some())
        };
        // This run had its folders, and most often its names, so a red for either ends too.
        let steps: Vec<(String, Outcome)> = [(SETUP, true), (LIST, named)]
            .into_iter()
            .filter(|(_, worked)| *worked)
            .map(|(step, _)| (step.to_string(), Outcome::Passed))
            .collect();
        let steps = steps.iter().map(|(step, outcome)| (step, outcome));
        let outcomes = found.outcomes.iter().chain(steps);
        for (name, outcome) in outcomes {
            match outcome {
                Outcome::Failed(printed) => {
                    let (landings, broke) = match origins.get(name) {
                        Some(Origin::Broke(landings)) => {
                            (landings.clone(), self.whose(&landings[1..]))
                        }
                        // It names only the landing it was seen on, since none is to blame.
                        Some(Origin::Still) => {
                            (self.say)(&format!(
                                "{} failed at the run before too, with no landing to blame, so it is opened as a red that blames nobody.",
                                cut(name)
                            ));
                            (vec![newest.landed.clone()], vec![])
                        }
                        // An open red takes each later failure of its test (ADR-0048).
                        _ if standing(name) && !closed(name) => (
                            vec![newest.onto.clone(), newest.landed.clone()],
                            reds.broke_before(&CheckName(name.clone())),
                        ),
                        _ => continue,
                    };
                    self.open_red(name, printed, landings, broke, reds);
                    reported.insert(name.clone());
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
        reported
    }

    /// The agents whose work `landings` brought in, as Landfall's own messages on them say, so a commit a person pushed names nobody.
    fn whose(&self, landings: &[CommitId]) -> Vec<AgentName> {
        let mut agents: Vec<AgentName> = vec![];
        for landing in landings {
            let said = git_text(
                store_git(&self.store),
                &["log", "-1", "--format=%an%n%B", &landing.0],
            )
            .unwrap_or_default();
            let Some(("Landfall", message)) = said.split_once('\n') else {
                continue;
            };
            for agent in landed_agents(message) {
                if !agents.contains(&agent) {
                    agents.push(agent);
                }
            }
        }
        agents
    }

    fn open_red(
        &self,
        name: &str,
        printed: &str,
        landings: Vec<CommitId>,
        broke: Vec<AgentName>,
        reds: &dyn Reds,
    ) {
        let last = landings.last().map_or("", |at| at.0.as_str()).to_string();
        let red = Red {
            check: CheckName(name.to_string()),
            printed: printed.to_string(),
            landings,
            broke,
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
            memory.why.remove(name);
            match outcome {
                Outcome::Passed | Outcome::Flaky(_) => {
                    memory.failing.remove(name);
                    memory.apart.remove(name);
                    memory.passed.insert(name.clone(), at.clone());
                    if matches!(outcome, Outcome::Passed) {
                        memory.red.remove(name);
                    }
                }
                // Where it last passed is kept, so a later break is still traced from there.
                Outcome::Failed(printed) => {
                    memory.apart.remove(name);
                    memory.failing.insert(name.clone());
                    memory.printed.insert(name.clone(), printed.clone());
                }
                // Where it last passed is kept here too, since that says whether it passed after a red of it was closed.
                Outcome::NotHere(why) => {
                    memory.failing.remove(name);
                    memory.apart.insert(name.clone());
                    if let Some(why) = why {
                        memory.why.insert(name.clone(), why.clone());
                    }
                }
                Outcome::Unfinished(why) => {
                    // This run gave it no result, so what an earlier one found is not shown beside that. One that could not run here before stays apart, since it has not passed here since.
                    memory.failing.remove(name);
                    memory.doubt.insert(name.clone());
                    memory.why.insert(name.clone(), why.to_string());
                }
            }
        }
        memory.passed.insert(SETUP.to_string(), at.clone());
        memory.failing.remove(SETUP);
        memory.red.remove(SETUP);
        // With no names, nothing was cleared, so the next run asks from the same landing again.
        if found.outcomes.contains_key(LIST) {
            return;
        }
        if after.tests.is_some() {
            memory.passed.insert(LIST.to_string(), at.clone());
            memory.failing.remove(LIST);
            memory.red.remove(LIST);
        } else {
            // A repository that names tests again later starts over, as one that names them for the first time.
            memory.passed.remove(LIST);
        }
        // A test the repository no longer has is forgotten.
        let steps = [SETUP.to_string(), LIST.to_string()];
        let named: BTreeSet<&String> = every
            .iter()
            .chain(after.checks.keys())
            .chain(&steps)
            .collect();
        memory.passed.retain(|name, _| named.contains(name));
        memory.why.retain(|name, _| named.contains(name));
        for names in [
            &mut memory.failing,
            &mut memory.red,
            &mut memory.apart,
            &mut memory.doubt,
        ] {
            names.retain(|name| named.contains(name));
        }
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
        let apart = of(|outcome| matches!(outcome, Outcome::NotHere(_)));
        let unfinished = of(|outcome| matches!(outcome, Outcome::Unfinished(_)));
        let passed = of(|outcome| matches!(outcome, Outcome::Passed)).len();
        for landing in landings {
            let mut note = format!(
                "Checked by Landfall after {} landed.\nWork: {}\nRan {} on {}, where the repository names {every} tests",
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
            note.push('\n');
            // Masthead takes a line that ends so as a test that passed, so nothing is said when none did.
            if passed > 0 {
                note.push_str(&format!("{} (passed)\n", counted(passed, "test or check")));
            }
            for name in of(|outcome| matches!(outcome, Outcome::Flaky(_))) {
                note.push_str(&format!(
                    "{} (failed, then passed when run again)\n",
                    cut(name)
                ));
            }
            if !found.together.is_empty() {
                note.push_str(&format!(
                    "{} of tests (failed, then passed when run again)\n",
                    counted(found.together.len(), "group")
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
        lines: &[String; 2],
        reason: &str,
    ) -> Result<(), Attempt> {
        let name = SETUP.to_string();
        let mut origins = BTreeMap::new();
        if !memory.failing.contains(SETUP) {
            let last = memory
                .passed
                .get(SETUP)
                .map_or(0, |passed| self.place(chain, passed));
            let mut test = |at: &CommitId, _: &[String]| {
                let ready = lines
                    .iter()
                    .any(|line| match self.runner(at, line, 1, &|| true) {
                        Ok(runner) => {
                            self.hand_back(&runner.folder, line, true);
                            true
                        }
                        Err(_) => false,
                    });
                vec![Some(ready)]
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
        let (landed, agents) = match origins.get(SETUP) {
            Some(Origin::Broke(blamed)) => (blamed.clone(), self.whose(&blamed[1..])),
            _ => (
                vec![newest.onto.clone(), newest.landed.clone()],
                reds.broke_before(&CheckName(name.clone())),
            ),
        };
        self.open_red(SETUP, reason, landed.clone(), agents, reds);
        let broke = !memory.failing.contains(SETUP);
        memory.failing.insert(name.clone());
        memory.printed.insert(name.clone(), reason.to_string());
        memory.red.insert(name);
        for landing in landings {
            let ending = if broke && landed[1..].contains(&landing.landed) {
                "failed"
            } else {
                "failing before this landing"
            };
            self.write_note(
                &landing.agent,
                &landing.landed,
                &format!(
                    "Checked by Landfall after {} landed.\nWork: {}\nRan no test, since no folder could be made ready\n{SETUP} ({ending})\n",
                    landing.agent.0, landing.work.0
                ),
            );
        }
        let _ = memory.save(&self.store);
        self.board.failing(memory.failing.iter().cloned().collect());
        self.board.happened(Event::NotTested {
            landings: landings.len(),
            why: "no folder could be made ready".to_string(),
        });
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

/// The jobs of a run: each check whole, each test with a standing red, each that failed last time and each that could not run here before alone, so none of them makes a group be split again, and the rest in groups.
fn jobs(
    after: &AfterLanding,
    doubt: &[String],
    memory: &Memory,
    standing: &dyn Fn(&str) -> bool,
) -> VecDeque<Job> {
    let mut jobs: VecDeque<Job> = after
        .checks
        .iter()
        .map(|(name, command)| Job {
            command: command.clone(),
            names: vec![name.clone()],
            whole: true,
            expected: usize::from(!memory.apart.contains(name)),
        })
        .collect();
    let Some((_, run)) = &after.tests else {
        return jobs;
    };
    let (alone, together): (Vec<String>, Vec<String>) = doubt.iter().cloned().partition(|name| {
        standing(name) || memory.apart.contains(name) || memory.failing.contains(name)
    });
    for names in alone.chunks(1).chain(together.chunks(after.together)) {
        jobs.push_back(Job {
            command: run.clone(),
            names: names.to_vec(),
            whole: false,
            expected: names
                .iter()
                .filter(|name| !memory.apart.contains(*name))
                .count(),
        });
    }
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

/// Where the commands running now are written down, each under its process id.
fn running(store: &Path) -> PathBuf {
    store.with_extension("running")
}

/// Writes down that the program with this process id runs in `folder`, and hands back the file that says so.
pub(crate) fn mark_running(store: &Path, folder: &Path, id: u32) -> PathBuf {
    let marker = running(store).join(id.to_string());
    let _ = std::fs::create_dir_all(running(store));
    let _ = std::fs::write(&marker, format!("{}\n{}", folder.display(), began(id)));
    marker
}

/// The file that says `folder` is in use, so a server that starts after this one was stopped takes it away.
pub(crate) fn in_use(store: &Path, folder: &Path) -> PathBuf {
    let name = folder.file_name().unwrap_or_default().to_string_lossy();
    running(store).join(format!("folder-{name}"))
}

/// Writes down that `folder` is in use, from before it is made until it is handed back.
pub(crate) fn mark_in_use(store: &Path, folder: &Path) {
    let _ = std::fs::create_dir_all(running(store));
    let _ = std::fs::write(in_use(store, folder), format!("{}\n", folder.display()));
}

/// When the program with this process id began, as `ps` says it, or nothing when there is none.
fn began(id: u32) -> String {
    Command::new("env")
        .args(["LC_ALL=C", "ps", "-o", "lstart=", "-p", &id.to_string()])
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .unwrap_or_default()
}

/// Every program the one with process id `id` started, and those they started in turn, as `ps` lists them now.
fn started_by(id: u32) -> Vec<u32> {
    let listed = Command::new("ps")
        .args(["-A", "-o", "pid=", "-o", "ppid="])
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_default();
    let pairs: Vec<(u32, u32)> = listed
        .lines()
        .filter_map(|line| {
            let mut ids = line.split_whitespace().map(str::parse::<u32>);
            Some((ids.next()?.ok()?, ids.next()?.ok()?))
        })
        .collect();
    let mut found = vec![id];
    let mut at = 0;
    while at < found.len() {
        let parent = found[at];
        found.extend(
            pairs
                .iter()
                .filter(|(_, of)| *of == parent)
                .map(|(child, _)| *child),
        );
        at += 1;
    }
    found.split_off(1)
}

/// Ends each command a stopped server left running, and takes away the folder it ran in, and each folder it left in use, which it may have left half written. `store` is the merge part's git folder.
pub fn end_left_running(store: &Path) {
    let left = std::fs::read_dir(running(store));
    for entry in left.into_iter().flatten().flatten() {
        let said = std::fs::read_to_string(entry.path()).unwrap_or_default();
        // A folder written down while in use is named for the folder, and holds no program to end.
        let id = entry.file_name().to_string_lossy().parse::<u32>().ok();
        if let Some((folder, start)) = said.split_once('\n') {
            // Another program can have the same id by now, so only one that began at the same moment is ended.
            if let Some(id) = id.filter(|id| !start.is_empty() && began(*id) == start) {
                // A command of the runners leads a group, and an agent is in the group of the server that is gone, so what the agent started is found by its parents, before any of it ends.
                let mut ids = vec![format!("-{id}"), id.to_string()];
                ids.extend(started_by(id).iter().map(u32::to_string));
                let _ = Command::new("kill")
                    .args(["-KILL", "--"])
                    .args(&ids)
                    .stderr(Stdio::null())
                    .status();
            }
            let _ = std::fs::remove_dir_all(folder);
        }
        let _ = std::fs::remove_file(entry.path());
    }
}

/// The last bytes of `file`, and no more of it than is kept, since a test stuck in a loop can print until it is stopped.
pub(crate) fn end_of(file: &Path) -> std::io::Result<Vec<u8>> {
    let mut file = File::open(file)?;
    let from = file.metadata()?.len().saturating_sub(KEPT as u64);
    file.seek(SeekFrom::Start(from))?;
    let mut end = vec![];
    file.take(KEPT as u64).read_to_end(&mut end)?;
    Ok(end)
}

/// The reason a command gave, in the last such line of what it printed, for not running here, or nothing when it gave none. Nothing else it printed is kept, since that can hold the content of a user's files.
fn reason(printed: &[u8]) -> Option<String> {
    let printed = String::from_utf8_lossy(printed);
    let given = printed
        .lines()
        .rev()
        .find_map(|line| line.trim().strip_prefix(WHY))?;
    let said: String = given.chars().filter(|c| !c.is_control()).collect();
    let kept: String = said.trim().chars().take(REASON).collect();
    Some(kept).filter(|kept| !kept.is_empty())
}

/// A file of Landfall's own beside `folder`, so nothing it writes is in the folder.
fn beside(folder: &Path, what: &str) -> PathBuf {
    PathBuf::from(format!("{}.{what}", folder.display()))
}

/// The first line of a name, at most 200 characters of it.
pub(crate) fn cut(name: &str) -> String {
    name.lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(200)
        .collect()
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
pub(crate) fn counted(number: usize, what: &str) -> String {
    match (number, what) {
        (1, _) => format!("1 {what}"),
        (_, "test or check") => format!("{number} tests or checks"),
        _ => format!("{number} {what}s"),
    }
}

/// Asks `child` and every program in its group to stop, so a test can clean up, and ends any still running after `GRACE`.
pub(crate) fn stop_group(child: &mut Child) {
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
