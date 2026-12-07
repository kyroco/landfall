// The git part on real SHA-1 and SHA-256 repositories, with no `git` program
// (LAND-3), and the lander running on it (LAND-6).

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use gix::hash::{Kind, ObjectId};
use gix::objs::tree::EntryKind;
use gix::refs::transaction::PreviousValue;
use landfall_core::stand_in::{
    StandInCopyOut, StandInNews, StandInResults, StandInRunner, StandInWork,
};
use landfall_core::{
    AgentFiles, AgentName, Answer, CommitId, Fault, Flow, Folder, GitWork, Merge, Move, Parts,
    Request,
};
use landfall_git::Git;

const LINES: &str = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";

/// A bare repository of `kind` at `path`, opened both through gix (to set up and
/// check) and as the git part.
fn repository(path: &Path, kind: Kind) -> (gix::Repository, Git) {
    gix::ThreadSafeRepository::init(
        path,
        gix::create::Kind::Bare,
        gix::create::Options {
            object_hash: Some(kind),
            ..Default::default()
        },
    )
    .unwrap();
    (gix::open(path).unwrap(), Git::open(path, "main").unwrap())
}

/// Writes a commit on `parent` that sets `files`. The same files on the same
/// parent give the same id in any repository, so the agent's repository and
/// the server's share their history.
fn commit(repo: &gix::Repository, parent: Option<&CommitId>, files: &[(&str, &str)]) -> CommitId {
    let parent = parent.map(|id| ObjectId::from_hex(id.0.as_bytes()).unwrap());
    let tree = match parent {
        Some(parent) => repo
            .find_commit(parent)
            .unwrap()
            .tree_id()
            .unwrap()
            .detach(),
        None => ObjectId::empty_tree(repo.object_hash()),
    };
    let mut editor = repo.edit_tree(tree).unwrap();
    for (path, content) in files {
        let blob = repo.write_blob(content.as_bytes()).unwrap();
        editor.upsert(*path, EntryKind::Blob, blob).unwrap();
    }
    let tree = editor.write().unwrap();
    let agent = gix::actor::Signature {
        name: "agent".into(),
        email: "agent@example.com".into(),
        time: gix::date::Time::new(1_796_650_000, 0),
    };
    let mut time = gix::date::parse::TimeBuf::default();
    let agent = agent.to_ref(&mut time);
    let id = repo
        .new_commit_as(agent, agent, "work", tree, parent)
        .unwrap()
        .id;
    CommitId(id.to_string())
}

fn set_main(repo: &gix::Repository, to: &CommitId) {
    let to = ObjectId::from_hex(to.0.as_bytes()).unwrap();
    repo.reference("refs/heads/main", to, PreviousValue::Any, "set main")
        .unwrap();
}

/// The content id of a `kind` whose bytes are `content`: the kind, then the id git gives those bytes.
fn content_id(repo: &gix::Repository, kind: &str, content: &str) -> Option<String> {
    let id = gix::objs::compute_hash(
        repo.object_hash(),
        gix::objs::Kind::Blob,
        content.as_bytes(),
    );
    Some(format!("{kind}:{}", id.unwrap()))
}

fn parents(repo: &gix::Repository, of: &CommitId) -> Vec<String> {
    let of = ObjectId::from_hex(of.0.as_bytes()).unwrap();
    repo.find_commit(of)
        .unwrap()
        .parent_ids()
        .map(|id| id.to_string())
        .collect()
}

