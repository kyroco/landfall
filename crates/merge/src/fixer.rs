//! What a landing broke and nobody took on is given to one supervising agent.
//! It works in a built folder at the newest landing, may start helpers of its
//! own, all alike, that divide the breaks among themselves, and commits what
//! they fixed. Landfall lands that commit as any other work, and only the
//! runners say what it fixed (docs/adr/ADR-0056).

use std::path::Path;
use std::time::Instant;

use landfall_core::{CommitId, Fault, Fixer, KeptRed};
use serde_json::Value;

use super::settings::AfterLanding;
use super::{
    AgentMerge, Attempt, TRIES, folder_git, git_run, git_text, history, lock, run_agent, runners,
    settings, setup, store_git, tokens_of,
};

/// The arguments of the supervising agent: the merge agent's, and the tool that starts helpers.
const FIX_ARGS: &[&str] = &[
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
    // Its commits are Landfall's, so Claude Code adds no line of its own to them.
    "--settings",
    r#"{"attribution":{"commit":"","pr":""},"includeCoAuthoredBy":false}"#,
    "--strict-mcp-config",
    "--permission-mode",
    "dontAsk",
    "--allowedTools",
    "Agent Bash Read Edit Write Glob Grep",
    "--disallowedTools",
    "Bash(git push:*)",
    "--json-schema",
    r#"{"type":"object","properties":{"fixed":{"type":"array","items":{"type":"integer"}},"left":{"type":"array","items":{"type":"integer"}}},"required":["fixed","left"]}"#,
];

impl AgentMerge {
    /// What the shared branch at `onto` says to run after a landing, when it says so and can be read.
    fn wanted_at(&self, onto: &CommitId) -> Option<AfterLanding> {
        let bytes = self.git.read(onto, settings::FILE).ok()??;
        settings::after_landing(&bytes).ok()?
    }

    /// Runs the supervising agent on `reds` in a folder of its own, and hands back the commit it made, if any.
    fn supervise(
        &self,
        reds: &[KeptRed],
        onto: &CommitId,
        after: &AfterLanding,
        helpers: usize,
    ) -> Result<Option<CommitId>, Attempt> {
        self.ensure_store(onto)?;
        self.bring(onto, onto)?;
        let line = self.setup_line(onto);
        let folder = self.folder_at("fix", onto, &line)?;
        let tried = self.fix_in(&folder, reds, onto, after, helpers, &line);
        let _ = std::fs::remove_file(folder.with_extension("taken"));
        self.hand_back(&folder, &line, tried.is_ok());
        tried
    }

    fn fix_in(
        &self,
        folder: &Path,
        reds: &[KeptRed],
        onto: &CommitId,
        after: &AfterLanding,
        helpers: usize,
        line: &str,
    ) -> Result<Option<CommitId>, Attempt> {
        let env = match setup::run_setup(folder, line, self.limit) {
            // When the break is that no folder can be made ready, the agent starts in one that is not.
            Err(Attempt::Failed(_))
                if reds.iter().any(|kept| kept.red.check.0 == runners::SETUP) =>
            {
                None
            }
            ran => ran?,
        };
        let taken = folder.with_extension("taken");
        std::fs::write(&taken, "")
            .map_err(|_| Attempt::Failed("its folder could not be made".to_string()))?;
        let mut prompt = opening(helpers, &taken);
        for kept in reds {
            prompt.push_str(&self.told(folder, kept, onto, after, line));
        }
        let started = Instant::now();
        let (answer, _) = run_agent(
            &self.program,
            FIX_ARGS,
            folder,
            prompt,
            env.as_ref(),
            self.limit,
        )?;
        let made = CommitId(git_text(folder_git(folder), &["rev-parse", "HEAD"])?);
        // Only commits on top of the landing it was given are taken, so it can undo no history.
        let on_top = git_run(
            folder_git(folder),
            &["merge-base", "--is-ancestor", &onto.0, &made.0],
            None,
        )
        .is_ok();
        let made = (on_top && made != *onto).then_some(made);
        if let Some(made) = &made {
            let pack = git_run(
                store_git(&self.store),
                &["pack-objects", "--revs", "--stdout", "-q"],
                Some(format!("{}\n^{}\n", made.0, onto.0).as_bytes()),
            )?;
            self.git.take_in(&pack)?;
        }
        (self.say)(&format!(
            "The supervising agent ended after {} seconds and {} tokens. It says it fixed {} and left {}, and {}.",
            started.elapsed().as_secs(),
            tokens_of(&answer),
            numbers(&answer, "fixed"),
            numbers(&answer, "left"),
            match &made {
                Some(_) => "its commits land now, for the runners to check",
                None => "it made no commit",
            }
        ));
        Ok(made)
    }

