//! What a landing broke and nobody took on is given to one supervising agent.
//! It works in a built folder at the newest landing, may start helpers of its
//! own, all alike, that divide the breaks among themselves, and commits what
//! they fixed. Landfall lands that commit as any other work, and only the
//! runners say what it fixed (docs/adr/ADR-0056).

use std::path::Path;
use std::time::{Duration, Instant};

use landfall_core::{AgentName, CommitId, Fix, Fixer, JobKind, KeptRed, Shown};
use serde_json::Value;

use super::allowed::{self, Agent, Commands};
use super::settings::AfterLanding;
use super::{
    AgentMerge, Attempt, TRIES, folder_git, git_run, git_text, lock, own_objects, run_agent,
    runners, settings, setup, steps, store_git, tokens_of,
};

/// How much of what landed since a break the supervising agent is told, in characters, so many old breaks still fit in one prompt.
const HISTORY: usize = 4000;

/// How much of why a break was not fixed is kept with its red, in characters.
const REASON: usize = 1000;

/// What is kept with a red the agent left without saying why.
const NO_REASON: &str = "It gave no reason.";

/// The arguments of the supervising agent: the merge agent's, and its own answer. What it may run, which adds the tool that starts helpers and `git commit`, is added to them (`allowed.rs`).
const FIX_ARGS: &[&str] = &[
    "-p",
    "--model",
    "haiku",
    "--effort",
    "high",
    // Each step as it works, for the owner to see, and then its answer; Claude Code asks for --verbose with it.
    "--output-format",
    "stream-json",
    "--verbose",
    "--no-session-persistence",
    // The empty argument is real, and keeps the owner's own settings, hooks and plugins out.
    "--setting-sources",
    "",
    "--strict-mcp-config",
    "--permission-mode",
    "dontAsk",
    "--json-schema",
    r#"{"type":"object","properties":{"fixed":{"type":"array","items":{"type":"integer"}},"left":{"type":"array","items":{"type":"object","properties":{"red":{"type":"integer"},"why":{"type":"string"}},"required":["red","why"]}}},"required":["fixed","left"]}"#,
];

impl AgentMerge {
    /// What the shared branch at `onto` says to run after a landing, `None` when it names nothing, or why it cannot be read, which quotes nothing from the file.
    pub(crate) fn wanted_or_why(&self, onto: &CommitId) -> Result<Option<AfterLanding>, String> {
        let bytes = self
            .git
            .read(onto, settings::FILE)
            .map_err(|_| format!("{} could not be read", settings::FILE))?;
        settings::after_landing(&bytes.unwrap_or_default())
    }

    /// What the shared branch at `onto` says to run after a landing, when it says so and can be read.
    pub(crate) fn wanted_at(&self, onto: &CommitId) -> Option<AfterLanding> {
        self.wanted_or_why(onto).ok()?
    }

    /// Runs the supervising agent on `reds` in a folder of its own, until `unwanted` says one of them was taken over, and hands back the commit it made, if any, and why it left what it left.
    fn supervise(
        &self,
        reds: &[KeptRed],
        onto: &CommitId,
        after: &AfterLanding,
        helpers: usize,
        unwanted: &dyn Fn() -> bool,
    ) -> Result<Fix, Attempt> {
        let shown = Shown::new(&self.board, JobKind::Fixing, &named(reds), &[]);
        shown.now("making its folder ready");
        self.ensure_store(onto)?;
        self.bring(onto, onto)?;
        // The agent's folder takes these from the store: its commits are Landfall's, never the machine owner's, and wait for no signing key.
        for (name, value) in [
            ("user.name", "Landfall"),
            ("user.email", "landfall@localhost"),
            ("commit.gpgSign", "false"),
        ] {
            git_run(store_git(&self.store), &["config", name, value], None)?;
        }
        let line = self.setup_line(onto);
        let folder = self.folder_at("fix", onto, &line)?;
        let made = self.fix_in(&folder, reds, onto, after, helpers, &line, shown, unwanted);
        let _ = std::fs::remove_file(folder.with_extension("taken"));
        // The folder is never kept for another run: what the agent's commands left in it that git ignores would be run later outside the sandbox (ADR-0071).
        self.hand_back(&folder, &line, false);
        made
    }

