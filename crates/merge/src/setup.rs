//! How a folder is made ready: a setup agent reads the repository once
//! and writes the setup line, the server keeps it with the files it was learned
//! from, and the line runs in each folder before a merge agent or a runner
//! works in it, which then inherits the environment the line left.

use std::ffi::OsString;
use std::fs::File;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use landfall_core::CommitId;
use serde_json::{Map, Value};

use super::{
    AgentMerge, Attempt, FOLDERS, POLL, allowed, git_raw, git_run, git_text, lock, ran_past,
    run_agent, runners, store_git,
};

/// The environment a setup line left, handed to what starts after it.
pub(crate) type Env = Vec<(OsString, OsString)>;

/// Where the setup line is kept beside the store, with the files it was learned from, so a restart need not ask again. It is outside the store, which an agent's sandboxed commands can partly write, since Landfall runs the line outside the sandbox (LAND-154).
fn setup_file(store: &Path) -> std::path::PathBuf {
    store.with_extension("setup.json")
}

/// Marks a saved setup as learned with nothing running for the tests, so one learned before that is learned again.
const AGAIN: &str = "with_nothing_running";

/// How many of the last lines a failed setup printed are told to the owner.
const TAIL_LINES: usize = 5;

/// The arguments of the setup agent: the merge agent's, with an answer that is the setup line and the files read. What it may run, which is only to read and to find programs, is added to them (`allowed.rs`).
const SETUP_ARGS: &[&str] = &[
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
    r#"{"type":"object","properties":{"setup":{"type":"string"},"read":{"type":"array","items":{"type":"string"}}},"required":["setup","read"]}"#,
];

const SETUP_PROMPT: &str = "You are Landfall's setup agent. Landfall builds and tests this repository in folders like this one, a copy of the repository, and each must build and run tests the way this repository expects. A folder starts with nothing built. Landfall keeps the folder, brings it to a newer commit with git reset and git clean, which keep every file git ignores, and runs the setup line again there before it is used again.\n\n\
Find out from the repository itself how a fresh folder is made ready: read its instructions (such as README, CLAUDE.md, AGENTS.md and CONTRIBUTING), its tool version files, its settings and the scripts they name, for the tool versions it requires and where they are on this machine, the environment it sets, and what it fetches before a build.\n\n\
Then write one shell line, run with sh, with its commands joined with && so it stops at the first failure. Landfall runs it in a fresh folder and again in a folder it already set up, where it must succeed too and should redo only what changed. It may export environment variables, which what runs after it inherits, fetch what the build needs, and build what the tests run. If the repository needs no setup, it is empty.\n\n\
Landfall runs only tests that need nothing running, and several folders are used at once. So the line must not start, stop or need a database, a cache, a container or any other service, and must not set an address of one. It may not run the tests, change or commit a tracked file, or push, and it should write only files git ignores. You cannot build or run anything here, and you need not: read the repository and its git history, and list folders and find programs with ls, which and command -v, to see what is installed on this machine. Landfall runs the line itself once you answer.\n\n\
Report the line as `setup`, and as `read` the path, from the top of the repository, of each file in the repository you read to decide, since Landfall asks you again when one of them changes.\n";

impl AgentMerge {
    /// The setup line for agents at `at`, learned at the first need since the server started: kept from before when no file it was learned from changed at `at`, otherwise asked of a setup agent.
    pub(crate) fn setup_line(&self, at: &CommitId) -> String {
        // The lock is held while learning, so agents that need the line at once wait for one setup agent.
        let mut known = lock(&self.setup);
        if let Some(line) = known.as_ref() {
            return line.clone();
        }
        let line = self.kept_setup(at).unwrap_or_else(|| self.learn_setup(at));
        *known = Some(line.clone());
        line
    }

    /// Asks a setup agent again at `at`, for a line that no longer works there, and hands back the line to use: the old one when the agent had none to give.
    pub(crate) fn learn_again(&self, at: &CommitId) -> String {
        let mut known = lock(&self.setup);
        let line = self.learn_setup(at);
        if !line.is_empty() {
            *known = Some(line);
        }
        known.clone().unwrap_or_default()
    }

