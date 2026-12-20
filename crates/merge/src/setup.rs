//! How an agent's folder is made ready: a setup agent reads the repository once
//! and writes the setup line, the server keeps it with the files it was learned
//! from, and the line runs in each merge or check agent's folder before the
//! agent starts, which then inherits the environment the line left.

use std::ffi::OsString;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use landfall_core::CommitId;
use serde_json::{Map, Value};

use super::{
    AgentMerge, Attempt, FOLDERS, POLL, folder_git, git_raw, git_run, git_text, lock, ran_past,
    run_agent, stop, store_git,
};

/// The environment a setup line left, handed to the agent that starts after it.
pub(crate) type Env = Vec<(OsString, OsString)>;

/// The file in the store that keeps the setup line and the files it was learned from, so a restart need not ask again.
const SAVED: &str = "landfall-setup.json";

/// Marks a saved setup as learned with lines of their own for what the tests need running, so one learned without them is learned again.
const AGAIN: &str = "with_services_apart";

/// How many of the last lines a failed setup printed are told to the owner.
const TAIL_LINES: usize = 5;

/// The arguments of the setup agent: the check agent's, with an answer that is the setup line and the files read.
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
    "--allowedTools",
    "Bash Read Glob Grep",
    "--disallowedTools",
    "Bash(git push:*)",
    "--json-schema",
    r#"{"type":"object","properties":{"setup":{"type":"string"},"up":{"type":"string"},"down":{"type":"string"},"read":{"type":"array","items":{"type":"string"}}},"required":["setup","up","down","read"]}"#,
];

