//! The plain checkout a folder is served from, made with the git library so both
//! SHA-1 and SHA-256 repositories work.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use gix::refs::transaction::PreviousValue;
use landfall_core::{CommitId, Fault};

/// Clones `source` into `into`, takes in `pack` when there is one, and checks
/// out commit `at` on the branch the clone starts on, so the agent works on
/// that branch as it always would.
pub fn clone_at(
    source: &str,
    into: &Path,
    at: &CommitId,
    pack: Option<&[u8]>,
) -> Result<(), Fault> {
    let stop = AtomicBool::new(false);
    let mut clone = gix::prepare_clone(source, into).map_err(|e| failed("prepare the clone", e))?;
    let (mut checkout, _) = clone
        .fetch_then_checkout(gix::progress::Discard, &stop)
        .map_err(|e| failed("fetch", e))?;
    let repo = checkout.repo();
    if let Some(pack) = pack {
        gix_pack::Bundle::write_to_directory(
            &mut &*pack,
            Some(&repo.objects.store_ref().path().join("pack")),
            &mut gix::progress::Discard,
            &stop,
            Some(&repo.objects),
            repo.object_hash(),
            Default::default(),
        )
        .map_err(|e| failed("take in the commits the clone lacks", e))?;
    }
    let commit =
        gix::ObjectId::from_hex(at.0.as_bytes()).map_err(|e| failed("read the commit id", e))?;
    repo.find_commit(commit)
        .map_err(|e| failed("find the commit", e))?;
    let head = repo.head_name().map_err(|e| failed("read HEAD", e))?;
    match head {
        // The branch HEAD names is pointed at the commit, so the checkout below writes exactly that commit's files.
        Some(branch) => {
            repo.reference(branch, commit, PreviousValue::Any, "landfall: start work")
                .map_err(|e| failed("point the branch at the commit", e))?;
        }
        None => {
            return Err(Fault(
                "the repository's HEAD names no branch, so there is nothing to work on".into(),
            ));
        }
    }
    let (repo, _) = checkout
        .main_worktree(gix::progress::Discard, &stop)
        .map_err(|e| failed("check out the files", e))?;
    // A submodule's files are not checked out, so the folder would not hold what git holds there.
    let index = repo.index().map_err(|e| failed("read the index", e))?;
    if index
        .entries()
        .iter()
        .any(|entry| entry.mode == gix::index::entry::Mode::COMMIT)
    {
        return Err(Fault(
            "the repository has submodules, and an agent's folder does not serve them".into(),
        ));
    }
    Ok(())
}

/// The commit the checkout's HEAD points at now.
pub fn head(checkout: &Path) -> Result<CommitId, Fault> {
    let repo = gix::open(checkout).map_err(|e| failed("open the folder's repository", e))?;
    let id = repo.head_id().map_err(|e| failed("read HEAD", e))?;
    Ok(CommitId(id.to_string()))
}

/// The bytes of the file at `path` in the checkout now, or `None` when no file is there.
pub fn read(checkout: &Path, path: &str) -> Result<Option<Vec<u8>>, Fault> {
    inside(path)?;
    match std::fs::read(checkout.join(path)) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(failed("read the file", e)),
    }
}

/// The id of what is at `path` in the checkout now, named as the git part names
/// content: its kind, then for a file or link the id git would give its bytes,
/// and for a folder the id of its listing, its names sorted one a line with a
/// slash after each folder. `None` when nothing is there.
pub fn content(checkout: &Path, path: &str) -> Result<Option<String>, Fault> {
    let hash = gix::open(checkout)
        .map_err(|e| failed("open the folder's repository", e))?
        .object_hash();
    inside(path)?;
    let real = checkout.join(path);
    let meta = match std::fs::symlink_metadata(&real) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(failed("read the path", e)),
    };
    let (kind, bytes) = if meta.file_type().is_symlink() {
        use std::os::unix::ffi::OsStrExt;
        let target = std::fs::read_link(&real).map_err(|e| failed("read the link", e))?;
        ("link", target.as_os_str().as_bytes().to_vec())
    } else if meta.is_dir() {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(&real).map_err(|e| failed("list the folder", e))? {
            let entry = entry.map_err(|e| failed("list the folder", e))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            // Git's own folder is never in a commit, so it is never in a listing the git part names.
            if path.is_empty() && name == ".git" {
                continue;
            }
            let folder = entry
                .file_type()
                .map_err(|e| failed("list the folder", e))?
                .is_dir();
            names.push(if folder { format!("{name}/") } else { name });
        }
        names.sort();
        ("folder", names.join("\n").into_bytes())
    } else if meta.is_file() {
        let bytes = std::fs::read(&real).map_err(|e| failed("read the file", e))?;
        ("file", bytes)
    } else {
        // A pipe, socket or device has no bytes git could hold, and reading a pipe can wait for ever.
        ("other", Vec::new())
    };
    let id = gix::objs::compute_hash(hash, gix::objs::Kind::Blob, &bytes)
        .map_err(|e| failed("name the content", e))?;
    Ok(Some(format!("{kind}:{id}")))
}

fn inside(path: &str) -> Result<(), Fault> {
    // Every path the notes hold is a plain path inside the folder, so anything else cannot name a read.
    if !Path::new(path)
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return Err(Fault(format!("{path:?} is not a path inside the folder")));
    }
    Ok(())
}

fn failed(what: &str, error: impl std::fmt::Display) -> Fault {
    Fault(format!("could not {what}: {error}"))
}
