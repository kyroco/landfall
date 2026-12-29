//! A server that goes on as the newer Landfall once one is installed: it sees
//! its own program replaced, by Homebrew, cargo or the install line, waits
//! until it has nothing in hand, and becomes the new program in the same
//! process with the same options, so whatever started it need not know.

use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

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

/// Watches `program` for as long as the server runs, and goes on as the one put in its place once `idle` says nothing is in hand.
pub fn follow(program: Option<Program>, idle: impl Fn() -> bool + Send + 'static, say: fn(&str)) {
    let Some(mut program) = program else { return };
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(EVERY);
            let Some(now) = file(&program.at).filter(|now| *now != program.was) else {
                continue;
            };
            let Some(new) = version(&program.at) else {
                continue;
            };
            let mine = env!("CARGO_PKG_VERSION");
            let found = Instant::now();
            if !idle() {
                say(&format!(
                    "Landfall {new} is installed; this server goes on as it once the work in hand is done."
                ));
                while !idle() && found.elapsed() < PATIENCE {
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
            say(&format!(
                "Landfall is updating itself from {mine} to {new}."
            ));
            // Returns only when it failed, and then the server goes on as it is.
            let failed = Command::new(&program.at)
                .args(std::env::args_os().skip(1))
                .exec();
            say(&format!(
                "Landfall could not start {new} ({failed}), so this server goes on as {mine}."
            ));
            program.was = now;
        }
    });
}
