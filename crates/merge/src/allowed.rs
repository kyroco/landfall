//! What each of Landfall's agents may run (docs/adr/ADR-0071). A merge agent
//! may use the file tools in its own folder, look at git history, take files
//! away or rename them with git, and run the commands Landfall writes for it:
//! the tests and checks the shared branch's `landfall.toml` names. The
//! supervising agent may also commit, and run the commands the server's owner
//! listed for it (ADR-0078). The setup agent may only read, look at git
//! history and find programs. Claude Code refuses each of them everything else,
//! and its sandbox, where the machine has one, keeps what those commands start
//! to the folder, off the network and away from the files that hold keys.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::Attempt;
use super::settings::AfterLanding;

/// The three kinds of agent Landfall starts.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Agent {
    Merge,
    Fix,
    Setup,
}

/// The commands Landfall writes for an agent, in a folder of the server's own that only its owner can reach, where the agent can run them and neither its file tools nor its sandboxed commands can change them. They are taken away when this is dropped.
pub(crate) struct Commands {
    dir: PathBuf,
    /// Each command as the agent runs it, with what it does.
    listed: Vec<(String, String)>,
    /// The owner's own commands for the fixing agent, the same way. Each is run with nothing after it.
    extra: Vec<(String, String)>,
    /// The command for each check, by its name.
    checks: Vec<(String, String)>,
    /// The commands that print the names of tests and run the tests they are given, when the repository names them.
    tests: Option<(String, String)>,
    /// A file outside the folder that the agent and its helpers share.
    shared: Option<PathBuf>,
    /// True when the tests and checks were kept from the agent, since this machine has no sandbox.
    withheld: bool,
}

/// The folder as the operating system names it, past any link, since Claude Code matches its file rules against that name.
pub(crate) fn real(folder: &Path) -> PathBuf {
    folder
        .canonicalize()
        .unwrap_or_else(|_| folder.to_path_buf())
}

/// Where programs keep the files that hold keys, hidden from what an agent's commands start.
const KEYS: [&str; 16] = [
    "~/.ssh",
    "~/.gnupg",
    "~/.aws",
    "~/.azure",
    "~/.kube",
    "~/.docker",
    "~/.config/gh",
    "~/.config/gcloud",
    "~/.git-credentials",
    "~/.netrc",
    "~/.npmrc",
    "~/.cargo/credentials.toml",
    // Claude Code's own sign-in on Linux, the older name of cargo's, and the sign-ins of Python's uploader and of git's credential store (LAND-154).
    "~/.claude/.credentials.json",
    "~/.cargo/credentials",
    "~/.pypirc",
    "~/.config/git/credentials",
];

/// The first lines of each command Landfall writes. Git in the agent's folder writes its objects to the folder's own place, but a test's own repositories must keep theirs where git and other tools look for them, so a test's git reads the folder's objects beside its own and writes as usual.
const OWN_OBJECTS: &str = "if [ -n \"$GIT_OBJECT_DIRECTORY\" ]; then export GIT_ALTERNATE_OBJECT_DIRECTORIES=\"$GIT_OBJECT_DIRECTORY\"; fi\nunset GIT_OBJECT_DIRECTORY\n";

/// The parts of the store that git in an agent's folder would write and that Landfall trusts later, outside the sandbox: the commits runners check out, the refs, and what says which commit is where. Claude Code lets sandboxed commands write a linked worktree's common git folder, and a block on the whole store would also block the folder's own `worktrees/<name>`, where git keeps its index (LAND-154).
const STORE_KEPT: [&str; 7] = [
    "objects",
    "refs",
    "reftable",
    "info",
    "HEAD",
    "packed-refs",
    "description",
];

