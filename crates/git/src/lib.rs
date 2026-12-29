//! Landfall's git part. It fills the core's `GitWork` point with gitoxide, a git
//! library built into Landfall, so no `git` program is needed, and it works on
//! SHA-1 and SHA-256 repositories alike.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Mutex, MutexGuard};

use gix::bstr::ByteSlice;
use gix::hash::ObjectId;
use gix::merge::tree::TreatAsUnresolved;
use gix::refs::Target;
use gix::refs::transaction::{Change, LogChange, PreviousValue, RefEdit};
use gix_pack::data::output;
use landfall_core::{
    CommitId, Fault, GitWork, LandedWork, Merge, Move, Whose, combined_landing_message,
    landing_message,
};

/// Git notes Landfall writes live on their own ref, so they never mix with notes other tools keep.
const NOTES: &str = "refs/notes/landfall";

/// A git repository and the name of its shared branch.
pub struct Git {
    repo: gix::ThreadSafeRepository,
    shared: gix::refs::FullName,
    // gix's shared object store can miss an object it holds while another thread refreshes its list of packs (LAND-36), so one call reads it at a time.
    one_at_a_time: Mutex<()>,
}

impl Git {
    /// Opens the repository at `path`, whose shared branch is `shared` (such as `main`).
    pub fn open(path: &Path, shared: &str) -> Result<Self, Fault> {
        let repo = gix::open(path).map_err(fault("open the repository"))?;
        let shared: gix::refs::FullName = format!("refs/heads/{shared}")
            .try_into()
            .map_err(fault("read the shared branch's name"))?;
        // A merge reads `.gitattributes`, such as `CHANGELOG.md merge=union`, from what HEAD names, and a copy cloned from a person's clone names the branch they were on (LAND-132).
        let head = repo.head_name().map_err(fault("read HEAD"))?;
        if repo.is_bare() && head.as_ref() != Some(&shared) {
            repo.edit_reference(RefEdit {
                change: Change::Update {
                    log: LogChange::default(),
                    expected: PreviousValue::Any,
                    new: Target::Symbolic(shared.clone()),
                },
                name: "HEAD".try_into().map_err(fault("name HEAD"))?,
                deref: false,
            })
            .map_err(fault("point HEAD at the shared branch"))?;
        }
        Ok(Git {
            repo: repo.into_sync(),
            shared,
            one_at_a_time: Mutex::new(()),
        })
    }

    /// The repository that holds the folder `start`, found as git finds it
    /// from inside any of its folders.
    pub fn find(start: &Path) -> Result<Found, Fault> {
        let repo = gix::discover(start).map_err(fault("find a git repository here"))?;
        let branch = repo
            .head_name()
            .map_err(fault("read HEAD"))?
            .and_then(|name| {
                name.as_bstr()
                    .strip_prefix(b"refs/heads/")
                    .map(|short| short.to_str_lossy().into_owned())
            });
        Ok(Found {
            git_folder: repo.git_dir().to_path_buf(),
            work_folder: repo.workdir().map(Path::to_path_buf),
            branch,
        })
    }

    /// Makes a commit on top of `at` that puts `bytes` at `path` and changes nothing else, saying `message`, by `who`, a name and an email, or by Landfall. No branch moves.
    pub fn change_file(
        &self,
        at: &CommitId,
        path: &str,
        bytes: &[u8],
        message: &str,
        who: Option<(&str, &str)>,
    ) -> Result<CommitId, Fault> {
        let repo = self.repo();
        let at = id(&repo, at)?;
        let blob = repo
            .write_blob(bytes)
            .map_err(fault("write the file"))?
            .detach();
        let tree = repo
            .find_commit(at)
            .map_err(fault("find the commit"))?
            .tree()
            .map_err(fault("read the commit's files"))?;
        // A file that may be run stays one.
        let kind = tree
            .lookup_entry_by_path(path)
            .map_err(fault("find the path"))?
            .map(|entry| entry.mode().kind())
            .filter(|kind| *kind == gix::object::tree::EntryKind::BlobExecutable)
            .unwrap_or(gix::object::tree::EntryKind::Blob);
        let mut editor = tree.edit().map_err(fault("write the file"))?;
        editor
            .upsert(path, kind, blob)
            .map_err(fault("write the file"))?;
        let tree = editor.write().map_err(fault("write the file"))?.detach();
        let mut by = landfall();
        if let Some((name, email)) = who {
            (by.name, by.email) = (name.into(), email.into());
        }
        let mut time = gix::date::parse::TimeBuf::default();
        let by = by.to_ref(&mut time);
        let commit = repo
            .new_commit_as(by, by, message, tree, [at])
            .map_err(fault("write the commit"))?;
        Ok(CommitId(commit.id.to_string()))
    }

