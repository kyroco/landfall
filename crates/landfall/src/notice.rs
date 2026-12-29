//! What `landfall-server start` and `landfall helper` say when they start
//! about the Landfall they are (ADR-0027): a newer release that is out, and
//! another copy of the same program that typing its name would run instead.
//! Both are notices only, and the program starts either way.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Where GitHub sends the newest published release's page, unless LANDFALL_RELEASES names another.
const RELEASES: &str = "https://github.com/kyroco/landfall/releases/latest";

/// The line that installs the newest release.
const INSTALL: &str =
    "curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh";

/// The command that updates a Landfall Homebrew installed, which the line above leaves alone.
const UPGRADE: &str = "brew upgrade landfall";

/// Says with `say`, each in one sentence, what `program` should know about itself before it starts.
pub fn at_start(program: &str, say: fn(&str)) {
    if let Some(sentence) = hidden(program) {
        say(&sentence);
    }
    if let Some(sentence) = newer(program) {
        say(&sentence);
    }
}

/// A version in the order releases come out: its three numbers, then a release candidate before the release with no suffix, then candidates by the number their suffix ends with.
fn version(text: &str) -> Option<(u64, u64, u64, bool, u64)> {
    let (numbers, suffix) = match text.split_once('-') {
        Some((numbers, suffix)) => (numbers, Some(suffix)),
        None => (text, None),
    };
    let mut parts = numbers.split('.').map(|part| part.parse::<u64>().ok());
    let (major, minor, patch) = (parts.next()??, parts.next()??, parts.next()??);
    if parts.next().is_some() {
        return None;
    }
    let (finished, nth) = match suffix {
        None => (true, 0),
        Some(suffix) => {
            let digits = suffix.trim_start_matches(|letter: char| !letter.is_ascii_digit());
            (false, digits.parse().unwrap_or(0))
        }
    };
    Some((major, minor, patch, finished, nth))
}

fn newer(program: &str) -> Option<String> {
    let mine = env!("CARGO_PKG_VERSION");
    let releases = std::env::var("LANDFALL_RELEASES").unwrap_or_else(|_| RELEASES.to_string());
    // A tag is pushed before its release is published, so the release page's own address names the newest one.
    let asked = Command::new("curl")
        .args([
            "-fsIL",
            "--max-time",
            "3",
            "-o",
            "/dev/null",
            "-w",
            "%{url_effective}",
        ])
        .arg(&releases)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !asked.status.success() {
        return None;
    }
    let page = String::from_utf8_lossy(&asked.stdout).into_owned();
    let newest = page.rsplit_once("/tag/v")?.1.trim();
    (version(newest)? > version(mine)?).then(|| {
        let update = if std::env::current_exe().is_ok_and(|at| homebrews(&at)) {
            UPGRADE
        } else {
            INSTALL
        };
        format!("Landfall {newest} is out and this {program} is {mine}; to update, run: {update}")
    })
}

/// Whether Homebrew installed the program at `at`.
fn homebrews(at: &Path) -> bool {
    at.canonicalize()
        .is_ok_and(|at| at.to_string_lossy().contains("/Cellar/landfall/"))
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
                // The install line leaves Homebrew's copy alone, so it cannot settle which one stays.
                let or = if homebrews(&mine) || homebrews(&other) {
                    String::new()
                } else {
                    format!(", or run the install again to replace it: {INSTALL}")
                };
                format!(
                    "Typing {program} runs {}, not this one at {}; delete the other{or}",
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