impl Commands {
    /// Writes the commands for an agent in `folder` into `place`, the server's own folder for them: the tests and checks `after` names, and `extra`, the commands the server's owner listed for the fixing agent. Those of an earlier agent in the same folder are replaced. `withheld` says the tests and checks were kept from the agent, since this machine has no sandbox.
    pub(crate) fn write(
        place: &Path,
        folder: &Path,
        after: Option<&AfterLanding>,
        extra: &[String],
        withheld: bool,
    ) -> Result<Commands, Attempt> {
        let failed = |_| Attempt::Failed("its commands could not be written".to_string());
        let private =
            |path: &Path| std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
        std::fs::create_dir_all(place).map_err(failed)?;
        private(place).map_err(failed)?;
        let name = folder.file_name().unwrap_or(folder.as_os_str());
        let dir = real(place).join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).map_err(failed)?;
        let mut commands = Commands {
            dir,
            listed: vec![],
            extra: vec![],
            checks: vec![],
            tests: None,
            shared: None,
            withheld,
        };
        let write = |commands: &Commands, name: &str, text: &str| -> Result<String, Attempt> {
            let path = commands.dir.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{OWN_OBJECTS}{text}\n")).map_err(failed)?;
            private(&path).map_err(failed)?;
            Ok(path.to_string_lossy().into_owned())
        };
        if let Some(after) = after {
            if let Some((list, run)) = &after.tests {
                let list = write(&commands, "list", list)?;
                let run = write(&commands, "run", run)?;
                commands.listed.push((
                    list.clone(),
                    "prints the name of every test; with a commit after it, the names of those the changes since that commit may have broken".to_string(),
                ));
                commands.listed.push((
                    format!("{run} NAME..."),
                    "runs the tests it is given by name".to_string(),
                ));
                commands.tests = Some((list, run));
            }
            for (number, (name, command)) in after.checks.iter().enumerate() {
                let path = write(&commands, &format!("check-{}", number + 1), command)?;
                commands
                    .listed
                    .push((path.clone(), format!("runs the check named {name}")));
                commands.checks.push((name.clone(), path));
            }
        }
        for (number, command) in extra.iter().enumerate() {
            let path = write(&commands, &format!("command-{}", number + 1), command)?;
            commands.extra.push((
                path,
                format!("runs `{command}`, and is refused with anything after it"),
            ));
        }
        Ok(commands)
    }

    /// Lets the agent and its helpers read and write `file`, outside the folder.
    pub(crate) fn share(&mut self, file: &Path) {
        self.shared = Some(real(file));
    }

    /// The command that runs the check named `name`.
    pub(crate) fn check(&self, name: &str) -> Option<&str> {
        self.checks
            .iter()
            .find(|(check, _)| check == name)
            .map(|(_, path)| path.as_str())
    }

    /// The commands that list the tests and run the tests named.
    pub(crate) fn tests(&self) -> Option<(&str, &str)> {
        self.tests
            .as_ref()
            .map(|(list, run)| (list.as_str(), run.as_str()))
    }

    /// The paragraph that tells `agent` what it may run. It names all the git commands `args` allows, since an agent takes one that is left out as refused: a fixing agent that was not told of git add could not save its fix (LAND-159).
    pub(crate) fn told(&self, agent: Agent) -> String {
        let saving = if agent == Agent::Fix {
            ", and saving a fix with git add and then git commit -m"
        } else {
            ""
        };
        let mut told = format!(
            "Besides the file tools in this folder, looking at git history with git log, git show and git status, taking files away or renaming them with git rm, git mv and git clean{saving}, these are the only commands you can run. Each is refused in any other form, so run each by itself, never joined to another command:\n"
        );
        let none = self.listed.is_empty() && self.extra.is_empty();
        if none && self.withheld {
            told.push_str("\n- none, since Claude Code's sandbox can't run on this machine, so Landfall runs the tests and checks itself after the landing.\n");
        } else if none {
            told.push_str("\n- none, since this repository names no tests in landfall.toml.\n");
        }
        for (command, does) in self.listed.iter().chain(&self.extra) {
            told.push_str(&format!("\n- `{command}` {does}."));
        }
        told.push('\n');
        told
    }
}