    #[allow(clippy::too_many_arguments)]
    fn fix_in(
        &self,
        folder: &Path,
        reds: &[KeptRed],
        onto: &CommitId,
        after: &AfterLanding,
        helpers: usize,
        line: &str,
        shown: Shown,
        unwanted: &dyn Fn() -> bool,
    ) -> Result<Fix, Attempt> {
        let env = match setup::run_setup(folder, line, &self.store, self.limit, self.say) {
            // When the break is that no folder can be made ready, the agent starts in one that is not.
            Err(Attempt::Failed(_))
                if reds.iter().any(|kept| kept.red.check.0 == runners::SETUP) =>
            {
                None
            }
            ran => ran?,
        };
        if unwanted() {
            return Ok(Fix::default());
        }
        let taken = folder.with_extension("taken");
        std::fs::write(&taken, "")
            .map_err(|_| Attempt::Failed("its folder could not be made".to_string()))?;
        let mut commands = Commands::write(
            &self.commands_place(),
            folder,
            (!self.withheld).then_some(after),
            self.withheld,
        )?;
        commands.share(&taken);
        let mut prompt = opening(helpers, &taken, self.limit);
        prompt.push('\n');
        prompt.push_str(&commands.told(Agent::Fix));
        for kept in reds {
            prompt.push_str(&self.told(folder, kept, onto, &commands));
        }
        let mut args: Vec<String> = FIX_ARGS.iter().map(|arg| arg.to_string()).collect();
        args.extend(allowed::args(Agent::Fix, Some(&commands), &self.store));
        shown.now("thinking");
        let mut seen = steps::Helpers::new(&self.board);
        let place = folder.to_path_buf();
        let started = Instant::now();
        let ran = run_agent(
            &self.program,
            &args,
            folder,
            prompt,
            env.as_ref(),
            &self.store,
            self.limit,
            unwanted,
            move |line| steps::show(line, &place, &shown, &mut seen),
        );
        drop(commands);
        // The core drops what it made once a red was taken over, and says so to `let_off`.
        if unwanted() {
            return Ok(Fix::default());
        }
        let mut fix = Fix::default();
        match &ran {
            Ok((answer, _)) => fix.left = left(answer, reds),
            Err(attempt) => fix.cut_short = Some(sentence(attempt)),
        }
        // What it committed before it failed or ran out of time is as good as the rest, since the runners judge it.
        match self.committed(folder, onto) {
            Ok(made) => fix.made = made,
            Err(attempt) => fix.cut_short = Some(self.could_not_work(reds, &attempt)),
        }
        let ending = match &ran {
            Ok((answer, _)) => format!(
                "ended after {} seconds and {} tokens. It says it fixed {} and left {}",
                started.elapsed().as_secs(),
                tokens_of(answer),
                numbers(answer, "fixed"),
                numbers(answer, "left"),
            ),
            Err(Attempt::Failed(reason)) => format!(
                "failed after {} seconds: {reason}",
                started.elapsed().as_secs()
            ),
            Err(Attempt::Stop(_)) => "failed".to_string(),
        };
        (self.say)(&format!(
            "The supervising agent on {} {ending}, and {}.",
            named(reds),
            match &fix.made {
                Some(_) => "its commits land now, for the runners to check",
                None => "it made no commit",
            }
        ));
        Ok(fix)
    }

    /// Logs that the supervising agent could not work on `reds`, and hands back why, as kept with them.
    fn could_not_work(&self, reds: &[KeptRed], attempt: &Attempt) -> String {
        (self.say)(&format!(
            "The supervising agent on {} could not work: {}.",
            named(reds),
            reason(attempt)
        ));
        sentence(attempt)
    }

