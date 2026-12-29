//! What each of Landfall's agents may run (docs/adr/ADR-0071). A merge agent
//! may use the file tools in its own folder, look at git history, and run the
//! commands Landfall writes beside its folder: the tests and checks the shared
//! branch's `landfall.toml` names, and the setup line. The supervising agent may
//! also commit. The setup agent may only read, look at git history and find
//! programs. Claude Code refuses each of them everything else, and its sandbox,
//! where the machine has one, keeps what those commands start to the folder and
//! off the network.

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

/// The commands Landfall writes beside an agent's folder, where the agent can run them and its file tools cannot change them. They are taken away when this is dropped.
pub(crate) struct Commands {
    dir: PathBuf,
    /// Each command as the agent runs it, with what it does.
    listed: Vec<(String, String)>,
    /// The command that makes the folder ready again, when the repository has a setup line.
    setup: Option<String>,
    /// The command for each check, by its name.
    checks: Vec<(String, String)>,
    /// The commands that print the names of tests and run the tests they are given, when the repository names them.
    tests: Option<(String, String)>,
}

/// The folder as the operating system names it, past any link, since Claude Code matches its file rules against that name.
pub(crate) fn real(folder: &Path) -> PathBuf {
    folder
        .canonicalize()
        .unwrap_or_else(|_| folder.to_path_buf())
}

impl Commands {
    /// Writes the commands for an agent in `folder`: the tests and checks `after` names, and `line`, the setup line. A setting already there from an earlier agent is replaced.
    pub(crate) fn write(
        folder: &Path,
        after: Option<&AfterLanding>,
        line: &str,
    ) -> Result<Commands, Attempt> {
        let dir = real(folder).with_extension("commands");
        let _ = std::fs::remove_dir_all(&dir);
        let failed = |_| Attempt::Failed("its commands could not be written".to_string());
        std::fs::create_dir_all(&dir).map_err(failed)?;
        let mut commands = Commands {
            dir,
            listed: vec![],
            setup: None,
            checks: vec![],
            tests: None,
        };
        let write = |commands: &Commands, name: &str, text: &str| -> Result<String, Attempt> {
            let path = commands.dir.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{text}\n")).map_err(failed)?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                .map_err(failed)?;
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
        if !line.is_empty() {
            let path = write(&commands, "setup", line)?;
            commands
                .listed
                .push((path.clone(), "makes this folder ready again".to_string()));
            commands.setup = Some(path);
        }
        Ok(commands)
    }

    /// The command that runs the check named `name`.
    pub(crate) fn check(&self, name: &str) -> Option<&str> {
        self.checks
            .iter()
            .find(|(check, _)| check == name)
            .map(|(_, path)| path.as_str())
    }

    /// The command that makes the folder ready again.
    pub(crate) fn setup(&self) -> Option<&str> {
        self.setup.as_deref()
    }

    /// The commands that list the tests and run the tests named.
    pub(crate) fn tests(&self) -> Option<(&str, &str)> {
        self.tests
            .as_ref()
            .map(|(list, run)| (list.as_str(), run.as_str()))
    }

    /// The paragraph that tells an agent what it may run.
    pub(crate) fn told(&self) -> String {
        let mut told = "Besides the file tools in this folder and looking at git history with git log, git show, git diff, git status and git blame, these are the only commands you can run. Each is refused in any other form, so run each by itself, never joined to another command:\n".to_string();
        if self.listed.is_empty() {
            told.push_str("\n- none, since this repository names no tests in landfall.toml.\n");
        }
        for (command, does) in &self.listed {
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

/// The arguments that say what `agent` may run: its tools, the commands it may run, the commands always refused, and its settings with the sandbox.
pub(crate) fn args(agent: Agent, commands: Option<&Commands>) -> Vec<String> {
    let tools = match agent {
        Agent::Merge => "Bash,Read,Edit,Write,Glob,Grep",
        Agent::Fix => "Agent,Bash,Read,Edit,Write,Glob,Grep",
        Agent::Setup => "Bash,Read,Glob,Grep",
    };
    let mut allowed: Vec<String> = vec!["Read(./**)".to_string()];
    let history = ["git log", "git show", "git diff", "git status", "git blame"];
    match agent {
        Agent::Setup => {
            for command in [
                "git log",
                "git show",
                "git status",
                "ls",
                "which",
                "command -v",
            ] {
                allowed.push(format!("Bash({command} *)"));
            }
        }
        Agent::Merge | Agent::Fix => {
            allowed.extend(["Edit(./**)".to_string(), "Write(./**)".to_string()]);
            for command in history {
                allowed.push(format!("Bash({command} *)"));
            }
            if agent == Agent::Fix {
                allowed.extend([
                    "Bash(git add *)".to_string(),
                    "Bash(git commit *)".to_string(),
                    "Agent".to_string(),
                ]);
            }
            for (command, _) in commands.map_or(&[][..], |commands| &commands.listed) {
                let path = command.strip_suffix(" NAME...").unwrap_or(command);
                allowed.push(format!("Bash({path} *)"));
            }
        }
    }
    // Git writes a file anywhere with --output, and reads one from anywhere with --no-index.
    let refused = [
        "Bash(git push:*)",
        "Bash(git *--output*)",
        "Bash(git *--no-index*)",
    ];
    let mut settings = serde_json::json!({
        "sandbox": {
            "enabled": true,
            // A command the sandbox stops is not run again outside it, and no command runs just because it is sandboxed.
            "allowUnsandboxedCommands": false,
            "autoAllowBashIfSandboxed": false,
            // Tests may start a server of their own on this machine.
            "network": {"allowLocalBinding": true},
        }
    });
    // The setup line fetches what the build needs, as it does when Landfall runs it.
    if let Some(setup) = commands.and_then(Commands::setup) {
        settings["sandbox"]["excludedCommands"] = serde_json::json!([setup]);
    }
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
