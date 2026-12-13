//! Running a repository's checks on the agent's own machine. The repository
//! lists its checks in `landfall.toml`, each check is a command run with `sh` in
//! a folder, and the folder hands back what the command read. This part reaches
//! folders only through the `AgentFiles` point.

use std::collections::BTreeMap;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::Arc;

use landfall_core::{
    AgentFiles, AgentName, CheckName, CheckRun, CheckRunner, CommitId, Fault, Input,
};

/// The settings file, at the top of the repository.
pub const SETTINGS: &str = "landfall.toml";

/// How much of the end of what a check printed is kept.
const PRINTED_LAST: usize = 16 * 1024;

/// Runs checks in agents' folders: each agent's own folder, and at landing
/// the agent's landing folder, which holds the merge the server asks about.
pub struct FolderChecks {
    files: Arc<dyn AgentFiles>,
}

impl FolderChecks {
    /// Runs checks in the folders `files` gives.
    pub fn new(files: Arc<dyn AgentFiles>) -> Self {
        FolderChecks { files }
    }

    /// The agent's landing folder at `at`, given again only when it holds another commit.
    fn landing_at(
        &self,
        agent: &AgentName,
        at: &CommitId,
        pack: &[u8],
    ) -> Result<AgentName, Fault> {
        let landing = agent.landing();
        if self.files.handed_in(&landing).ok().as_ref() != Some(at) {
            self.files.give_with(&landing, at, pack)?;
        }
        Ok(landing)
    }
}

impl CheckRunner for FolderChecks {
    fn checks(&self, agent: &AgentName) -> Result<Vec<CheckName>, Fault> {
        names(&*self.files, agent)
    }

    fn run_in_folder(&self, agent: &AgentName, check: &CheckName) -> Result<CheckRun, Fault> {
        run(&*self.files, agent, check)
    }

    fn checks_on(
        &self,
        agent: &AgentName,
        at: &CommitId,
        pack: &[u8],
    ) -> Result<Vec<CheckName>, Fault> {
        let landing = self.landing_at(agent, at, pack)?;
        names(&*self.files, &landing)
    }

    fn run_on(
        &self,
        agent: &AgentName,
        check: &CheckName,
        at: &CommitId,
        pack: &[u8],
    ) -> Result<CheckRun, Fault> {
        let landing = self.landing_at(agent, at, pack)?;
        run(&*self.files, &landing, check)
    }
}

/// What `landfall.toml` says about checks.
#[derive(Default)]
struct Settings {
    /// Checks listed one by one: each name and its command.
    each: BTreeMap<String, String>,
    /// A command that prints check names one a line, and a command that runs one, given the name as `$1`.
    from: Option<(String, String)>,
}

fn settings(files: &dyn AgentFiles, agent: &AgentName) -> Result<Settings, Fault> {
    match files.read(agent, SETTINGS)? {
        Some(bytes) => parse(&bytes),
        None => Ok(Settings::default()),
    }
}

/// Says whether `bytes`, the content of a `landfall.toml`, can be read, and
/// when it cannot, which setting is wrong and what a right one looks like.
pub fn check_settings(bytes: &[u8]) -> Result<(), Fault> {
    parse(bytes).map(|_| ())
}

/// The line of `text` that byte `at` is on, counted from 1.
pub fn line_of(text: &str, at: usize) -> usize {
    text.get(..at)
        .map_or(1, |before| before.matches('\n').count() + 1)
}