    fn repo(&self) -> Held<'_> {
        // A call that panicked left nothing half done in the lock, so keep using it.
        let turn = self
            .one_at_a_time
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut repo = self.repo.to_thread_local();
        // A merge reads the same files many times, so keep them in memory once read.
        repo.object_cache_size_if_unset(64 << 20);
        Held { repo, _turn: turn }
    }
}

/// The repository, held for one call while no other call reads it.
struct Held<'a> {
    repo: gix::Repository,
    _turn: MutexGuard<'a, ()>,
}

impl std::ops::Deref for Held<'_> {
    type Target = gix::Repository;
    fn deref(&self) -> &gix::Repository {
        &self.repo
    }
}

/// Where a repository found from a folder keeps its things.
pub struct Found {
    /// The folder git keeps the repository in, which `Git::open` opens.
    pub git_folder: PathBuf,
    /// The folder of files a person edits, or `None` for a bare repository.
    pub work_folder: Option<PathBuf>,
    /// The branch HEAD names, or `None` when HEAD names no branch.
    pub branch: Option<String>,
}

impl GitWork for Git {
    fn tip(&self) -> Result<CommitId, Fault> {
        let repo = self.repo();
        let tip = repo
            .find_reference(&self.shared)
            .map_err(fault("find the shared branch"))?
            .into_fully_peeled_id()
            .map_err(fault("read the shared branch"))?;
        Ok(CommitId(tip.to_string()))
    }

    fn merge(&self, onto: &CommitId, work: &CommitId, whose: &Whose) -> Result<Merge, Fault> {
        let repo = self.repo();
        let (onto, work) = (id(&repo, onto)?, id(&repo, work)?);
        let options = repo
            .tree_merge_options()
            .map_err(fault("read the merge settings"))?;
        let mut outcome = repo
            .merge_commits(onto, work, Default::default(), options.into())
            .map_err(fault("merge the work"))?;
        let unresolved = TreatAsUnresolved::git();
        if outcome.tree_merge.has_unresolved_conflicts(unresolved) {
            let mut files: Vec<String> = outcome
                .tree_merge
                .conflicts
                .iter()
                .filter(|conflict| conflict.is_unresolved(unresolved))
                .flat_map(|conflict| [conflict.ours.location(), conflict.theirs.location()])
                .map(|path| path.to_str_lossy().into_owned())
                .collect();
            files.sort();
            files.dedup();
            return Ok(Merge::Clash(files));
        }
        let tree = outcome
            .tree_merge
            .tree
            .write()
            .map_err(fault("write the merged files"))?;
        // The next agent reads what landed and why from git alone, so the work's own subjects go in the message.
        let message = match whose {
            Whose::Combined => {
                let commit = repo
                    .find_commit(work)
                    .map_err(fault("find the work's commit"))?;
                let message = commit
                    .message_raw()
                    .map_err(fault("read the work's commit"))?
                    .to_str_lossy();
                combined_landing_message(&message, &CommitId(work.to_string()))
            }
            Whose::Agent(agent) => {
                let new_commits = repo
                    .rev_walk([work])
                    .with_hidden([onto])
                    .all()
                    .map_err(fault("list the work's commits"))?;
                let mut subjects = vec![];
                for info in new_commits {
                    let info = info.map_err(fault("list the work's commits"))?;
                    // A merge's subject says how work was joined, not what it did, so it is left out.
                    if info.parent_ids().count() > 1 {
                        continue;
                    }
                    let summary = repo
                        .find_commit(info.id)
                        .map_err(fault("find the work's commit"))?
                        .message()
                        .map_err(fault("read the work's commit"))?
                        .summary()
                        .to_string();
                    subjects.push(summary);
                }
                subjects.reverse();
                landing_message(
                    &[LandedWork {
                        agent: agent.clone(),
                        work: CommitId(work.to_string()),
                        subjects,
                    }],
                    None,
                )
            }
        };
        let mut time = gix::date::parse::TimeBuf::default();
        let landfall = landfall();
        let landfall = landfall.to_ref(&mut time);
        let merged = repo
            .new_commit_as(landfall, landfall, message, tree, [onto, work])
            .map_err(fault("write the merge commit"))?;
        Ok(Merge::Merged(CommitId(merged.id.to_string())))
    }

    fn holds(&self, newer: &CommitId, older: &CommitId) -> Result<bool, Fault> {
        let repo = self.repo();
        within(&repo, id(&repo, newer)?, id(&repo, older)?)
    }

