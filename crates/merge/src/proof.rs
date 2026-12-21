//! Whether a test an agent saw fail is a new break. Landfall runs the test
//! again itself, on the landing and then on the shared commit before it, and
//! only a break the landing brought opens a red. It runs the test of an open
//! red again too, when an agent saw it pass (docs/adr/ADR-0053).

use std::collections::BTreeSet;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use landfall_core::{AgentName, CheckName, CommitId, KeptRed, Red, Reds};

use super::{AgentMerge, POLL, folder_git, git_run, last_bytes, setup, stop};

/// One test an agent ran: its whole command, whether it passed there, and the end of what it printed.
#[derive(Clone)]
pub(crate) struct Ran {
    pub command: String,
    pub passed: bool,
    pub printed: String,
}

impl Ran {
    /// The name a red of this test has: the command's first line.
    pub fn name(&self) -> &str {
        self.command.lines().next().unwrap_or("").trim()
    }

    /// The command as the log and the note show it, cut at 80 characters, so the agent's own words stay out of both.
    pub fn short(&self) -> String {
        self.name().chars().take(80).collect()
    }
}

/// What Landfall found out about one test an agent ran.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Passed,
    /// It passed when Landfall ran it again.
    Flaky,
    /// It failed in the same way before the landing.
    Before,
    /// The landing broke it, or Landfall could not tell.
    New,
}

/// What came of running an agent's tests again.
pub(crate) struct Proved {
    /// Each test as the note and the log show it, with what came of it.
    pub lines: Vec<String>,
    /// The failures to report: each new break, and each older one that has an open red.
    pub reds: Vec<Red>,
    /// The open reds whose test passed when Landfall ran it.
    pub passed: Vec<u64>,
    /// Whether every test Landfall ran ended by itself, so nothing it started is left in the folder.
    pub ended_well: bool,
}

/// How one run of a test by Landfall ended, with everything it printed when it failed.
enum Again {
    Passed,
    Failed(String),
    /// It ran past the limit or could not start, so it says nothing.
    Unknown,
}

/// The folder a proof runs in: where it is, its setup line, and the environment the setup left and started from.
pub(crate) struct Place<'a> {
    pub folder: &'a Path,
    pub line: &'a str,
    pub env: Option<&'a setup::Env>,
    pub services: Option<&'a setup::Env>,
}

/// The reds open now, or none when they cannot be read, since a proof then only opens reds.
pub(crate) fn open_reds(reds: &dyn Reds) -> Vec<KeptRed> {
    reds.open().unwrap_or_default()
}

/// Whether any of `ran` needs a folder to be proved in: a test that failed, or a pass of an open red's test.
pub(crate) fn needs_proof(ran: &[Ran], open: &[KeptRed]) -> bool {
    ran.iter()
        .any(|test| !test.passed || red_of(test, open).is_some())
}

fn red_of<'a>(test: &Ran, open: &'a [KeptRed]) -> Option<&'a KeptRed> {
    open.iter().find(|kept| kept.red.check.0 == test.name())
}

/// What an agent said of its tests, taken as it is: every failure is reported, and no red ends.
pub(crate) fn unproved(ran: &[Ran], onto: &CommitId, landed: &CommitId) -> Proved {
    let verdicts: Vec<Verdict> = ran
        .iter()
        .map(|test| {
            if test.passed {
                Verdict::Passed
            } else {
                Verdict::New
            }
        })
        .collect();
    sum_up(ran, &verdicts, &[], onto, landed)
}

fn sum_up(
    ran: &[Ran],
    verdicts: &[Verdict],
    open: &[KeptRed],
    onto: &CommitId,
    landed: &CommitId,
) -> Proved {
    let lines = ran
        .iter()
        .zip(verdicts)
        .map(|(test, verdict)| {
            let word = match verdict {
                Verdict::Passed => "passed",
                Verdict::Flaky => "failed, then passed when run again",
                Verdict::Before => "failing before this landing",
                Verdict::New => "failed",
            };
            format!("{} ({word})", test.short())
        })
        .collect();
    let reds = ran
        .iter()
        .zip(verdicts)
        .filter(|(test, verdict)| match verdict {
            Verdict::New => true,
            // An open red takes each later failure of its test (ADR-0048).
            Verdict::Before => red_of(test, open).is_some(),
            Verdict::Passed | Verdict::Flaky => false,
        })
        .map(|(test, _)| Red {
            check: CheckName(test.name().to_string()),
            printed: test.printed.clone(),
            landings: vec![onto.clone(), landed.clone()],
        })
        .collect();
    Proved {
        lines,
        reds,
        passed: vec![],
        ended_well: true,
    }
}