fn parse(bytes: &[u8]) -> Result<Settings, Fault> {
    let text = std::str::from_utf8(bytes).map_err(|_| {
        Fault(format!(
            "{SETTINGS} should be text in UTF-8; save it as UTF-8"
        ))
    })?;
    // No message quotes the file, neither a name in it nor the parser's own words,
    // since a message can reach a log; each names the line instead.
    let at = |span: std::ops::Range<usize>| line_of(text, span.start);
    let table = toml::de::DeTable::parse(text).map_err(|e| {
        Fault(format!(
            "{SETTINGS} line {} is not a setting; a check is written under [checks] as name = \"a command\"",
            e.span().map_or(1, at)
        ))
    })?;
    let mut settings = Settings::default();
    for (key, value) in table.get_ref() {
        let line = at(key.span());
        match key.get_ref().as_ref() {
            "checks" => {
                let checks = value.get_ref().as_table().ok_or_else(|| {
                    wrong(
                        line,
                        "[checks]",
                        "a table of checks, each name = \"a command\"",
                    )
                })?;
                for (name, command) in checks {
                    let command = command.get_ref().as_str().ok_or_else(|| {
                        wrong(
                            at(name.span()),
                            "a check",
                            "name = \"a command\", such as test = \"cargo test\"",
                        )
                    })?;
                    settings
                        .each
                        .insert(name.get_ref().to_string(), command.to_string());
                }
            }
            "checks_from" => {
                let from = value.get_ref().as_table().ok_or_else(|| {
                    wrong(
                        line,
                        "[checks_from]",
                        "a table with list = \"a command\" and run = \"a command\"",
                    )
                })?;
                if let Some((other, _)) = from
                    .iter()
                    .find(|(key, _)| !matches!(key.get_ref().as_ref(), "list" | "run"))
                {
                    return Err(Fault(format!(
                        "{SETTINGS} line {} is not a setting of [checks_from]; it holds only list = \"a command\" and run = \"a command\"",
                        at(other.span())
                    )));
                }
                let command = |key: &str| {
                    from.get(key)
                        .and_then(|value| value.get_ref().as_str())
                        .map(str::to_string)
                        .ok_or_else(|| {
                            wrong(
                                line,
                                &format!("[checks_from] {key}"),
                                "a command in quotes; list prints one check name a line, and run gets the name as $1",
                            )
                        })
                };
                settings.from = Some((command("list")?, command("run")?));
            }
            // An unknown name is most often a misspelled one, which would quietly run no check.
            _ => {
                return Err(Fault(format!(
                    "{SETTINGS} line {line} is not a setting; the settings are [checks] and [checks_from]"
                )));
            }
        }
    }
    Ok(settings)
}

fn wrong(line: usize, setting: &str, right: &str) -> Fault {
    Fault(format!(
        "{SETTINGS} line {line}: {setting} should be {right}"
    ))
}

/// The names of the checks, those listed one by one first, then those the list command prints.
fn names(files: &dyn AgentFiles, agent: &AgentName) -> Result<Vec<CheckName>, Fault> {
    let settings = settings(files, agent)?;
    let mut names: Vec<CheckName> = settings
        .each
        .keys()
        .map(|name| CheckName(name.clone()))
        .collect();
    if let Some((list, _)) = &settings.from {
        let (ran, printed, _) = command(files, agent, list, None, false)?;
        if !ran.status.success() {
            return Err(Fault(format!(
                "the list command in {SETTINGS} failed ({}), so the checks are not known",
                ran.status
            )));
        }
        for line in String::from_utf8_lossy(&printed).lines() {
            let name = CheckName(line.trim().to_string());
            if !name.0.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
    }
    Ok(names)
}

/// Runs `check` in the folder and keeps the end of what it printed.
fn run(files: &dyn AgentFiles, agent: &AgentName, check: &CheckName) -> Result<CheckRun, Fault> {
    let settings = settings(files, agent)?;
    let run = match (settings.each.get(&check.0), &settings.from) {
        (Some(command), _) => command.clone(),
        (None, Some((_, run))) => run.clone(),
        (None, None) => {
            return Err(Fault(format!(
                "{SETTINGS} lists no check named {}",
                check.0
            )));
        }
    };
    let (ran, printed, folder) = command(files, agent, &run, Some(&check.0), true)?;
    let mut inputs = ran.inputs;
    // The settings file names the command, so a change to it must run the check again.
    if !inputs.iter().any(|input| input.path == SETTINGS) {
        inputs.push(Input {
            path: SETTINGS.to_string(),
            content: files.content(agent, SETTINGS)?,
            looked: false,
        });
    }
    let start = printed.len().saturating_sub(PRINTED_LAST);
    let mut printed_last = String::from_utf8_lossy(&printed[start..]).into_owned();
    let passed = ran.status.success();
    let called = programs(&run, &folder);
    // A failure from the wrong version of a tool looks like a real one unless the tool's path is shown.
    if !passed && !called.is_empty() {
        printed_last = format!(
            "This check ran these programs, found on the helper's PATH: {}.\n{printed_last}",
            called.join(", ")
        );
    }
    Ok(CheckRun {
        passed,
        inputs,
        printed_last,
    })
}

/// Words sh acts on itself, so no program on PATH runs for them; those in
/// the first group are followed by another command.
const LEADS_TO_A_COMMAND: [&str; 10] = [
    "if", "then", "else", "elif", "do", "while", "until", "!", "time", "exec",
];
const SH_ITSELF: [&str; 28] = [
    "cd", "echo", "printf", "export", "test", "[", "true", "false", "read", "set", "unset", "exit",
    "return", "eval", "shift", "trap", "wait", "pwd", "kill", "type", "command", "fi", "done",
    "for", "case", "esac", "local", ":",
];
/// Programs that run the command written after their own options.
const WRAPPERS: [&str; 7] = [
    "env", "nice", "nohup", "setpriv", "sudo", "stdbuf", "timeout",
];

/// The full path of each program `line` runs, as sh finds it on this
/// process's PATH, which the check inherits, from the check's `folder`.
fn programs(line: &str, folder: &std::path::Path) -> Vec<String> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let spaced: String = without_heredocs(line)
        .chars()
        .map(|c| if ";&|(){}`\n".contains(c) { ';' } else { c })
        .flat_map(|c| {
            if c == ';' {
                vec![' ', ';', ' ']
            } else {
                vec![c]
            }
        })
        .collect();
    let mut found: Vec<String> = vec![];
    let (mut at_command, mut wrapped) = (true, false);
    for word in spaced.split_whitespace() {
        if word == ";" {
            (at_command, wrapped) = (true, false);
            continue;
        }
        if !at_command {
            continue;
        }
        // A setting before a command, a command held in a variable, and a keyword are each followed by the command.
        if word.contains('=') || word.starts_with('$') || LEADS_TO_A_COMMAND.contains(&word) {
            continue;
        }
        // A wrapper's options and time limit come before the command it runs.
        if wrapped && word.starts_with(|c: char| c == '-' || c.is_ascii_digit()) {
            continue;
        }
        at_command = WRAPPERS.contains(&word);
        wrapped = at_command;
        // A path names a file of the repository or one the line chose itself, so there is nothing to look up.
        if SH_ITSELF.contains(&word) || word.contains('/') || word.starts_with(['"', '\'']) {
            continue;
        }
        // sh looks a relative PATH folder up from the folder the check runs in.
        let program = std::env::split_paths(&path)
            .map(|dir| folder.join(dir).join(word))
            .find(|at| is_program(at));
        if let Some(program) = program.map(|at| at.display().to_string())
            && !found.contains(&program)
        {
            found.push(program);
        }
    }
    found
}