    fn content(&self, at: &CommitId, path: &str) -> Result<Option<String>, Fault> {
        let repo = self.repo();
        let tree = repo
            .find_commit(id(&repo, at)?)
            .map_err(fault("find the commit"))?
            .tree()
            .map_err(fault("read the commit's files"))?;
        let entry = if path.is_empty() {
            None
        } else {
            match tree
                .lookup_entry_by_path(path)
                .map_err(fault("find the path"))?
            {
                Some(entry) => Some(entry),
                None => return Ok(None),
            }
        };
        let folder = match entry {
            Some(entry) if !entry.mode().is_tree() => {
                let kind = if entry.mode().is_link() {
                    "link"
                } else {
                    "file"
                };
                return Ok(Some(format!("{kind}:{}", entry.object_id())));
            }
            Some(entry) => entry
                .object()
                .map_err(fault("read the folder"))?
                .into_tree(),
            None => tree,
        };
        Ok(Some(format!("folder:{}", listing_id(&folder)?)))
    }

    fn read(&self, at: &CommitId, path: &str) -> Result<Option<Vec<u8>>, Fault> {
        let repo = self.repo();
        let tree = repo
            .find_commit(id(&repo, at)?)
            .map_err(fault("find the commit"))?
            .tree()
            .map_err(fault("read the commit's files"))?;
        match tree
            .lookup_entry_by_path(path)
            .map_err(fault("find the path"))?
        {
            Some(entry) if entry.mode().is_blob() => Ok(Some(
                entry
                    .object()
                    .map_err(fault("read the file"))?
                    .detach()
                    .data,
            )),
            _ => Ok(None),
        }
    }

    fn move_shared(&self, from: &CommitId, to: &CommitId) -> Result<Move, Fault> {
        let repo = self.repo();
        let (from, to) = (id(&repo, from)?, id(&repo, to)?);
        let edit = RefEdit {
            change: Change::Update {
                log: LogChange::default(),
                expected: PreviousValue::MustExistAndMatch(Target::Object(from)),
                new: Target::Object(to),
            },
            name: self.shared.clone(),
            deref: false,
        };
        let mut time = gix::date::parse::TimeBuf::default();
        let landfall = landfall();
        match repo.edit_references_as([edit], Some(landfall.to_ref(&mut time))) {
            Ok(_) => Ok(Move::Moved),
            // The edit is refused when the branch no longer points at `from`; anything else is a real fault.
            Err(refused) => match repo
                .find_reference(&self.shared)
                .map_err(fault("find the shared branch"))?
                .into_fully_peeled_id()
                .map_err(fault("read the shared branch"))?
                .detach()
            {
                tip if tip != from => Ok(Move::SomeoneMovedIt),
                _ => Err(fault("move the shared branch")(refused)),
            },
        }
    }

    fn take_in(&self, pack: &[u8]) -> Result<(), Fault> {
        let repo = self.repo();
        let interrupt = AtomicBool::new(false);
        gix_pack::Bundle::write_to_directory(
            &mut &*pack,
            Some(&repo.objects.store_ref().path().join("pack")),
            &mut gix::progress::Discard,
            &interrupt,
            Some(&repo.objects),
            repo.object_hash(),
            Default::default(),
        )
        .map_err(fault("take in the agent's commits"))?;
        Ok(())
    }

    fn pack(&self, work: &CommitId, since: Option<&CommitId>) -> Result<Vec<u8>, Fault> {
        let repo = self.repo();
        let hidden = match since {
            Some(since) => vec![id(&repo, since)?],
            None => vec![],
        };
        let new_commits: Vec<ObjectId> = repo
            .rev_walk([id(&repo, work)?])
            .with_hidden(hidden)
            .all()
            .map_err(fault("list the new commits"))?
            .map(|info| info.map(|info| info.id))
            .collect::<Result<_, _>>()
            .map_err(fault("list the new commits"))?;
        let mut objects = repo.objects.clone().into_inner();
        // Making a pack keeps the place of each object, so the packs holding them must stay open.
        objects.prevent_pack_unload();
        let interrupt = AtomicBool::new(false);
        let (counts, _) = output::count::objects_unthreaded(
            &objects,
            &mut new_commits.into_iter().map(Ok),
            &gix::progress::Discard,
            &interrupt,
            output::count::objects::ObjectExpansion::TreeAdditionsComparedToAncestor,
        )
        .map_err(fault("find what the new commits add"))?;
        let total = counts.len() as u32;
        let entries = output::entry::iter_from_counts(
            counts,
            objects,
            Box::new(gix::progress::Discard),
            output::entry::iter_from_counts::Options {
                thread_limit: Some(1),
                ..Default::default()
            },
        )
        .map_err(fault("make the pack"))?;
        let mut writer = output::bytes::FromEntriesIter::new(
            gix::parallel::InOrderIter::from(entries),
            Vec::new(),
            total,
            gix_pack::data::Version::V2,
            repo.object_hash(),
        );
        for written in &mut writer {
            written.map_err(fault("write the pack"))?;
        }
        Ok(writer.into_write())
    }