/// The lines of `printed` that can be held against another run: what a run numbers or times differs each time, so each word with a digit is left out.
fn lines_of(printed: &str) -> BTreeSet<String> {
    printed
        .lines()
        .map(|line| {
            line.split_whitespace()
                .filter(|word| !word.contains(|c: char| c.is_ascii_digit()))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|line| !line.is_empty())
        .collect()
}

/// Whether a test failed before the landing as it does on it: it printed something on the landing, all of it was printed before too, and it is the failure the agent saw, when the agent said what that printed.
fn same_failure(agent_saw: &str, on_landing: &str, before: &str) -> bool {
    let now = lines_of(on_landing);
    let seen = lines_of(agent_saw);
    !now.is_empty()
        && now.is_subset(&lines_of(before))
        && (seen.is_empty() || !seen.is_disjoint(&now))
}

impl AgentMerge {
    /// Runs again, in `place`, each test of `ran` that failed and each that passed and has an open red, first on `landed`, where the folder is, and then, for a test that fails there, on `onto`.
    pub(crate) fn prove(
        &self,
        agent: &AgentName,
        place: &Place,
        ran: &mut [Ran],
        open: &[KeptRed],
        onto: &CommitId,
        landed: &CommitId,
    ) -> Proved {
        let mut verdicts = vec![Verdict::New; ran.len()];
        let mut passed = vec![];
        let mut ended_well = true;
        // The tests that fail on the landing too, with what each printed there.
        let mut failing: Vec<(usize, String)> = vec![];
        for (at, test) in ran.iter_mut().enumerate() {
            let red = red_of(test, open);
            if test.passed {
                verdicts[at] = Verdict::Passed;
                let Some(red) = red else { continue };
                match self.again(place.folder, place.env, &test.command) {
                    Again::Passed => passed.push(red.number),
                    Again::Failed(_) => {}
                    Again::Unknown => ended_well = false,
                }
                continue;
            }
            match self.again(place.folder, place.env, &test.command) {
                Again::Passed => verdicts[at] = Verdict::Flaky,
                Again::Failed(printed) => failing.push((at, printed)),
                Again::Unknown => ended_well = false,
            }
        }
        if !failing.is_empty() {
            let env = self.move_to(place, onto);
            for (at, printed) in failing {
                let test = &mut ran[at];
                if let Some(env) = &env {
                    match self.again(place.folder, env.as_ref(), &test.command) {
                        Again::Failed(before) if same_failure(&test.printed, &printed, &before) => {
                            verdicts[at] = Verdict::Before;
                        }
                        Again::Unknown => ended_well = false,
                        _ => {}
                    }
                }
                // An agent out of time said nothing of what its test printed, so the red has what Landfall saw.
                if test.printed.is_empty() {
                    test.printed = last_bytes(&printed).to_string();
                }
            }
            if env.is_none() {
                (self.say)(&format!(
                    "{}: the folder could not be made ready at {}, before the landing, so each test that failed is taken as a new break.",
                    agent.0, onto.0
                ));
            }
        }
        let mut proved = sum_up(ran, &verdicts, open, onto, landed);
        proved.passed = passed;
        proved.ended_well = ended_well;
        proved
    }

    /// Brings the folder to `at` and sets it up there, and hands back the environment that left, or nothing when it could not be made ready.
    fn move_to(&self, place: &Place, at: &CommitId) -> Option<Option<setup::Env>> {
        git_run(
            folder_git(place.folder),
            &["reset", "-q", "--hard", &at.0],
            None,
        )
        .and_then(|_| git_run(folder_git(place.folder), &["clean", "-q", "-f", "-d"], None))
        .ok()?;
        setup::run_setup(place.folder, place.line, self.limit, place.services).ok()
    }

    /// Runs `command` once more in `folder`, as the agent ran it, with the same time limit an agent has.
    fn again(&self, folder: &Path, env: Option<&setup::Env>, command: &str) -> Again {
        // What it prints goes to a file, since a program it leaves running would hold a pipe open for good.
        let file = PathBuf::from(format!("{}.again", folder.display()));
        let ran = self.run_to(&file, folder, env, command);
        let printed = std::fs::read(&file).unwrap_or_default();
        let _ = std::fs::remove_file(&file);
        match ran {
            Some(true) => Again::Passed,
            Some(false) => Again::Failed(String::from_utf8_lossy(&printed).into_owned()),
            None => Again::Unknown,
        }
    }

    /// Whether `command` passed, printing into `file`, or nothing when it did not end by itself.
    fn run_to(
        &self,
        file: &Path,
        folder: &Path,
        env: Option<&setup::Env>,
        command: &str,
    ) -> Option<bool> {
        let out = File::create(file).ok()?;
        let mut shell = Command::new("sh");
        setup::with_env(&mut shell, env);
        let mut child = shell
            .args(["-c", command])
            .current_dir(folder)
            .stdin(Stdio::null())
            .stdout(out.try_clone().ok()?)
            .stderr(out)
            .spawn()
            .ok()?;
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return Some(status.success()),
                Ok(None) if started.elapsed() < self.limit => std::thread::sleep(POLL),
                _ => {
                    // The shell does not pass a stop on, so the test it runs is asked to stop first.
                    let _ = Command::new("pkill")
                        .args(["-TERM", "-P", &child.id().to_string()])
                        .status();
                    stop(&mut child);
                    return None;
                }
            }
        }
    }
}