#[test]
fn every_scenario_holds_on_sha1_and_sha256_with_no_git_program() {
    // Scenario 6: with no PATH, nothing here can start a `git` program. This is
    // the only test in this file, so no other test runs in this process.
    unsafe { std::env::set_var("PATH", "") };
    for kind in [Kind::Sha1, Kind::Sha256] {
        let folder =
            std::env::temp_dir().join(format!("landfall-git-{kind}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        takes_commits_in_and_leaves_the_shared_branch(&folder.join("one"), kind);
        merges_changes_to_different_files_and_lines(&folder.join("two"), kind);
        names_the_files_that_clash(&folder.join("three"), kind);
        moves_the_shared_branch_only_if_nobody_moved_it(&folder.join("four"), kind);
        gives_content_ids_with_no_checkout(&folder.join("five"), kind);
        lands_work_handed_in_as_a_pack(&folder.join("six"), kind);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}

/// Scenario 1.
fn takes_commits_in_and_leaves_the_shared_branch(folder: &Path, kind: Kind) {
    let (server, server_git) = repository(&folder.join("server"), kind);
    let (agent, agent_git) = repository(&folder.join("agent"), kind);
    let start = commit(&server, None, &[("a.txt", LINES)]);
    let newer = commit(&server, Some(&start), &[("b.txt", "b\n")]);
    set_main(&server, &newer);
    assert_eq!(commit(&agent, None, &[("a.txt", LINES)]), start);
    let first = commit(&agent, Some(&start), &[("c.txt", "c\n")]);
    let work = commit(&agent, Some(&first), &[("src/d.txt", "d\n")]);
    assert_eq!(work.0.len(), kind.len_in_hex());

    let pack = agent_git.pack(&work, Some(&start)).unwrap();
    server_git.take_in(&pack).unwrap();

    assert_eq!(server_git.tip().unwrap(), newer);
    assert_eq!(parents(&server, &work), vec![first.0.clone()]);
    assert_eq!(
        server_git.content(&work, "src/d.txt").unwrap(),
        content_id(&server, "file", "d\n")
    );
    assert_eq!(
        server_git.content(&first, "c.txt").unwrap(),
        content_id(&server, "file", "c\n")
    );
}

/// Scenario 2.
fn merges_changes_to_different_files_and_lines(folder: &Path, kind: Kind) {
    let (repo, git) = repository(folder, kind);
    let start = commit(&repo, None, &[("a.txt", LINES), ("b.txt", "b\n")]);
    let ours = commit(
        &repo,
        Some(&start),
        &[("a.txt", "ONE\n2\n3\n4\n5\n6\n7\n8\n9\n")],
    );
    let theirs = commit(
        &repo,
        Some(&start),
        &[
            ("a.txt", "1\n2\n3\n4\n5\n6\n7\n8\nNINE\n"),
            ("b.txt", "bee\n"),
        ],
    );

    let Merge::Merged(merged) = git.merge(&ours, &theirs).unwrap() else {
        panic!("the two pieces of work should merge");
    };

    let both = "ONE\n2\n3\n4\n5\n6\n7\n8\nNINE\n";
    assert_eq!(
        git.content(&merged, "a.txt").unwrap(),
        content_id(&repo, "file", both)
    );
    assert_eq!(
        git.content(&merged, "b.txt").unwrap(),
        content_id(&repo, "file", "bee\n")
    );
}

/// Scenario 3.
fn names_the_files_that_clash(folder: &Path, kind: Kind) {
    let (repo, git) = repository(folder, kind);
    let start = commit(&repo, None, &[("a.txt", LINES), ("b.txt", "b\n")]);
    set_main(&repo, &start);
    let ours = commit(
        &repo,
        Some(&start),
        &[("a.txt", "1\n2\nTHREE\n4\n5\n6\n7\n8\n9\n")],
    );
    let theirs = commit(
        &repo,
        Some(&start),
        &[
            ("a.txt", "1\n2\nthree\n4\n5\n6\n7\n8\n9\n"),
            ("b.txt", "bee\n"),
        ],
    );

    assert_eq!(
        git.merge(&ours, &theirs).unwrap(),
        Merge::Clash(vec!["a.txt".to_string()])
    );
    assert_eq!(git.tip().unwrap(), start);
}

/// Scenario 4.
fn moves_the_shared_branch_only_if_nobody_moved_it(folder: &Path, kind: Kind) {
    let (repo, git) = repository(folder, kind);
    let start = commit(&repo, None, &[("a.txt", LINES)]);
    set_main(&repo, &start);
    let work = commit(&repo, Some(&start), &[("b.txt", "b\n")]);
    let other = commit(&repo, Some(&start), &[("c.txt", "c\n")]);
    let Merge::Merged(landing) = git.merge(&start, &work).unwrap() else {
        panic!("the work should merge");
    };
    let Merge::Merged(late) = git.merge(&start, &other).unwrap() else {
        panic!("the other work should merge");
    };

    assert_eq!(git.move_shared(&start, &landing).unwrap(), Move::Moved);
    assert_eq!(git.tip().unwrap(), landing);
    assert_eq!(
        parents(&repo, &landing),
        vec![start.0.clone(), work.0.clone()]
    );

    assert_eq!(
        git.move_shared(&start, &late).unwrap(),
        Move::SomeoneMovedIt
    );
    assert_eq!(git.tip().unwrap(), landing);
}

/// Scenario 5.
fn gives_content_ids_with_no_checkout(folder: &Path, kind: Kind) {
    let (repo, git) = repository(folder, kind);
    let at = commit(
        &repo,
        None,
        &[
            ("README.md", "hello\n"),
            ("src/lib.rs", "one\n"),
            ("src/main.rs", "two\n"),
        ],
    );

    assert_eq!(
        git.content(&at, "src/lib.rs").unwrap(),
        content_id(&repo, "file", "one\n")
    );
    assert_eq!(git.content(&at, "src/gone.rs").unwrap(), None);
    assert_eq!(git.content(&at, "nowhere/at/all").unwrap(), None);
    assert_eq!(
        git.content(&at, "src").unwrap(),
        content_id(&repo, "folder", "lib.rs\nmain.rs")
    );
    assert_eq!(
        git.content(&at, "").unwrap(),
        content_id(&repo, "folder", "README.md\nsrc/")
    );

    // A folder's id follows the names in it, not the content of its files.
    let edited = commit(&repo, Some(&at), &[("src/lib.rs", "changed\n")]);
    assert_eq!(
        git.content(&edited, "src").unwrap(),
        git.content(&at, "src").unwrap()
    );
    let added = commit(&repo, Some(&at), &[("src/new.rs", "new\n")]);
    assert_ne!(
        git.content(&added, "src").unwrap(),
        git.content(&at, "src").unwrap()
    );
}

/// Each agent's folder is a repository of its own; this hands the flow the commit it holds.
#[derive(Default)]
struct AgentRepos {
    heads: Mutex<HashMap<AgentName, CommitId>>,
}

impl AgentFiles for AgentRepos {
    fn give(&self, agent: &AgentName, at: &CommitId) -> Result<Folder, Fault> {
        self.heads.lock().unwrap().insert(agent.clone(), at.clone());
        Ok(Folder(agent.0.clone()))
    }

    fn handed_in(&self, agent: &AgentName) -> Result<CommitId, Fault> {
        Ok(self.heads.lock().unwrap()[agent].clone())
    }

    fn content(&self, _agent: &AgentName, _path: &str) -> Result<Option<String>, Fault> {
        Err(Fault("no check runs in the folder here".to_string()))
    }
}

/// LAND-6: work handed in as a pack is taken in, merged, checked and landed,
/// and a clash with it names the files and the agent who landed first.
fn lands_work_handed_in_as_a_pack(folder: &Path, kind: Kind) {
    let (server, server_git) = repository(&folder.join("server"), kind);
    let start = commit(&server, None, &[("a.txt", LINES), ("b.txt", "b\n")]);
    set_main(&server, &start);
    let git: Arc<dyn GitWork> = Arc::new(server_git);
    let files = Arc::new(AgentRepos::default());
    let runner = Arc::new(StandInRunner::new(
        git.clone(),
        files.clone(),
        &["unit"],
        &["a.txt", "b.txt"],
    ));
    let flow = Flow::new(Parts {
        git: git.clone(),
        copy_out: Some(Arc::new(StandInCopyOut::default())),
        results: Arc::new(StandInResults::default()),
        files: files.clone(),
        runner: runner.clone(),
        news: Arc::new(StandInNews::default()),
        work: Arc::new(StandInWork::default()),
    })
    .unwrap();
    let (ada, bob) = (AgentName("ada".to_string()), AgentName("bob".to_string()));
    let hand_in = |agent: &AgentName, a_txt: &str| {
        let (repo, agent_git) = repository(&folder.join(&agent.0), kind);
        assert_eq!(
            commit(&repo, None, &[("a.txt", LINES), ("b.txt", "b\n")]),
            start
        );
        let work = commit(&repo, Some(&start), &[("a.txt", a_txt)]);
        files
            .heads
            .lock()
            .unwrap()
            .insert(agent.clone(), work.clone());
        (work.clone(), agent_git.pack(&work, Some(&start)).unwrap())
    };
    for agent in [&ada, &bob] {
        assert!(matches!(
            flow.handle(agent, Request::StartWork).unwrap().answer,
            Answer::Started { .. }
        ));
    }

    let (ada_work, pack) = hand_in(&ada, "1\nada\n3\n4\n5\n6\n7\n8\n9\n");
    let Answer::Landed { commit: landed, .. } =
        flow.handle(&ada, Request::Done(pack)).unwrap().answer
    else {
        panic!("ada's work did not land");
    };
    assert_eq!(git.tip().unwrap(), landed);
    assert_eq!(parents(&server, &landed), vec![start.0.clone(), ada_work.0]);
    assert_eq!(runner.runs().len(), 1);

    let (_, pack) = hand_in(&bob, "1\nbob\n3\n4\n5\n6\n7\n8\n9\n");
    assert_eq!(
        flow.handle(&bob, Request::Done(pack)).unwrap().answer,
        Answer::Clash {
            files: vec!["a.txt".to_string()],
            with: vec![ada],
        }
    );
    assert_eq!(git.tip().unwrap(), landed);
}