    /// One break as the supervising agent is told it: how to see it, the landings it came after, and what it printed.
    fn told(
        &self,
        folder: &Path,
        kept: &KeptRed,
        onto: &CommitId,
        after: &AfterLanding,
        line: &str,
    ) -> String {
        let name = &kept.red.check.0;
        let see = match (after.checks.get(name), &after.tests) {
            (Some(command), _) => Some(command.clone()),
            (None, _) if name == runners::SETUP => Some(line.to_string()),
            (None, Some((list, _))) if name == runners::LIST => {
                Some(format!("set -- \"\"\n{list}"))
            }
            (None, Some((_, run))) => {
                Some(format!("set -- '{}'\n{run}", name.replace('\'', "'\\''")))
            }
            (None, None) => None,
        };
        let mut told = format!("\n## Break {}: {name}\n", kept.number);
        if let Some(see) = see {
            told.push_str(&format!(
                "\nRun with sh at the top of this folder:\n\n{see}\n"
            ));
        }
        // The first landing a red names is the last one it was not seen on, and the rest came after it.
        if let [first, .., last] = kept.red.landings.as_slice()
            && let Ok(said) = history(folder, &format!("{}..{}", first.0, last.0))
        {
            told.push_str(&format!(
                "\nIt broke between {} and {}. What those landings say they did and why:\n{said}\n",
                first.0, last.0
            ));
        }
        told.push_str(&format!(
            "\nWhat it printed on the shared branch at or before {}:\n\n{}\n",
            onto.0, kept.red.printed
        ));
        told
    }
}

impl Fixer for AgentMerge {
    /// Takes on nothing unless the repository sets `helpers`, and no break a third time before it has passed.
    fn takes(&self, open: &[KeptRed], onto: &CommitId) -> Vec<u64> {
        if open.is_empty()
            || self
                .wanted_at(onto)
                .is_none_or(|after| after.helpers.is_none())
        {
            return vec![];
        }
        let tried = lock(&self.tried);
        open.iter()
            .filter(|kept| {
                tried
                    .get(&kept.red.check.0)
                    .is_none_or(|times| *times < TRIES)
            })
            .map(|kept| kept.number)
            .collect()
    }

    fn fix(&self, reds: &[KeptRed], onto: &CommitId) -> Result<Option<CommitId>, Fault> {
        let Some(after) = self.wanted_at(onto) else {
            return Ok(None);
        };
        for kept in reds {
            *lock(&self.tried)
                .entry(kept.red.check.0.clone())
                .or_default() += 1;
        }
        (self.say)(&format!(
            "A supervising agent started on {} nobody had taken on.",
            runners::counted(reds.len(), "break")
        ));
        self.supervise(reds, onto, &after, after.helpers.unwrap_or(0))
            .map_err(|attempt| {
                let why = match attempt {
                    Attempt::Failed(reason) => reason,
                    Attempt::Stop(_) => "its folder could not be read".to_string(),
                };
                (self.say)(&format!("The supervising agent failed: {why}."));
                Fault(why)
            })
    }
}

/// The part of the supervising agent's prompt that is the same for every break.
fn opening(helpers: usize, taken: &Path) -> String {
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
         Commit each fix by itself in this folder, with a message that says what was broken, why, and what you did, and that says so when you changed a test. Name no author or helper in it. Commit only what the fix needs. Do not push and do not change branches, since Landfall lands your commits and then checks them. Answer with the numbers of the breaks you fixed and of those you left.\n"
    )
}

/// The break numbers under `key` in the agent's answer, as words.
fn numbers(answer: &Value, key: &str) -> String {
    let said: Vec<String> = answer
        .get("structured_output")
        .and_then(|out| out.get(key))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_u64)
        .map(|number| number.to_string())
        .collect();
    if said.is_empty() {
        "none".to_string()
    } else {
        said.join(", ")
    }
}