    /// The newest commit made in `folder` on top of `onto`, brought into the repository, if there is one.
    fn committed(&self, folder: &Path, onto: &CommitId) -> Result<Option<CommitId>, Attempt> {
        let made = CommitId(git_text(
            folder_git(&self.store, folder),
            &["rev-parse", "HEAD"],
        )?);
        // The agent's commits are in its folder's own objects, which git reads beside the store's.
        let own = own_objects(&self.store, folder).unwrap_or_default();
        // Only commits on top of the landing it was given are taken, so it can undo no history.
        let mut ancestry = folder_git(&self.store, folder);
        ancestry.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &own);
        let on_top = git_run(
            ancestry,
            &["merge-base", "--is-ancestor", &onto.0, &made.0],
            None,
        )
        .is_ok();
        if !on_top || made == *onto {
            return Ok(None);
        }
        let mut packing = store_git(&self.store);
        packing.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &own);
        // Taking the pack in works out each object's id from what it holds, so an object planted there under another's id is not taken.
        let pack = git_run(
            packing,
            &["pack-objects", "--revs", "--stdout", "-q"],
            Some(format!("{}\n^{}\n", made.0, onto.0).as_bytes()),
        )?;
        self.git.take_in(&pack)?;
        Ok(Some(made))
    }

    /// One break as the supervising agent is told it: how to see it, the landings it came after, and what it printed.
    fn told(&self, folder: &Path, kept: &KeptRed, onto: &CommitId, commands: &Commands) -> String {
        let name = &kept.red.check.0;
        let first = kept.red.landings.first();
        let see = match (commands.check(name), commands.tests()) {
            (Some(check), _) => vec![check.to_string()],
            // The setup line is not on the agent's list, so it reads what the line printed below.
            (None, _) if name == runners::SETUP => vec![],
            // It names every test and then those in doubt since a landing, and either half can be the broken one.
            (None, Some((list, _))) if name == runners::LIST => vec![
                list.to_string(),
                format!("{list} {}", first.map_or("", |first| &first.0)),
            ],
            (None, Some((_, run))) => vec![format!("{run} '{}'", name.replace('\'', "'\\''"))],
            (None, None) => vec![],
        };
        let mut told = format!("\n## Break {}: {name}\n", kept.number);
        if !see.is_empty() {
            told.push_str("\nSee it with each of these commands, one at a time, at the top of this folder:\n\n");
            for command in see {
                told.push_str(&format!("{command}\n"));
            }
        }
        // A red takes each later landing it still fails on, so the ones that can have broken it are the oldest after the first it names.
        if let Some(first) = first
            && let Ok(said) = git_text(
                folder_git(&self.store, folder),
                &[
                    "log",
                    "--reverse",
                    "--format=commit %H%n%B",
                    &format!("{}..{}", first.0, onto.0),
                ],
            )
            && !said.is_empty()
        {
            told.push_str(&format!(
                "\nWhat landed after {}, oldest first, and why. What broke it is most likely near the top:\n{}\n",
                first.0,
                said.chars().take(HISTORY).collect::<String>()
            ));
        }
        told.push_str(&format!(
            "\nWhat it printed on the shared branch at or before {}:\n\n{}\n",
            onto.0, kept.red.printed
        ));
        for why in &kept.why_left {
            told.push_str(&format!(
                "\nAn earlier try did not fix this. It said:\n\n{why}\n"
            ));
        }
        told
    }
}

impl Fixer for AgentMerge {
    /// Takes on nothing unless the repository sets `helpers`, only what the runners last saw fail, since only they can say it is fixed, and no break a third time before it has passed.
    fn takes(&self, open: &[KeptRed], onto: &CommitId) -> Vec<u64> {
        if open.is_empty()
            || self
                .wanted_at(onto)
                .is_none_or(|after| after.helpers.is_none())
        {
            return vec![];
        }
        let failing = runners::failing(&self.store);
        let tried = lock(&self.tried);
        open.iter()
            .filter(|kept| {
                let name = &kept.red.check.0;
                failing.contains(name) && tried.get(name).is_none_or(|times| *times < TRIES)
            })
            .map(|kept| kept.number)
            .collect()
    }

    fn fix(
        &self,
        reds: &[KeptRed],
        onto: &CommitId,
        taken: &dyn Fn() -> Vec<(u64, AgentName)>,
    ) -> Fix {
        for kept in reds {
            *lock(&self.tried)
                .entry(kept.red.check.0.clone())
                .or_default() += 1;
        }
        (self.say)(&format!(
            "A supervising agent started on {}, which nobody had taken on.",
            named(reds)
        ));
        let unwanted = || !taken().is_empty();
        // `takes` read the same commit, so it names what to run unless the read failed since.
        let after = self.wanted_or_why(onto).and_then(|after| {
            after.ok_or_else(|| format!("{} names nothing to run", settings::FILE))
        });
        after
            .map_err(Attempt::Failed)
            .and_then(|after| {
                self.supervise(reds, onto, &after, after.helpers.unwrap_or(0), &unwanted)
            })
            .unwrap_or_else(|attempt| Fix {
                cut_short: Some(self.could_not_work(reds, &attempt)),
                ..Fix::default()
            })
    }

    fn reason_kept(&self, number: u64) {
        (self.say)(&format!(
            "Why the supervising agent did not fix red {number} is kept with the red."
        ));
    }

    fn let_off(&self, reds: &[KeptRed], taken: &[(u64, AgentName)]) {
        let mut tried = lock(&self.tried);
        for kept in reds {
            if let Some(times) = tried.get_mut(&kept.red.check.0) {
                *times = times.saturating_sub(1);
            }
        }
        let who: Vec<String> = taken
            .iter()
            .map(|(number, agent)| format!("{} took over red {number}", agent.0))
            .collect();
        (self.say)(&format!(
            "The supervising agent on {} was stopped, and nothing it made lands: {}, which its own landing broke. That start counts as no try.",
            named(reds),
            who.join(", and ")
        ));
    }
}

/// The reds by number, as the log names them.
fn named(reds: &[KeptRed]) -> String {
    let all: Vec<String> = reds.iter().map(|kept| kept.number.to_string()).collect();
    let what = if reds.len() == 1 { "red" } else { "reds" };
    format!("{what} {}", all.join(", "))
}