    fn note(&self, at: &CommitId, text: &str) -> Result<(), Fault> {
        // Reading and moving the notes ref under one hold keeps two notes from overwriting each other.
        let repo = self.repo();
        let at = id(&repo, at)?;
        let previous = notes_tip(&repo)?;
        let blob = repo
            .write_blob(text)
            .map_err(fault("write the note"))?
            .detach();
        let mut editor = match previous {
            Some(previous) => repo
                .find_commit(previous)
                .map_err(fault("write the note"))?
                .tree()
                .map_err(fault("write the note"))?
                .edit()
                .map_err(fault("write the note"))?,
            // The first note starts from an empty tree, since the notes ref does not exist yet.
            None => repo.empty_tree().edit().map_err(fault("write the note"))?,
        };
        editor
            .upsert(at.to_string(), gix::object::tree::EntryKind::Blob, blob)
            .map_err(fault("write the note"))?;
        let tree = editor.write().map_err(fault("write the note"))?.detach();
        let mut time = gix::date::parse::TimeBuf::default();
        let landfall = landfall();
        let landfall = landfall.to_ref(&mut time);
        let parents: Vec<ObjectId> = previous.into_iter().collect();
        let commit = repo
            .new_commit_as(
                landfall,
                landfall,
                "Notes added by Landfall\n",
                tree,
                parents,
            )
            .map_err(fault("write the note"))?;
        move_notes(&repo, previous, commit.id)
    }

    fn take_notes(&self, theirs: &CommitId) -> Result<(), Fault> {
        // Under one hold, as a note is written, so a note written meanwhile is not lost.
        let repo = self.repo();
        let theirs = id(&repo, theirs)?;
        let Some(ours) = notes_tip(&repo)? else {
            return move_notes(&repo, None, theirs);
        };
        if within(&repo, ours, theirs)? {
            return Ok(());
        }
        if within(&repo, theirs, ours)? {
            return move_notes(&repo, Some(ours), theirs);
        }
        let tree_of = |commit: ObjectId| {
            repo.find_commit(commit)
                .and_then(|commit| commit.tree())
                .map_err(fault("read the notes"))
        };
        let mut editor = tree_of(ours)?.edit().map_err(fault("merge the notes"))?;
        let own = tree_of(ours)?;
        for entry in tree_of(theirs)?.iter() {
            let entry = entry.map_err(fault("read the notes"))?;
            let name = entry.filename().to_string();
            // Where both have a note on one commit, the server's own is the newer.
            if entry.mode().is_blob() && own.find_entry(name.as_str()).is_none() {
                editor
                    .upsert(name, gix::object::tree::EntryKind::Blob, entry.oid())
                    .map_err(fault("merge the notes"))?;
            }
        }
        let tree = editor.write().map_err(fault("merge the notes"))?.detach();
        let mut time = gix::date::parse::TimeBuf::default();
        let landfall = landfall();
        let landfall = landfall.to_ref(&mut time);
        let commit = repo
            .new_commit_as(
                landfall,
                landfall,
                "Notes merged by Landfall\n",
                tree,
                [ours, theirs],
            )
            .map_err(fault("merge the notes"))?;
        move_notes(&repo, Some(ours), commit.id)
    }

    fn notes(&self) -> Result<Option<CommitId>, Fault> {
        let repo = self.repo();
        Ok(notes_tip(&repo)?.map(|tip| CommitId(tip.to_string())))
    }

    fn tags(&self) -> Result<Vec<(String, CommitId)>, Fault> {
        let repo = self.repo();
        let refs = repo.references().map_err(fault("read the tags"))?;
        let mut tags = Vec::new();
        for tag in refs.tags().map_err(fault("read the tags"))? {
            let Ok(mut tag) = tag else {
                continue;
            };
            let name = tag.name().shorten().to_string();
            // A tag of something that is not a commit names nothing a folder can be at.
            let Ok(commit) = tag.peel_to_commit() else {
                continue;
            };
            tags.push((name, CommitId(commit.id.to_string())));
        }
        Ok(tags)
    }

