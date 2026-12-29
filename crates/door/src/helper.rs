//! What the helper beside each agent needs whichever way it reaches the
//! remote: the socket the agent's commands talk to, and the note of the folder
//! it last gave.

use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use landfall_core::CommitId;

/// The folder the helper last gave the agent, and the commit it held then.
pub(crate) type Given = Mutex<Option<(PathBuf, CommitId)>>;

/// Opens the socket at `socket` that the agent's commands talk to, so a helper that
/// cannot serve never takes over from one that can. The error is one sentence for the agent.
pub fn listen(socket: &Path) -> Result<UnixListener, String> {
    if UnixStream::connect(socket).is_ok() {
        return Err(format!(
            "A helper already answers at {}; use it, or stop it and start this one again.",
            socket.display()
        ));
    }
    // A socket left by a helper that stopped answers nothing, so it is cleared.
    let _ = std::fs::remove_file(socket);
    socket
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| UnixListener::bind(socket))
        .map_err(|e| {
            format!(
                "The helper could not open its socket at {} ({e}); give --socket a path in a folder you can write to, then start the helper again.",
                socket.display()
            )
        })
}

/// Says so in one sentence when a program sits inside the folder, since the
/// folder cannot be taken down while one does.
pub(crate) fn in_use(given: &Given) -> Option<String> {
    let (folder, _) = lock(given).clone()?;
    // A program's working folder and open files are named by their real path, so the folder is matched by its real path too.
    let real = std::fs::canonicalize(&folder).unwrap_or_else(|_| folder.clone());
    let held = held_inside(&real);
    held.then(|| {
        format!(
            "Your folder {} is in use by a program inside it, such as a shell whose working folder is there, so it was kept as it is; leave the folder, for example with cd ~, then start work again.",
            folder.display()
        )
    })
}

/// Whether a program other than the helper has its working folder or an open file inside `real`, read from /proc.
#[cfg(target_os = "linux")]
fn held_inside(real: &Path) -> bool {
    let inside = |link: PathBuf| std::fs::read_link(link).is_ok_and(|to| to.starts_with(real));
    let Ok(programs) = std::fs::read_dir("/proc") else {
        return false;
    };
    programs.flatten().any(|program| {
        // Only numbered entries are programs, and the helper itself may have been started inside the folder but never needs to leave it.
        let number = program
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok());
        if number.is_none_or(|number: u32| number == std::process::id()) {
            return false;
        }
        let at = program.path();
        let open = std::fs::read_dir(at.join("fd"))
            .into_iter()
            .flatten()
            .flatten();
        inside(at.join("cwd")) || open.map(|file| file.path()).any(&inside)
    })
}

/// Whether a program other than the helper has its working folder inside `real`, as lsof lists them, since a Mac has no /proc.
#[cfg(not(target_os = "linux"))]
fn held_inside(real: &Path) -> bool {
    let Ok(listed) = std::process::Command::new("lsof")
        .args(["-a", "-d", "cwd", "-F", "pn"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
    else {
        return false;
    };
    let me = std::process::id().to_string();
    let mut program = String::new();
    String::from_utf8_lossy(&listed.stdout).lines().any(|line| {
        if let Some(number) = line.strip_prefix('p') {
            program = number.to_string();
            return false;
        }
        line.strip_prefix('n')
            .is_some_and(|path| program != me && Path::new(path).starts_with(real))
    })
}

/// The folder a helper last gave and its first commit, as kept at `at`, if any.
pub(crate) fn read_given(at: &Path) -> Option<(PathBuf, CommitId)> {
    let kept = std::fs::read_to_string(at).ok()?;
    let (commit, folder) = kept.trim_end().split_once('\n')?;
    Some((PathBuf::from(folder), CommitId(commit.to_string())))
}

pub(crate) fn write_given(at: &Path, folder: &Path, commit: &CommitId) {
    let kept = format!("{}\n{}\n", commit.0, folder.display());
    // Without the note a helper started again cannot hand this folder in, so the agent starts work again.
    if at
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| write_whole(at, kept.as_bytes()))
        .is_err()
    {
        eprintln!("landfall helper: could not note the folder it gave");
    }
}

/// Where the note of the hand-ins the server took to land later is kept, beside the note of the folder at `given_at`.
pub(crate) fn taken_at(given_at: &Path) -> PathBuf {
    PathBuf::from(format!("{}.taken", given_at.display()))
}

/// The folder's head and the hand-in for each hand-in the server took, as kept at `at`, oldest first.
pub(crate) fn read_taken(at: &Path) -> Vec<(CommitId, CommitId)> {
    std::fs::read_to_string(at)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let (head, hand_in) = line.split_once(' ')?;
            Some((CommitId(head.to_string()), CommitId(hand_in.to_string())))
        })
        .collect()
}

pub(crate) fn write_taken(at: &Path, taken: &[(CommitId, CommitId)]) {
    let kept: String = taken
        .iter()
        .map(|(head, hand_in)| format!("{} {}\n", head.0, hand_in.0))
        .collect();
    // Without the note a helper started again cannot say how that work ended, though the server still lands it.
    let wrote = if taken.is_empty() {
        std::fs::remove_file(at).or_else(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Ok(()),
            _ => Err(e),
        })
    } else {
        at.parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| write_whole(at, kept.as_bytes()))
    };
    if wrote.is_err() {
        eprintln!("landfall helper: could not note the work the server took");
    }
}

/// Where a note at `at` is written before it is moved into place. Its name starts as no agent's note does, so it is never another agent's note.
pub(crate) fn beside(at: &Path) -> PathBuf {
    let name = at
        .file_name()
        .map_or_else(Default::default, |name| name.to_string_lossy().into_owned());
    at.with_file_name(format!(".writing{name}"))
}

/// Writes `bytes` at `at` whole or not at all: beside it first, then moved into place, so a crash never leaves half a note (LAND-136).
fn write_whole(at: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let beside = beside(at);
    std::fs::write(&beside, bytes)?;
    std::fs::rename(&beside, at)
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // The folder kept here stays whole after a panic elsewhere, so keep using it.
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
