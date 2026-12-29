//! A server that goes on as the newer Landfall once one is installed, and with
//! its new settings once its owner saves some: it sees its own program, by
//! Homebrew, cargo or the install line, or its saved options replaced, waits
//! until it has nothing in hand, and starts again in the same process, so
//! whatever started it need not know.

use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::saved::Options;

/// How often the server looks whether its program was replaced.
const EVERY: Duration = Duration::from_secs(2);
/// How long the server waits for what it has in hand. A server never idle must still update, and what is cut short is picked up again, as after any restart.
const PATIENCE: Duration = Duration::from_secs(600);

/// Where typing or starting this program found it, with no link followed, since Homebrew's link stays while the folder it leads to goes with each version.
pub fn program() -> Option<PathBuf> {
    let typed = PathBuf::from(std::env::args_os().next()?);
    if typed.components().count() > 1 {
        return std::path::absolute(typed).ok();
    }
    // A shell can run a copy it remembers while another now comes first on PATH, so only the running file's own place counts.
    let me = std::env::current_exe().ok()?;
    let running = file(&me)?;
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|folder| folder.join(&typed))
        .find(|at| file(at) == Some(running))
        .or(Some(me))
}

/// Which file is at `at` now, through any link: a program put in its place is another file.
fn file(at: &Path) -> Option<(u64, u64, i64)> {
    let meta = std::fs::metadata(at).ok()?;
    Some((meta.dev(), meta.ino(), meta.mtime()))
}

/// The version the program at `at` prints, None when it cannot run, as one half written cannot.
fn version(at: &Path) -> Option<String> {
    let out = Command::new(at)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let said = String::from_utf8(out.stdout).ok()?;
    let version = said.trim().strip_prefix("landfall-server ")?;
    out.status.success().then(|| version.to_string())
}

/// The program this server runs, and which file it was when the server started.
pub struct Program {
    at: PathBuf,
    was: (u64, u64, i64),
}

impl Program {
    pub fn running() -> Option<Self> {
        let at = program()?;
        let was = file(&at)?;
        Some(Program { at, was })
    }
}

/// How the server starts again: as the program now at its place, given `args` after start, with the options now saved in `own`.
pub struct Again {
    program: Program,
    args: Vec<String>,
    own: PathBuf,
    /// The options this server runs with.
    pub options: Options,
    /// The branch it lands on, which may be one nobody chose.
    pub branch: String,
}

/// Names, for the server that starts again, the branch it landed on, so it need not ask a remote that is out of reach which one to use.
pub const LANDED_ON: &str = "LANDFALL_LANDED_ON";

impl Again {
    /// None when it cannot be told which program this server runs.
    pub fn new(
        program: Option<Program>,
        args: Vec<String>,
        own: PathBuf,
        options: Options,
        branch: String,
    ) -> Option<Self> {
        Some(Again {
            program: program?,
            args,
            own,
            options,
            branch,
        })
    }

    /// The options saved now, when they are not the ones this server runs with.
    fn saved(&self) -> Option<Options> {
        Options::read(&self.own)
            .ok()
            .flatten()
            .filter(|saved| *saved != self.options)
    }

    pub fn changed(&self) -> bool {
        self.saved().is_some()
    }

    /// Starts again in this very process, and returns only when that failed.
    pub fn go(&self) -> std::io::Error {
        Command::new(&self.program.at)
            .arg("start")
            .args(&self.args)
            .env(LANDED_ON, &self.branch)
            .exec()
    }
}

/// Whether a server that is `idle` or not goes on waiting before it starts again, having waited for `waited`.
fn waits(idle: bool, waited: Duration) -> bool {
    !idle && waited < PATIENCE
}

/// Watches for as long as the server runs, and starts it again once `idle` says nothing is in hand, as the program put in its place or with the options saved since.
pub fn follow(mut again: Again, idle: impl Fn() -> bool + Send + 'static, say: fn(&str)) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(EVERY);
            let now = file(&again.program.at).filter(|now| *now != again.program.was);
            let new = match now {
                Some(_) => match version(&again.program.at) {
                    Some(new) => Some(new),
                    None => continue,
                },
                None => None,
            };
            if new.is_none() && !again.changed() {
                continue;
            }
            let mine = env!("CARGO_PKG_VERSION");
            let found = Instant::now();
            if !idle() {
                say(&match &new {
                    Some(new) => format!(
                        "Landfall {new} is installed; this server goes on as it once the work in hand is done."
                    ),
                    None => "The settings of this server changed; it goes on with them once the work in hand is done.".to_string(),
                });
                while waits(idle(), found.elapsed()) {
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
            // The owner may have put the settings back meanwhile.
            if new.is_none() && !again.changed() {
                continue;
            }
            say(&match &new {
                Some(new) => format!("Landfall is updating itself from {mine} to {new}."),
                None => "Landfall starts again with its new settings.".to_string(),
            });
            // Returns only when it failed, and then the server goes on as it is.
            let failed = again.go();
            say(&match &new {
                Some(new) => format!(
                    "Landfall could not start {new} ({failed}), so this server goes on as {mine}."
                ),
                None => format!(
                    "Landfall could not start again ({failed}), so this server goes on with its old settings; stop it and start it to use the new ones."
                ),
            });
            if let Some(now) = now {
                again.program.was = now;
            }
            if let Some(saved) = again.saved() {
                again.options = saved;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::waits;
    use std::time::Duration;

    #[pluck_rust::checks(super::waits)]
    #[test]
    fn land_158_s1_a_server_never_idle_starts_again_after_ten_minutes() {
        for (idle, secs, still) in [
            (false, 0, true),
            (false, 599, true),
            (false, 600, false),
            (true, 0, false),
        ] {
            assert_eq!(waits(idle, Duration::from_secs(secs)), still, "{secs}s");
        }
    }
}
