//! What `landfall-server serve` and `landfall helper` say when they start
//! about the Landfall they are (ADR-0027): a newer release that is out, and
//! another copy of the same program that typing its name would run instead.
//! Both are notices only, and the program starts either way.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// Where the releases' tags are read, unless LANDFALL_RELEASES names another.
const RELEASES: &str = "https://github.com/kyroco/landfall.git";

/// The line that installs the newest release.
const INSTALL: &str =
    "curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh";

/// The longest a start waits to hear of the newest release, so a machine that cannot reach GitHub starts at once.
const ASK_WAIT: Duration = Duration::from_secs(3);

/// Says, each in one sentence on standard error, what `program` should know about itself before it starts.
pub fn at_start(program: &str) {
    if let Some(sentence) = hidden(program) {
        eprintln!("{sentence}");
    }
    if let Some(sentence) = newer(program) {
        eprintln!("{sentence}");
    }
}

fn version(text: &str) -> Option<(u64, u64, u64)> {
    let mut parts = text.split('.').map(|part| part.parse::<u64>().ok());
    let found = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(found)
}

fn newer(program: &str) -> Option<String> {
    let mine = env!("CARGO_PKG_VERSION");
    let releases = std::env::var("LANDFALL_RELEASES").unwrap_or_else(|_| RELEASES.to_string());
    let (send, told) = mpsc::channel();
    // Asked on its own thread, so a network that never answers costs the start no more than ASK_WAIT.
    std::thread::spawn(move || {
        let listed = Command::new("git")
            .args(["ls-remote", "--tags", "--refs", &releases])
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        let _ = send.send(listed);
    });
    let listed = told.recv_timeout(ASK_WAIT).ok()?.ok()?;
    if !listed.status.success() {
        return None;
    }
    let newest = String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter_map(|line| line.split_once("\trefs/tags/v"))
        .filter_map(|(_, tag)| version(tag).map(|parsed| (parsed, tag.to_string())))
        .max()?;
    (newest.0 > version(mine)?).then(|| {
        format!(
            "Landfall {} is out and this {program} is {mine}; to update, run: {INSTALL}",
            newest.1
        )
    })
}

fn hidden(program: &str) -> Option<String> {
    let mine = std::env::current_exe().ok()?.canonicalize().ok()?;
    let path = std::env::var_os("PATH")?;
    let mut first_other: Option<PathBuf> = None;
    for folder in std::env::split_paths(&path) {
        let found = folder.join(program);
        let Ok(real) = Path::new(&found).canonicalize() else {
            continue;
        };
        if real == mine {
            return first_other.map(|other| {
                format!(
                    "Typing {program} runs {}, not this one at {}; delete the other, or run the install again to replace it: {INSTALL}",
                    other.display(),
                    found.display()
                )
            });
        }
        if first_other.is_none() && real.is_file() {
            first_other = Some(found);
        }
    }
    None
}
