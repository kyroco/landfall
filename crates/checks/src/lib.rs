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
        let (ran, printed) = command(files, agent, list, None, false)?;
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
    let (ran, printed) = command(files, agent, &run, Some(&check.0), true)?;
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
    // A failure from the wrong version of a tool looks like a real one unless the PATH and locale it ran with are shown.
    if !passed {
        printed_last = format!("{}\n{printed_last}", ran_with());
    }
    Ok(CheckRun {
        passed,
        inputs,
        printed_last,
    })
}

/// The PATH and locale a check runs with, which it takes from this process.
fn ran_with() -> String {
    let named = |name: &str| {
        std::env::var(name).map_or_else(
            |_| format!("{name} is not set"),
            |value| format!("{name}={value}"),
        )
    };
    format!(
        "This check ran with the helper's {}, {}, {}.",
        named("PATH"),
        named("LANG"),
        named("LC_ALL")
    )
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
) -> Result<(landfall_core::FolderRun, Vec<u8>), Fault> {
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
    // The command keeps its end of the pipe open until it is dropped, and the reader waits for that end.
    drop(sh);
    let printed = printed
        .join()
        .map_err(|_| Fault("could not catch what the command printed".into()))?;
    Ok((ran?, printed))
}