    /// The saved setup line, when every file it was learned from is the same at `at`.
    fn kept_setup(&self, at: &CommitId) -> Option<String> {
        let saved: Value =
            serde_json::from_slice(&std::fs::read(setup_file(&self.store)).ok()?).ok()?;
        saved.get(AGAIN)?.as_bool().filter(|again| *again)?;
        let line = saved.get("setup")?.as_str()?.to_string();
        for (path, blob) in saved.get("read")?.as_object()? {
            if self.blob(at, path) != blob.as_str()? {
                return None;
            }
        }
        (self.say)(
            "Landfall kept the setup it learned before, since none of the files it was learned from changed.",
        );
        // Copies built under an earlier line are no use once the repository needs no setup, and are taken away while the lock holds every agent back.
        if line.is_empty() {
            self.remove_copies();
        }
        Some(line)
    }

    /// Runs a setup agent at `at`, saves the line it wrote with the files it read, and hands back the line, or no line when it failed.
    fn learn_setup(&self, at: &CommitId) -> String {
        // A server ended while its setup agent ran leaves that folder behind, and a later one can get the same process id, so a name in use is passed over.
        let named = || {
            let number = FOLDERS.fetch_add(1, Ordering::Relaxed);
            std::env::temp_dir().join(format!("landfall-setup-{}-{number}", std::process::id()))
        };
        let mut folder = named();
        while folder.exists() {
            folder = named();
        }
        let path = folder.to_string_lossy().into_owned();
        (self.say)(
            "A setup agent started, to learn how a folder of this repository is made ready.",
        );
        let answer = git_run(
            store_git(&self.store),
            &["worktree", "add", "-q", "--detach", &path, &at.0],
            None,
        )
        .map_err(|_| Attempt::Failed("its folder could not be made".to_string()))
        .and_then(|_| {
            let mut args: Vec<String> = SETUP_ARGS.iter().map(|arg| arg.to_string()).collect();
            args.extend(allowed::args(allowed::Agent::Setup, None, &self.store));
            run_agent(
                &self.program,
                &args,
                &folder,
                SETUP_PROMPT.to_string(),
                None,
                &self.store,
                self.limit,
                &|| false,
                |_| {},
            )
        });
        let _ = git_raw(
            store_git(&self.store),
            &["worktree", "remove", "--force", &path],
            None,
        );
        let _ = git_raw(store_git(&self.store), &["worktree", "prune"], None);
        let answer = match answer {
            Ok((answer, _)) => answer,
            Err(Attempt::Failed(reason)) => {
                (self.say)(&format!(
                    "The setup agent failed ({reason}), so agents start with no setup until the server starts again."
                ));
                return String::new();
            }
            Err(Attempt::Stop(_)) => {
                (self.say)(
                    "The setup agent failed (its folder could not be read), so agents start with no setup until the server starts again.",
                );
                return String::new();
            }
        };
        let out = answer.get("structured_output");
        let line = out
            .and_then(|out| out.get("setup"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let read: Vec<String> = out
            .and_then(|out| out.get("read"))
            .and_then(Value::as_array)
            .map(|read| {
                read.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let blobs: Map<String, Value> = read
            .iter()
            .map(|file| (file.clone(), Value::String(self.blob(at, file))))
            .collect();
        let saved = serde_json::json!({ "setup": line, "read": blobs, AGAIN: true });
        if std::fs::write(setup_file(&self.store), saved.to_string()).is_err() {
            (self.say)(
                "The setup could not be saved, so the server asks for it again when it starts again.",
            );
        }
        let from = if read.is_empty() {
            "no files".to_string()
        } else {
            read.join(", ")
        };
        if line.is_empty() {
            (self.say)(&format!(
                "Landfall learned that a folder of this repository needs no setup, from {from}."
            ));
            // Only a learned answer takes the copies away, never a setup agent that failed.
            self.remove_copies();
        } else {
            (self.say)(&format!(
                "Landfall learned how a folder of this repository is made ready, `{line}`, from {from}."
            ));
        }
        line
    }

    /// The id of `file` at `at`, or nothing when it is not there, so a file added later counts as a change.
    fn blob(&self, at: &CommitId, file: &str) -> String {
        git_text(
            store_git(&self.store),
            &["rev-parse", "--verify", "-q", &format!("{}:{file}", at.0)],
        )
        .unwrap_or_default()
    }
}

/// Runs `line` in `folder`, and hands back the environment it left, or which command failed and how. What it printed can quote the repository's files, so only the server's log is told the end of it, with `say`, and never the reason that goes on to the remote.
pub(crate) fn run_setup(
    folder: &Path,
    line: &str,
    store: &Path,
    limit: Duration,
    say: fn(&str),
) -> Result<Option<Env>, Attempt> {
    if line.is_empty() {
        return Ok(None);
    }
    let env_file = folder.with_extension("env");
    let printed_file = folder.with_extension("said");
    // What it prints goes to a file, since a program it leaves running, such as a build server, would hold a pipe open for good.
    let gone = |reason: String| {
        let _ = std::fs::remove_file(&printed_file);
        Err(Attempt::Failed(reason))
    };
    let Ok(out) = File::create(&printed_file) else {
        return gone(format!("its setup `{line}` could not start"));
    };
    // The environment is written only when the line's last command succeeded, so a failed line leaves none.
    // A setup leads a group of its own, which Ctrl-C at the server's terminal and the end of a background server do not reach, so a watcher in the group ends it once the server is gone, started from a subshell so a `wait` in the line does not wait for it.
    let server = std::process::id();
    let script = format!(
        "landfall_env=$1\n((while kill -0 {server} 2>/dev/null; do sleep 1; done; kill -TERM 0) >/dev/null 2>&1 &)\nexec 2>&1\n{line}\nlandfall_status=$?\n[ \"$landfall_status\" = 0 ] || exit \"$landfall_status\"\nenv -0 > \"$landfall_env\"\n"
    );
    let started = Instant::now();
    let mut command = Command::new("sh");
    command
        .arg("-c")
        .arg(&script)
        .arg("sh")
        .arg(&env_file)
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(Stdio::null())
        // A group of its own, so a setup past its limit is stopped with everything it started.
        .process_group(0);
    let Ok(mut child) = command.spawn() else {
        return gone(format!("its setup `{line}` could not start"));
    };
    // Said on disk while it runs, so `landfall-server stop`, or a server that starts after this one was stopped, can end it with what it started.
    let marker = runners::mark_running(store, folder, child.id());
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < limit => std::thread::sleep(POLL),
            _ => {
                runners::stop_group(&mut child);
                let _ = std::fs::remove_file(&marker);
                let _ = std::fs::remove_file(&env_file);
                let Attempt::Failed(reason) = ran_past(limit) else {
                    unreachable!("ran_past always says why")
                };
                return gone(format!("its setup `{line}` did not finish: {reason}"));
            }
        }
    };
    // A setup may leave nothing running (the setup agent is told so, and the server starts no service), so what it left is ended now rather than piling up with each copy.
    runners::stop_group(&mut child);
    let _ = std::fs::remove_file(&marker);
    let printed = runners::end_of(&printed_file).unwrap_or_default();
    let _ = std::fs::remove_file(&printed_file);
    let env = std::fs::read(&env_file);
    let _ = std::fs::remove_file(&env_file);
    match (status.success(), env) {
        (true, Ok(env)) => Ok(Some(env_of(&env))),
        _ => {
            let printed = String::from_utf8_lossy(&printed);
            let lines: Vec<&str> = printed.lines().filter(|l| !l.trim().is_empty()).collect();
            let tail = lines[lines.len().saturating_sub(TAIL_LINES)..].join(" / ");
            let ended = match status.code() {
                Some(code) => format!("exit status {code}"),
                None => "a signal".to_string(),
            };
            say(&format!(
                "The setup `{line}` failed with {ended}, and printed at the end: {tail}"
            ));
            Err(Attempt::Failed(format!(
                "its setup `{line}` failed with {ended}"
            )))
        }
    }
}

/// The pairs in what `env -0` printed.
fn env_of(bytes: &[u8]) -> Env {
    use std::os::unix::ffi::OsStrExt;
    bytes
        .split(|b| *b == 0)
        .filter_map(|pair| {
            let at = pair.iter().position(|b| *b == b'=')?;
            Some((
                std::ffi::OsStr::from_bytes(&pair[..at]).to_os_string(),
                std::ffi::OsStr::from_bytes(&pair[at + 1..]).to_os_string(),
            ))
        })
        .collect()
}

/// Starts `command` with the environment the setup left, when there was a setup.
pub(crate) fn with_env(command: &mut Command, env: Option<&Env>) {
    if let Some(env) = env {
        command.env_clear().envs(env.iter().map(|(k, v)| (k, v)));
    }
}