/// The part of the supervising agent's prompt that is the same for every break.
fn opening(helpers: usize, taken: &Path, limit: Duration) -> String {
    let help = if helpers == 0 {
        "Do the work yourself, and start no other agent.".to_string()
    } else {
        format!(
            "You may start up to {helpers} helpers with your Agent tool, and none when the work is small enough to do yourself. They are all alike: give each the same words and the whole list below, and hand none of them a break. They decide among themselves who takes what, in the file {}: a helper reads it, adds a line there that names the breaks it takes, and only then starts on them, and it takes no break another line names. Breaks with one cause are one piece of work. You all work in this one folder, so no two of you change the same file at once, and only you commit.",
            taken.display()
        )
    };
    format!(
        "You are Landfall's supervising agent. Work that landed on the shared branch broke what is listed below, and nobody has taken it on. This folder holds the shared branch at its newest landing, built and ready. Get as many of the breaks fixed as you can.\n\n\
         {help}\n\n\
         Fix the cause, and keep what each landing did: never undo a landing. You answer for every fix, so read each one yourself before you commit it. Change a test only when a landing meant to change what that test expects. Never weaken, skip or delete a test to make it pass: leave the break instead.\n\n\
         See each break fail before you fix it and pass after, with the command it is listed with, and run the tests around each fix. Nothing is running for the tests here, such as a database, so start nothing for them, and leave a break that needs one.\n\n\
         You are stopped after {} seconds, and only what is committed by then is kept, so commit each fix as soon as it is ready. Commit each by itself in this folder: first run `git add` with the files the fix changed, then, as a command of its own, `git commit -m '<message>' --no-verify`, written in that order, since a commit in any other form is refused, and with a message that says what was broken, why, and what you did, and that says so when you changed a test. Name no author or helper in it. Commit only what the fix needs. Do not push and do not change branches, since Landfall lands your commits and then checks them. Answer with the numbers of the breaks you fixed, and with each break you left and why: what you found, what you tried and what stopped you, in at most {REASON} characters. Whoever works on that break next starts from what you say, and everyone who can read the repository can read it, so put no secret in it.\n",
        limit.as_secs()
    )
}

/// Why an attempt failed, as the log says it.
fn reason(attempt: &Attempt) -> &str {
    match attempt {
        Attempt::Failed(reason) => reason,
        Attempt::Stop(_) => "its folder could not be read",
    }
}

/// Why an attempt failed, as a sentence to keep with a red.
fn sentence(attempt: &Attempt) -> String {
    let why = reason(attempt);
    if let Some(span) = why.strip_prefix(super::RAN_PAST) {
        return format!("It ran out of time after {span}.");
    }
    let mut rest = why.chars();
    let first: String = rest
        .next()
        .into_iter()
        .flat_map(char::to_uppercase)
        .collect();
    kept_reason(&format!("{first}{}.", rest.as_str()))
}

/// Why a red was not fixed, as it is kept: on one line, without what a terminal would act on, and no longer than `REASON`.
fn kept_reason(why: &str) -> String {
    let plain = why.replace(char::is_control, " ");
    let words: Vec<&str> = plain.split_whitespace().collect();
    words.join(" ").chars().take(REASON).collect()
}

/// Each of `reds` that the agent's answer says it left, or does not say it fixed, and why.
fn left(answer: &Value, reds: &[KeptRed]) -> Vec<(u64, String)> {
    let said = answer.get("structured_output");
    let list = |key: &str| {
        let list = said.and_then(|out| out.get(key));
        list.and_then(Value::as_array).into_iter().flatten()
    };
    reds.iter()
        .filter_map(|kept| {
            let is = |number: Option<&Value>| number.and_then(Value::as_u64) == Some(kept.number);
            let Some(entry) = list("left").find(|entry| is(entry.get("red"))) else {
                let fixed = list("fixed").any(|number| is(Some(number)));
                return (!fixed).then(|| (kept.number, NO_REASON.to_string()));
            };
            let why = kept_reason(entry.get("why").and_then(Value::as_str).unwrap_or(""));
            let why = if why.is_empty() {
                NO_REASON.to_string()
            } else {
                why
            };
            Some((kept.number, why))
        })
        .collect()
}

/// The break numbers under `key` in the agent's answer, as words.
fn numbers(answer: &Value, key: &str) -> String {
    let said: Vec<String> = answer
        .get("structured_output")
        .and_then(|out| out.get(key))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        // A break it left comes with why, which is never logged.
        .filter_map(|entry| entry.get("red").unwrap_or(entry).as_u64())
        .map(|number| number.to_string())
        .collect();
    if said.is_empty() {
        "none".to_string()
    } else {
        said.join(", ")
    }
}