const SETUP_PROMPT: &str = "You are Landfall's setup agent. Landfall starts its merge and check agents in folders like this one, a copy of the repository, and each must build and run tests the way this repository expects. A folder starts with nothing built. After an agent, Landfall keeps the folder, brings it to a newer commit with git reset and git clean, which keep every file git ignores, and runs the setup line again there before the next agent.\n\n\
Find out from the repository itself how a fresh folder is made ready: read its instructions (such as README, CLAUDE.md, AGENTS.md and CONTRIBUTING), its tool version files, its settings and the scripts they name, for the tool versions it requires and where they are on this machine, the environment it sets, and what it fetches before a build. Find out too what its tests need running while they run, such as a database or a cache, and the repository's own way to bring that up and to take it down.\n\n\
Then write up to three shell lines, each run with sh, with its commands joined with && so it stops at the first failure.\n\n\
`setup` makes a folder ready. Landfall runs it in each agent's folder before the agent starts, in a fresh folder and again in a folder it already set up, where it must succeed too and should redo only what changed. It may export environment variables, which the agent inherits, and fetch what the build needs. It must not start, stop or empty anything the tests need running, since that is not this folder's to own. If the repository needs no setup, it is empty.\n\n\
`up` brings up what the tests need running, only when it is down, and leaves it running. Landfall runs it in one folder of its own, a copy of the repository whose path never changes, when the server starts and again before each agent, and never in an agent's folder. Whatever it exports, such as an address or a port, is handed to `setup` and to every agent, in every folder, so write it so that tests run from another folder reach what it brought up through that environment. If the tests need nothing running, it is empty.\n\n\
`down` takes down what `up` brought up, and nothing else. Landfall runs it in that same folder of its own, only when the owner stops Landfall for this repository. If `up` is empty, it is empty.\n\n\
None of the three may run the tests, change or commit a tracked file, or push, and each should write only files git ignores. Try `setup` twice in this folder, to see that it also succeeds the second time. Try `up` and then `down` here too, so that you know both work and nothing you started is left running when you end.\n\n\
Report the lines as `setup`, `up` and `down`, and as `read` the path, from the top of the repository, of each file in the repository you read to decide, since Landfall asks you again when one of them changes.\n";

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

    /// The saved setup line, when every file it was learned from is the same at `at`.
    fn kept_setup(&self, at: &CommitId) -> Option<String> {
        let saved: Value =
            serde_json::from_slice(&std::fs::read(self.store.join(SAVED)).ok()?).ok()?;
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
            run_agent(
                &self.program,
                SETUP_ARGS,
                &folder,
                SETUP_PROMPT.to_string(),
                self.limit,
                None,
                None,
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
        let line_of = |name: &str| {
            out.and_then(|out| out.get(name))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        };
        let (up, down) = (line_of("up"), line_of("down"));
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
        let saved = serde_json::json!({ "setup": line, "up": up, "down": down, "read": blobs, AGAIN: true });
        if std::fs::write(self.store.join(SAVED), saved.to_string()).is_err() {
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
        if !up.is_empty() {
            (self.say)(&format!(
                "Landfall learned how what this repository's tests need is brought up, `{up}`, and taken down, `{down}`."
            ));
        }
        line
    }

    /// Brings up, in the server's own folder, what the repository's tests need running, and hands back the environment that left, or nothing when the tests need nothing; called once the setup is known.
    pub(crate) fn bring_up(&self, at: &CommitId) -> Result<Option<Env>, Attempt> {
        let (up, _) = services(&self.store);
        if up.is_empty() {
            return Ok(None);
        }
        // One at a time, so a merge agent and a check agent never run the line in the folder at once.
        let _one = lock(&self.bringing_up);
        let folder = services_folder(&self.store);
        let path = folder.to_string_lossy().into_owned();
        // The folder never moves, so what the line names after its folder keeps one name; it is brought to the commit the agent works at, since the line runs the repository's own scripts.
        let placed = if folder.join(".git").is_file() {
            git_run(folder_git(&folder), &["reset", "-q", "--hard", &at.0], None)
        } else {
            let _ = std::fs::remove_dir_all(&folder);
            let _ = git_raw(store_git(&self.store), &["worktree", "prune"], None);
            git_run(
                store_git(&self.store),
                &["worktree", "add", "-q", "--detach", &path, &at.0],
                None,
            )
        };
        placed.map_err(|_| {
            Attempt::Failed("the folder for what the tests need could not be made".to_string())
        })?;
        run_setup(&folder, &up, self.limit, None)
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

/// The folder of the server's own where what the tests need is brought up and taken down, beside the store.
fn services_folder(store: &Path) -> std::path::PathBuf {
    store.with_extension("services")
}

/// The saved lines that bring up and take down what the tests need, each empty when there is none.
fn services(store: &Path) -> (String, String) {
    let saved: Option<Value> = std::fs::read(store.join(SAVED))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    let line = |name: &str| {
        saved
            .as_ref()
            .and_then(|saved| saved.get(name))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    (line("up"), line("down"))
}

/// Takes down what the tests of the repository whose store is `store` need running, with the line a setup agent learned, in the server's own folder: nothing when there is nothing to take down, or whether it worked.
pub fn take_down(store: &Path) -> Option<Result<(), String>> {
    let (_, down) = services(store);
    let folder = services_folder(store);
    if down.is_empty() || !folder.is_dir() {
        return None;
    }
    Some(
        run_setup(&folder, &down, TAKE_DOWN, None)
            .map(|_| ())
            .map_err(|attempt| match attempt {
                Attempt::Failed(reason) => format!(
                    "{reason}; take it down yourself with `{down}` in {}",
                    folder.display()
                ),
                Attempt::Stop(fault) => fault.0,
            }),
    )
}

/// How long the line that takes things down may run when the owner stops Landfall.
const TAKE_DOWN: Duration = Duration::from_secs(300);

/// Runs `line` in `folder`, starting from the environment `base` when there is one, and hands back the environment it left, or why it failed with the end of what it printed.
pub(crate) fn run_setup(
    folder: &Path,
    line: &str,
    limit: Duration,
    base: Option<&Env>,
) -> Result<Option<Env>, Attempt> {
    if line.is_empty() {
        return Ok(base.cloned());
    }
    let env_file = folder.with_extension("env");
    // The environment is written only when the line's last command succeeded, so a failed line leaves none.
    let script = format!(
        "landfall_env=$1\nexec 2>&1\n{line}\nlandfall_status=$?\n[ \"$landfall_status\" = 0 ] || exit \"$landfall_status\"\nenv -0 > \"$landfall_env\"\n"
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
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    with_env(&mut command, base);
    let mut child = command
        .spawn()
        .map_err(|_| Attempt::Failed(format!("its setup `{line}` could not start")))?;
    // What the line prints is read on its own thread, so a full pipe never holds it still.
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
            _ => {
                stop(&mut child);
                let _ = std::fs::remove_file(&env_file);
                let Attempt::Failed(reason) = ran_past(limit) else {
                    unreachable!("ran_past always says why")
                };
                return Err(Attempt::Failed(format!(
                    "its setup `{line}` did not finish: {reason}"
                )));
            }
        }
    };
    let printed = reader
        .and_then(|reader| reader.join().ok())
        .unwrap_or_default();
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
            Err(Attempt::Failed(format!(
                "its setup `{line}` failed with {ended}, and printed at the end: {tail}"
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
