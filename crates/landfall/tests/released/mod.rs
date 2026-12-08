//! A released download made of the programs this test run built, laid out as
//! the release workflow lays it out, and the readme's install command run on it.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use sha2::{Digest, Sha256};

/// The name this machine has in the release's file names.
const MACHINE: &str = if cfg!(target_os = "linux") {
    "linux-x86_64"
} else {
    "mac-arm64"
};

/// Lays out a release in `folder`, and hands back its address as the install takes it.
pub fn release(folder: &Path) -> String {
    fs::create_dir_all(folder).unwrap();
    let mut sums = String::new();
    for (program, built) in [
        ("landfall", env!("CARGO_BIN_EXE_landfall")),
        ("landfall-server", env!("CARGO_BIN_EXE_landfall-server")),
    ] {
        let file = format!("{program}-{MACHINE}");
        let bytes = fs::read(built).unwrap();
        let sum: String = Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        sums.push_str(&format!("{sum}  {file}\n"));
        fs::write(folder.join(file), bytes).unwrap();
    }
    fs::write(folder.join("SHA256SUMS"), sums).unwrap();
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../install.sh"),
        folder.join("install.sh"),
    )
    .unwrap();
    format!("file://{}", folder.display())
}

/// A folder holding only the programs the install may use, so a test shows that
/// it needs no Rust and no git; `more` adds programs to it, such as a stand-in for Claude Code.
pub fn bare_path(folder: &Path, more: &[(&str, &Path)]) -> PathBuf {
    fs::create_dir_all(folder).unwrap();
    for tool in [
        "sh",
        "curl",
        "uname",
        "mktemp",
        "rm",
        "mkdir",
        "chmod",
        "mv",
        "grep",
        "cut",
        "cat",
        "sha256sum",
        "shasum",
        "kill",
        "fusermount3",
        "fusermount",
    ] {
        // Taken from the system's own folders, never from whatever this run's PATH puts first.
        let found = ["/usr/bin", "/bin", "/usr/sbin", "/sbin"]
            .iter()
            .map(|dir| Path::new(dir).join(tool))
            .find(|found| found.exists());
        if let Some(found) = found {
            std::os::unix::fs::symlink(found, folder.join(tool)).unwrap();
        }
    }
    for (name, program) in more {
        std::os::unix::fs::symlink(program, folder.join(name)).unwrap();
    }
    folder.to_path_buf()
}

/// Runs `command` as a person pastes it, with `home` as their home folder,
/// `path` as their PATH, the release at `download` in place of GitHub's, and
/// `settings` set as well, such as a shorter wait for a test.
pub fn paste(
    command: &str,
    home: &Path,
    path: &Path,
    download: &str,
    settings: &[(&str, &str)],
) -> Output {
    let command = command.replace(
        "https://github.com/kyroco/landfall/releases/latest/download",
        download,
    );
    Command::new("/bin/sh")
        .args(["-c", &command])
        .env_clear()
        .env("HOME", home)
        .env("PATH", path)
        .env("LANDFALL_DOWNLOAD", download)
        .env("LANDFALL_INSTALL_DIR", home.join("bin"))
        .envs(settings.iter().copied())
        .output()
        .unwrap()
}