impl Drop for Commands {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The arguments that say what `agent` may run: its tools, the commands it may run, the commands always refused, and its settings with the sandbox, which keeps its commands from writing what Landfall trusts in `store`.
pub(crate) fn args(agent: Agent, commands: Option<&Commands>, store: &Path) -> Vec<String> {
    let tools = match agent {
        Agent::Merge => "Bash,Read,Edit,Write,Glob,Grep",
        Agent::Fix => "Agent,Bash,Read,Edit,Write,Glob,Grep",
        Agent::Setup => "Bash,Read,Glob,Grep",
    };
    let mut allowed: Vec<String> = vec!["Read(./**)".to_string()];
    // Git diff and git blame are left out: each reads a file anywhere, git diff by itself when a path is outside the folder.
    let history = ["git log", "git show", "git status"];
    match agent {
        Agent::Setup => {
            for command in history.iter().chain(&["ls", "which", "command -v"]) {
                allowed.push(format!("Bash({command} *)"));
            }
        }
        Agent::Merge | Agent::Fix => {
            allowed.extend(["Edit(./**)".to_string(), "Write(./**)".to_string()]);
            // Git acts on these only inside the folder, and refuses a path outside it.
            for command in history.iter().chain(&["git rm", "git mv", "git clean"]) {
                allowed.push(format!("Bash({command} *)"));
            }
            if agent == Agent::Fix {
                // Only a message given with -m: git refuses -F, which reads one from any file, beside it.
                allowed.extend([
                    "Bash(git add *)".to_string(),
                    "Bash(git commit -m *)".to_string(),
                    "Agent".to_string(),
                ]);
            }
            if let Some(shared) = commands.and_then(|commands| commands.shared.as_ref()) {
                // Claude Code reads a rule's path as the whole path when it starts with two slashes.
                let path = shared.to_string_lossy();
                for tool in ["Read", "Edit", "Write"] {
                    allowed.push(format!("{tool}(/{path})"));
                }
            }
            for (command, _) in commands.map_or(&[][..], |commands| &commands.listed) {
                let path = command.strip_suffix(" NAME...").unwrap_or(command);
                allowed.push(format!("Bash({path} *)"));
            }
            // With no star, so the owner's command runs exactly as listed.
            for (path, _) in commands.map_or(&[][..], |commands| &commands.extra) {
                allowed.push(format!("Bash({path})"));
            }
        }
    }
    // Git writes a file anywhere with --output, reads one from anywhere with --no-index, and prints in its errors each line of the file --pathspec-from-file names; git takes any start of an option's name that is unique, so the rule names the start.
    let refused = [
        "Bash(git push:*)",
        "Bash(git *--output*)",
        "Bash(git *--no-index*)",
        "Bash(git *--pathspec*)",
    ];
    let keys: Vec<serde_json::Value> = KEYS
        .iter()
        .map(|path| serde_json::json!({"path": path, "mode": "deny"}))
        .collect();
    // On Linux the sandbox blocks only a path that is there, so a store with no packed refs gets an empty file, which git reads as none, and one made without an `info` folder gets an empty one.
    let _ = std::fs::create_dir_all(store.join("info"));
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(store.join("packed-refs"));
    let kept: Vec<String> = STORE_KEPT
        .iter()
        .map(|part| real(store).join(part))
        .filter(|path| path.exists())
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    let mut settings = serde_json::json!({
        "sandbox": {
            "enabled": true,
            // A command the sandbox stops is not run again outside it, and no command runs just because it is sandboxed.
            "allowUnsandboxedCommands": false,
            "autoAllowBashIfSandboxed": false,
            // Tests may start a server of their own on this machine.
            "network": {"allowLocalBinding": true},
            "credentials": {"files": keys},
            "filesystem": {"denyWrite": kept},
        }
    });
    if agent == Agent::Fix {
        // Its commits are Landfall's, so Claude Code adds no line of its own to them.
        settings["attribution"] = serde_json::json!({"commit": "", "pr": ""});
        settings["includeCoAuthoredBy"] = serde_json::json!(false);
    }
    vec![
        "--tools".to_string(),
        tools.to_string(),
        "--allowedTools".to_string(),
        allowed.join(" "),
        "--disallowedTools".to_string(),
        refused.join(" "),
        "--settings".to_string(),
        settings.to_string(),
    ]
}

/// Why Claude Code's sandbox cannot run on this machine, or nothing when it can. The agents then run without it, and Claude Code says so only where nobody reads it.
pub(crate) fn no_sandbox() -> Option<&'static str> {
    if cfg!(target_os = "macos") {
        return None;
    }
    if !cfg!(target_os = "linux") {
        return Some("this system has no sandbox Claude Code can use");
    }
    let works = |program: &str, args: &[&str]| {
        std::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    };
    if !works("socat", &["-V"]) {
        return Some("socat is not installed");
    }
    // The sandbox needs a network of its own, which AppArmor on Ubuntu 24.04 refuses by default.
    if !works(
        "bwrap",
        &[
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--unshare-net",
            "true",
        ],
    ) {
        return Some(
            "bubblewrap is missing or cannot start, as on Ubuntu when AppArmor restricts user namespaces",
        );
    }
    None
}