/// `line` without the text of its here-documents, which sh feeds to a command and never runs.
fn without_heredocs(line: &str) -> String {
    let mut kept = String::new();
    let mut ends: Option<String> = None;
    for text in line.lines() {
        if let Some(end) = &ends {
            if text.trim() == end {
                ends = None;
            }
            continue;
        }
        kept.push_str(text);
        kept.push('\n');
        // A here-string (<<<) feeds one word and has no closing line.
        ends = text
            .split_once("<<")
            .filter(|(_, after)| !after.starts_with('<'))
            .and_then(|(_, after)| {
                let word = after.trim_start_matches('-').trim_start();
                let word: String = word
                    .chars()
                    .take_while(|c| !c.is_whitespace() && !";&|)".contains(*c))
                    .filter(|c| !"'\"\\".contains(*c))
                    .collect();
                (!word.is_empty()).then_some(word)
            });
    }
    kept
}

fn is_program(at: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(at).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// Runs `line` with `sh` in the folder, `name` as `$1`, and hands back the run
/// and what it printed: its output and errors together for a check, only its
/// output for a list.
fn command(
    files: &dyn AgentFiles,
    agent: &AgentName,
    line: &str,
    name: Option<&str>,
    errors_too: bool,
) -> Result<(landfall_core::FolderRun, Vec<u8>, std::path::PathBuf), Fault> {
    let piped = |e: std::io::Error| Fault(format!("could not catch what the command printed: {e}"));
    let (mut reader, writer) = std::io::pipe().map_err(piped)?;
    let mut sh = Command::new("sh");
    sh.arg("-c").arg(line).arg("landfall").args(name);
    sh.stdin(Stdio::null());
    if errors_too {
        sh.stderr(writer.try_clone().map_err(piped)?);
    } else {
        sh.stderr(Stdio::null());
    }
    sh.stdout(writer);
    // The pipe is read while the command runs, so a command that prints a lot never waits on it.
    let printed = std::thread::spawn(move || {
        let mut printed = Vec::new();
        let mut chunk = [0u8; 8192];
        while let Ok(read) = reader.read(&mut chunk) {
            if read == 0 {
                break;
            }
            printed.extend_from_slice(&chunk[..read]);
            if errors_too && printed.len() > 2 * PRINTED_LAST {
                printed.drain(..printed.len() - PRINTED_LAST);
            }
        }
        printed
    });
    let ran = files.run(agent, &mut sh);
    let folder = sh
        .get_current_dir()
        .map(|dir| dir.to_path_buf())
        .unwrap_or_default();
    // The command keeps its end of the pipe open until it is dropped, and the reader waits for that end.
    drop(sh);
    let printed = printed
        .join()
        .map_err(|_| Fault("could not catch what the command printed".into()))?;
    Ok((ran?, printed, folder))
}