    fn noted(&self) -> Result<Vec<(CommitId, String)>, Fault> {
        let repo = self.repo();
        let Some(tip) = notes_tip(&repo)? else {
            return Ok(Vec::new());
        };
        let tree = repo
            .find_commit(tip)
            .map_err(fault("read the notes"))?
            .tree()
            .map_err(fault("read the notes"))?;
        let mut noted = Vec::new();
        for entry in tree.iter() {
            let entry = entry.map_err(fault("read the notes"))?;
            // Each note is a file named by the commit it is on.
            if !entry.mode().is_blob() {
                continue;
            }
            let text = entry.object().map_err(fault("read a note"))?;
            noted.push((
                CommitId(entry.filename().to_string()),
                String::from_utf8_lossy(&text.data).into_owned(),
            ));
        }
        Ok(noted)
    }
}

/// Whether `newer` holds `older`, reached through any parent.
fn within(repo: &gix::Repository, newer: ObjectId, older: ObjectId) -> Result<bool, Fault> {
    // A rev walk starts from `newer` and yields it first, so a commit holds itself.
    for found in repo
        .rev_walk([newer])
        .all()
        .map_err(fault("walk the history"))?
    {
        if found.map_err(fault("walk the history"))?.id == older {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Moves Landfall's notes ref from `previous` to `new`, only if it still points at `previous`.
fn move_notes(
    repo: &gix::Repository,
    previous: Option<ObjectId>,
    new: ObjectId,
) -> Result<(), Fault> {
    let expected = match previous {
        Some(previous) => PreviousValue::MustExistAndMatch(Target::Object(previous)),
        None => PreviousValue::MustNotExist,
    };
    let name: gix::refs::FullName = NOTES.try_into().map_err(fault("read the notes name"))?;
    let edit = RefEdit {
        change: Change::Update {
            log: LogChange::default(),
            expected,
            new: Target::Object(new),
        },
        name,
        deref: false,
    };
    let mut time = gix::date::parse::TimeBuf::default();
    let landfall = landfall();
    let landfall = landfall.to_ref(&mut time);
    repo.edit_references_as([edit], Some(landfall))
        .map_err(fault("write the note"))?;
    Ok(())
}

/// The commit Landfall's notes ref points to, read by one name so every call finds the same newest notes.
fn notes_tip(repo: &gix::Repository) -> Result<Option<ObjectId>, Fault> {
    match repo
        .try_find_reference(NOTES)
        .map_err(fault("find the notes"))?
    {
        Some(reference) => {
            let tip = reference
                .into_fully_peeled_id()
                .map_err(fault("read the notes"))?;
            Ok(Some(tip.detach()))
        }
        None => Ok(None),
    }
}

/// The id of a folder's listing: the id git would give a file holding the
/// folder's names, one a line, sorted, with a slash after each folder. It
/// changes when a name in the folder does, and not when a file's content does.
fn listing_id(folder: &gix::Tree<'_>) -> Result<ObjectId, Fault> {
    let mut names: Vec<String> = folder
        .iter()
        .map(|entry| {
            entry.map(|entry| {
                let slash = if entry.mode().is_tree() { "/" } else { "" };
                format!("{}{slash}", entry.filename().to_str_lossy())
            })
        })
        .collect::<Result<_, _>>()
        .map_err(fault("read the folder"))?;
    names.sort();
    gix::objs::compute_hash(
        folder.repo().object_hash(),
        gix::objs::Kind::Blob,
        names.join("\n").as_bytes(),
    )
    .map_err(fault("name the folder's listing"))
}

fn id(repo: &gix::Repository, commit: &CommitId) -> Result<ObjectId, Fault> {
    let id = ObjectId::from_hex(commit.0.as_bytes()).map_err(fault("read a commit id"))?;
    if id.kind() != repo.object_hash() {
        return Err(Fault(format!(
            "commit id {} is not a {} id",
            commit.0,
            repo.object_hash()
        )));
    }
    Ok(id)
}

/// Who Landfall's merge commits are made by.
fn landfall() -> gix::actor::Signature {
    gix::actor::Signature {
        name: "Landfall".into(),
        email: "landfall@localhost".into(),
        time: gix::date::Time::now_local_or_utc(),
    }
}

/// Turns a library error into a fault that says what Landfall was doing.
fn fault<E: std::fmt::Display>(doing: &'static str) -> impl Fn(E) -> Fault {
    move |error| Fault(format!("could not {doing}: {error}"))
}
