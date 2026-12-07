//! The plain checkout a folder is served from, made with the git library so both
//! SHA-1 and SHA-256 repositories work.

use std::collections::BTreeSet;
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

/// Keeps `pack` in the bare repository at `copy`, made on first use, and points
/// its branch `branch`, which its HEAD names, at commit `at`, so a clone of it
/// starts there.
pub fn keep(copy: &Path, branch: &str, at: &CommitId, pack: &[u8]) -> Result<(), Fault> {
    use gix::refs::transaction::{Change, LogChange, RefEdit, RefLog};
    let repo = if copy.exists() {
        gix::open(copy).map_err(|e| failed("open the copy of the repository", e))?
    } else {
        // A commit id's length says which kind of repository the server holds.
        let hash = if at.0.len() == 64 {
            gix::hash::Kind::Sha256
        } else {
            gix::hash::Kind::Sha1
        };
        let options = gix::create::Options {
            object_hash: Some(hash),
            ..Default::default()
        };
        gix::ThreadSafeRepository::init(copy, gix::create::Kind::Bare, options)
            .map_err(|e| failed("make the copy of the repository", e))?
            .to_thread_local()
    };
    if !pack.is_empty() {
        let stop = AtomicBool::new(false);
        gix_pack::Bundle::write_to_directory(
            &mut &*pack,
            Some(&repo.objects.store_ref().path().join("pack")),
            &mut gix::progress::Discard,
            &stop,
            Some(&repo.objects),
            repo.object_hash(),
            Default::default(),
        )
        .map_err(|e| failed("take in the commits the server sent", e))?;
    }
    let commit =
        gix::ObjectId::from_hex(at.0.as_bytes()).map_err(|e| failed("read the commit id", e))?;
    repo.find_commit(commit)
        .map_err(|e| failed("find the commit the server sent", e))?;
    let name: gix::refs::FullName = format!("refs/heads/{branch}")
        .try_into()
        .map_err(|e| failed("read the branch name", e))?;
    let log = LogChange {
        mode: RefLog::AndReference,
        force_create_reflog: false,
        message: "landfall: the server sent it".into(),
    };
    let edits = vec![
        RefEdit {
            change: Change::Update {
                log: log.clone(),
                expected: PreviousValue::Any,
                new: gix::refs::Target::Object(commit),
            },
            name: name.clone(),
            deref: false,
        },
        RefEdit {
            change: Change::Update {
                log,
                expected: PreviousValue::Any,
                new: gix::refs::Target::Symbolic(name),
            },
            name: "HEAD".try_into().map_err(|e| failed("name HEAD", e))?,
            deref: false,
        },
    ];
    repo.edit_references(edits)
        .map_err(|e| failed("point the copy's branch at the commit", e))?;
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
    content_as(hash_of(checkout)?, checkout, path)
}

/// The kind of id the checkout's repository gives content, SHA-1 or SHA-256.
pub fn hash_of(checkout: &Path) -> Result<gix::hash::Kind, Fault> {
    Ok(gix::open(checkout)
        .map_err(|e| failed("open the folder's repository", e))?
        .object_hash())
}

/// `content`, with the kind of id already known, so the folder can name a path
/// in the middle of a run without opening the repository each time.
pub fn content_as(
    hash: gix::hash::Kind,
    checkout: &Path,
    path: &str,
) -> Result<Option<String>, Fault> {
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
        with_ignores(checkout, |first_ignored| {
            for entry in std::fs::read_dir(&real).map_err(|e| failed("list the folder", e))? {
                let entry = entry.map_err(|e| failed("list the folder", e))?;
                let name = entry.file_name().to_string_lossy().into_owned();
                // Git's own folder is never in a commit, so it is never in a listing the git part names.
                if path.is_empty() && name == ".git" {
                    continue;
                }
                // A name git ignores is not in any commit, so a fresh folder lists the folder without it.
                let inner = if path.is_empty() {
                    name.clone()
                } else {
                    format!("{path}/{name}")
                };
                if first_ignored(&inner)?.is_some() {
                    continue;
                }
                let folder = entry
                    .file_type()
                    .map_err(|e| failed("list the folder", e))?
                    .is_dir();
                names.push(if folder { format!("{name}/") } else { name });
            }
            Ok(())
        })?;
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

/// Which of `paths` git ignores in the checkout now, and the `.gitignore`
/// files whose rules decided it: one in each folder above the first part of
/// each path that git ignores.
pub fn ignored<'a>(
    checkout: &Path,
    paths: impl IntoIterator<Item = &'a String>,
) -> Result<(BTreeSet<String>, BTreeSet<String>), Fault> {
    with_ignores(checkout, |first_ignored| {
        let (mut ignored, mut rules) = (BTreeSet::new(), BTreeSet::new());
        for path in paths {
            if let Some(first) = first_ignored(path)? {
                rules.insert(".gitignore".to_string());
                let mut above = first.as_str();
                while let Some((folder, _)) = above.rsplit_once('/') {
                    rules.insert(format!("{folder}/.gitignore"));
                    above = folder;
                }
                ignored.insert(path.clone());
            }
        }
        Ok((ignored, rules))
    })
}

/// Runs `work` with a question it can ask of any path: the first part of it
/// that git ignores in the checkout now, or `None` when git does not ignore
/// it. The rules are read once, as git itself reads them, and a path git
/// tracks is never ignored, as in git.
fn with_ignores<T>(
    checkout: &Path,
    work: impl FnOnce(&mut dyn FnMut(&str) -> Result<Option<String>, Fault>) -> Result<T, Fault>,
) -> Result<T, Fault> {
    use gix::index::entry::Mode;
    let repo = gix::open(checkout).map_err(|e| failed("open the folder's repository", e))?;
    let index = repo
        .index_or_empty()
        .map_err(|e| failed("read the index", e))?;
    let mut stack = repo
        .excludes(
            &index,
            None,
            gix::worktree::stack::state::ignore::Source::WorktreeThenIdMappingIfNotSkipped,
        )
        .map_err(|e| failed("read the ignore rules", e))?;
    let mut first_ignored = |path: &str| -> Result<Option<String>, Fault> {
        // A tracked file, or a folder holding one, is never ignored, as in git.
        let folder = format!("{path}/");
        if path.is_empty()
            || index.entry_by_path(path.into()).is_some()
            || index
                .prefixed_entries(folder.as_str().into())
                .is_some_and(|e| !e.is_empty())
        {
            return Ok(None);
        }
        let mut excluded = |part: &str, mode: Mode| -> Result<bool, Fault> {
            Ok(stack
                .at_entry(part, Some(mode))
                .map_err(|e| failed("read the ignore rules", e))?
                .is_excluded())
        };
        let parts: Vec<&str> = path.split('/').collect();
        for end in 1..parts.len() {
            let folder = parts[..end].join("/");
            if excluded(&folder, Mode::DIR)? {
                return Ok(Some(folder));
            }
        }
        let modes = match std::fs::symlink_metadata(checkout.join(path)) {
            Ok(meta) if meta.is_dir() => vec![Mode::DIR],
            Ok(_) => vec![Mode::FILE],
            // A missing path is left out when git would ignore whatever the run makes there.
            Err(_) => vec![Mode::DIR, Mode::FILE],
        };
        for mode in modes {
            if excluded(path, mode)? {
                return Ok(Some(path.to_string()));
            }
        }
        Ok(None)
    };
    work(&mut first_ignored)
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
