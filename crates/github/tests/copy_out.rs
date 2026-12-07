// Each landing is copied out to GitHub, on real SHA-1 and SHA-256 repositories,
// with a stand-in for GitHub that speaks git's push over HTTP (LAND-7).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gix::hash::{Kind, ObjectId};
use gix::objs::tree::EntryKind;
use gix::refs::transaction::PreviousValue;
use landfall_core::stand_in::{StandInNews, StandInResults, StandInRunner, StandInWork};
use landfall_core::{
    AgentFiles, AgentName, Answer, CommitId, CopyOut, CopyState, Fault, Flow, Folder, GitWork,
    Move, Parts, Request,
};
use landfall_git::Git;
use landfall_github::{GitHub, Settings};

const RETRY: Duration = Duration::from_millis(50);

#[test]
fn every_scenario_holds_on_sha1_and_sha256() {
    for kind in [Kind::Sha1, Kind::Sha256] {
        let folder =
            std::env::temp_dir().join(format!("landfall-github-{kind}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        landed_work_is_the_head_on_github(&folder.join("one"), kind);
        a_branch_github_lacks_is_made(&folder.join("one-new"), kind);
        github_ends_at_the_newest_landing_and_never_moves_backward(&folder.join("two"), kind);
        a_landing_succeeds_while_github_is_away_and_is_copied_later(&folder.join("three"), kind);
        github_away_since_start_is_counted_from_the_start(&folder.join("three-start"), kind);
        a_restart_while_github_is_away_keeps_the_count(&folder.join("three-restart"), kind);
        a_restart_before_github_ever_answered_keeps_the_count(&folder.join("three-never"), kind);
        a_landing_does_not_wait_on_a_github_that_hangs(&folder.join("three-hang"), kind);
        a_direct_push_on_github_is_left_alone_and_shown(&folder.join("four"), kind);
        a_direct_push_after_a_copy_is_shown_with_no_new_landing(&folder.join("four-later"), kind);
        landfall_runs_with_no_copy_set(&folder.join("five"), kind);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}

/// Scenario 1.
fn landed_work_is_the_head_on_github(folder: &Path, kind: Kind) {
    let setup = Setup::new(folder, kind, true);
    let (flow, _copy) = setup.flow_copying();
    let ada = agent("ada");

    let landed = setup.land(&flow, &ada, "a.txt");

    eventually("GitHub holds the landing", || {
        setup.github.tip() == Some(landed.clone())
    });
    eventually("the state says up to date", || {
        setup.state(&flow, &ada) == CopyState::UpToDate
    });
}

/// Scenario 1, when the named branch is not on GitHub yet.
fn a_branch_github_lacks_is_made(folder: &Path, kind: Kind) {
    let setup = Setup::new(folder, kind, false);
    let (flow, _copy) = setup.flow_copying();
    let ada = agent("ada");

    let landed = setup.land(&flow, &ada, "a.txt");

    eventually("GitHub makes the branch at the landing", || {
        setup.github.tip() == Some(landed.clone())
    });
}

/// Scenario 2.
fn github_ends_at_the_newest_landing_and_never_moves_backward(folder: &Path, kind: Kind) {
    let setup = Setup::new(folder, kind, true);
    let (flow, _copy) = setup.flow_copying();
    let agents: Vec<AgentName> = ["ada", "bob", "cy", "di"].map(agent).into();
    for (name, agent) in agents.iter().enumerate() {
        start(&flow, agent);
        setup.files.commit(agent, &format!("file-{name}.txt"));
    }

    std::thread::scope(|scope| {
        for agent in &agents {
            let (flow, setup) = (&flow, &setup);
            scope.spawn(move || setup.done(flow, agent));
        }
    });

    let newest = setup.git.tip().unwrap();
    assert_eq!(
        setup.git.landings_between(&setup.first, &newest).unwrap(),
        Some(4)
    );
    eventually("GitHub ends at the newest landing", || {
        setup.github.tip() == Some(newest.clone())
    });
    let moves = setup.github.moves();
    assert!(!moves.is_empty());
    for (from, to) in moves {
        assert!(
            matches!(setup.git.landings_between(&from, &to).unwrap(), Some(n) if n > 0),
            "GitHub moved from {from:?} to {to:?}, which is not forward"
        );
    }
}

/// Scenario 3.
fn a_landing_succeeds_while_github_is_away_and_is_copied_later(folder: &Path, kind: Kind) {
    let setup = Setup::new(folder, kind, true);
    let (flow, _copy) = setup.flow_copying();
    let (ada, bob) = (agent("ada"), agent("bob"));
    setup.land(&flow, &ada, "a.txt");
    eventually("the first landing is copied", || {
        setup.state(&flow, &ada) == CopyState::UpToDate
    });
    setup.github.go_away();

    let first = setup.land(&flow, &ada, "b.txt");
    let second = setup.land(&flow, &bob, "c.txt");

    assert_eq!(setup.git.tip().unwrap(), second);
    assert_eq!(
        setup.git.landings_between(&first, &second).unwrap(),
        Some(1)
    );
    assert_eq!(setup.state(&flow, &ada), CopyState::Behind(2));

    setup.github.come_back();
    eventually("the copy is tried again with no new landing", || {
        setup.github.tip() == Some(second.clone())
            && setup.state(&flow, &ada) == CopyState::UpToDate
    });
}

/// Scenario 3, when GitHub has not answered since Landfall started.
fn github_away_since_start_is_counted_from_the_start(folder: &Path, kind: Kind) {
    let setup = Setup::new(folder, kind, true);
    setup.github.go_away();
    let (flow, _copy) = setup.flow_copying();
    let (ada, bob) = (agent("ada"), agent("bob"));

    setup.land(&flow, &ada, "a.txt");
    let second = setup.land(&flow, &bob, "b.txt");

    assert_eq!(setup.state(&flow, &ada), CopyState::Behind(2));
    setup.github.come_back();
    eventually("the copy is tried again with no new landing", || {
        setup.github.tip() == Some(second.clone())
            && setup.state(&flow, &ada) == CopyState::UpToDate
    });
}

/// Scenario 3, when Landfall starts again while GitHub is behind and still away.
fn a_restart_while_github_is_away_keeps_the_count(folder: &Path, kind: Kind) {
    let setup = Setup::new(folder, kind, true);
    let (ada, bob) = (agent("ada"), agent("bob"));
    {
        let (flow, _copy) = setup.flow_copying();
        setup.land(&flow, &ada, "a.txt");
        eventually("the first landing is copied", || {
            setup.state(&flow, &ada) == CopyState::UpToDate
        });
        setup.github.go_away();
        setup.land(&flow, &ada, "b.txt");
        setup.land(&flow, &bob, "c.txt");
        assert_eq!(setup.state(&flow, &ada), CopyState::Behind(2));
    }

    let (flow, _copy) = setup.flow_copying();

    assert_eq!(setup.state(&flow, &ada), CopyState::Behind(2));
    setup.land(&flow, &ada, "d.txt");
    assert_eq!(setup.state(&flow, &ada), CopyState::Behind(3));
}

/// Scenario 3, when Landfall starts again and GitHub has never answered since the first start.
fn a_restart_before_github_ever_answered_keeps_the_count(folder: &Path, kind: Kind) {
    let setup = Setup::new(folder, kind, true);
    setup.github.go_away();
    let (ada, bob) = (agent("ada"), agent("bob"));
    {
        let (flow, _copy) = setup.flow_copying();
        setup.land(&flow, &ada, "a.txt");
        setup.land(&flow, &bob, "b.txt");
        assert_eq!(setup.state(&flow, &ada), CopyState::Behind(2));
    }

    let (flow, _copy) = setup.flow_copying();

    assert_eq!(setup.state(&flow, &ada), CopyState::Behind(2));
    let third = setup.land(&flow, &ada, "c.txt");
    assert_eq!(setup.state(&flow, &ada), CopyState::Behind(3));
    setup.github.come_back();
    eventually("the copy is tried again with no new landing", || {
        setup.github.tip() == Some(third.clone()) && setup.state(&flow, &ada) == CopyState::UpToDate
    });
}

/// Scenario 3, when GitHub takes the connection and never answers.
fn a_landing_does_not_wait_on_a_github_that_hangs(folder: &Path, kind: Kind) {
    let setup = Setup::new(folder, kind, true);
    let (flow, _copy) = setup.flow_copying();
    let (ada, bob) = (agent("ada"), agent("bob"));
    setup.land(&flow, &ada, "a.txt");
    eventually("the first landing is copied", || {
        setup.state(&flow, &ada) == CopyState::UpToDate
    });
    setup.github.hang();

    let began = Instant::now();
    setup.land(&flow, &ada, "b.txt");
    setup.land(&flow, &bob, "c.txt");

    assert!(
        began.elapsed() < Duration::from_secs(5),
        "two landings waited {:?} on GitHub",
        began.elapsed()
    );
    assert_eq!(setup.state(&flow, &ada), CopyState::Behind(2));
}

/// Scenario 4.
fn a_direct_push_on_github_is_left_alone_and_shown(folder: &Path, kind: Kind) {
    let setup = Setup::new(folder, kind, true);
    let (flow, _copy) = setup.flow_copying();
    let ada = agent("ada");
    let theirs = setup.github.push_directly("theirs.txt");

    setup.land(&flow, &ada, "a.txt");

    eventually("the state shows the commits GitHub holds", || {
        setup.state(&flow, &ada) == CopyState::HasOtherCommits
    });
    std::thread::sleep(RETRY * 4);
    assert_eq!(setup.github.tip(), Some(theirs));
}

/// Scenario 4, when the push by hand comes after a copy and nothing lands after it.
fn a_direct_push_after_a_copy_is_shown_with_no_new_landing(folder: &Path, kind: Kind) {
    let setup = Setup::new(folder, kind, true);
    let (flow, _copy) = setup.flow_copying();
    let ada = agent("ada");
    let landed = setup.land(&flow, &ada, "a.txt");
    eventually("the landing is copied", || {
        setup.github.tip() == Some(landed.clone())
            && setup.state(&flow, &ada) == CopyState::UpToDate
    });

    let theirs = setup.github.push_directly("theirs.txt");

    eventually("the state shows the commits GitHub holds", || {
        setup.state(&flow, &ada) == CopyState::HasOtherCommits
    });
    assert_eq!(setup.github.tip(), Some(theirs));
}

/// Scenario 5.
fn landfall_runs_with_no_copy_set(folder: &Path, kind: Kind) {
    let setup = Setup::new(folder, kind, true);
    let flow = Flow::new(setup.parts(None)).unwrap();
    let ada = agent("ada");

    let landed = setup.land(&flow, &ada, "a.txt");

    assert_eq!(setup.git.tip().unwrap(), landed);
    assert_eq!(setup.github.tip(), Some(setup.first.clone()));
    assert_eq!(setup.state(&flow, &ada), CopyState::NotSet);
}

fn agent(name: &str) -> AgentName {
    AgentName(name.to_string())
}

fn start(flow: &Flow, agent: &AgentName) {
    assert!(matches!(
        flow.handle(agent, Request::StartWork).unwrap().answer,
        Answer::Started { .. }
    ));
}

/// Waits up to 20 seconds for `done` to hold, since the copy runs beside the flow.
fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "never happened: {what}");
        std::thread::sleep(RETRY);
    }
}

/// Landfall's own repository and a GitHub that holds the same first commit, or no branch at all.
struct Setup {
    git: Arc<Git>,
    files: Arc<Folders>,
    first: CommitId,
    github: FakeGitHub,
}

impl Setup {
    fn new(folder: &Path, kind: Kind, github_has_branch: bool) -> Self {
        let server = folder.join("server");
        let first = commit(&init(&server, kind), None, "README.md");
        set_main(&server, &first);
        let github = folder.join("github");
        let github_repo = init(&github, kind);
        if github_has_branch {
            assert_eq!(commit(&github_repo, None, "README.md"), first);
            set_main(&github, &first);
        }
        let git = Arc::new(Git::open(&server, "main").unwrap());
        Setup {
            files: Arc::new(Folders {
                repo: server.clone(),
                heads: Mutex::default(),
            }),
            git,
            first,
            github: FakeGitHub::start(github),
        }
    }

    fn parts(&self, copy_out: Option<Arc<dyn CopyOut>>) -> Parts {
        Parts {
            git: self.git.clone(),
            copy_out,
            results: Arc::new(StandInResults::default()),
            files: self.files.clone(),
            runner: Arc::new(StandInRunner::new(
                self.git.clone(),
                self.files.clone(),
                &[],
                &[],
            )),
            news: Arc::new(StandInNews::default()),
            work: Arc::new(StandInWork::default()),
        }
    }

    fn flow_copying(&self) -> (Flow, Arc<GitHub>) {
        let settings = Settings {
            repository: self.github.url(),
            branch: "main".to_string(),
        };
        let copy = Arc::new(GitHub::start(self.git.clone(), settings, RETRY).unwrap());
        (Flow::new(self.parts(Some(copy.clone()))).unwrap(), copy)
    }

    /// Says "I am done" for `agent`, handing in its commits as a pack, and gives the landed commit.
    fn done(&self, flow: &Flow, agent: &AgentName) -> CommitId {
        let (started, head) = self.files.work(agent);
        let pack = self.git.pack(&head, Some(&started)).unwrap();
        match flow.handle(agent, Request::Done(pack)).unwrap().answer {
            Answer::Landed { commit, .. } => commit,
            other => panic!("the work did not land: {other:?}"),
        }
    }

    /// Starts work for `agent`, commits one new file, and lands it.
    fn land(&self, flow: &Flow, agent: &AgentName, file: &str) -> CommitId {
        start(flow, agent);
        self.files.commit(agent, file);
        self.done(flow, agent)
    }

    fn state(&self, flow: &Flow, agent: &AgentName) -> CopyState {
        match flow.handle(agent, Request::State).unwrap().answer {
            Answer::State { copy, .. } => copy,
            other => panic!("no state: {other:?}"),
        }
    }
}

/// Each agent's folder is the commit it started on and the commit it is on now,
/// written straight into Landfall's repository.
struct Folders {
    repo: PathBuf,
    heads: Mutex<HashMap<AgentName, (CommitId, CommitId)>>,
}

impl Folders {
    fn commit(&self, agent: &AgentName, file: &str) {
        let mut heads = self.heads.lock().unwrap();
        let (started, head) = heads[agent].clone();
        let next = commit(&gix::open(&self.repo).unwrap(), Some(&head), file);
        heads.insert(agent.clone(), (started, next));
    }

    fn work(&self, agent: &AgentName) -> (CommitId, CommitId) {
        self.heads.lock().unwrap()[agent].clone()
    }
}

impl AgentFiles for Folders {
    fn give(&self, agent: &AgentName, at: &CommitId) -> Result<Folder, Fault> {
        self.heads
            .lock()
            .unwrap()
            .insert(agent.clone(), (at.clone(), at.clone()));
        Ok(Folder(agent.0.clone()))
    }

    fn handed_in(&self, agent: &AgentName) -> Result<CommitId, Fault> {
        Ok(self.heads.lock().unwrap()[agent].1.clone())
    }

    fn content(&self, _agent: &AgentName, _path: &str) -> Result<Option<String>, Fault> {
        // These tests list no checks, so nothing reads an agent's folder.
        Err(Fault("no check reads a folder here".to_string()))
    }
}

/// A bare repository whose branch is reached over plain HTTP the way `git push`
/// reaches github.com, and which can go away, hang, and come back.
struct FakeGitHub {
    repo: PathBuf,
    port: u16,
    up: Arc<AtomicBool>,
    hanging: Arc<AtomicBool>,
    moves: Arc<Mutex<Vec<(CommitId, CommitId)>>>,
}

impl FakeGitHub {
    fn start(repo: PathBuf) -> Self {
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let github = FakeGitHub {
            repo,
            port,
            up: Arc::new(AtomicBool::new(false)),
            hanging: Arc::new(AtomicBool::new(false)),
            moves: Arc::default(),
        };
        github.come_back();
        github
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}/owner/name.git", self.port)
    }

    /// GitHub's branch, or `None` when it has none.
    fn tip(&self) -> Option<CommitId> {
        Git::open(&self.repo, "main").unwrap().tip().ok()
    }

    fn moves(&self) -> Vec<(CommitId, CommitId)> {
        self.moves.lock().unwrap().clone()
    }

    /// Acts as a person pushing a commit to GitHub's branch by hand.
    fn push_directly(&self, file: &str) -> CommitId {
        let parent = self.tip().unwrap();
        let theirs = commit(&gix::open(&self.repo).unwrap(), Some(&parent), file);
        set_main(&self.repo, &theirs);
        theirs
    }

    /// Takes every connection from now on and never answers.
    fn hang(&self) {
        self.hanging.store(true, Ordering::SeqCst);
    }

    fn go_away(&self) {
        self.up.store(false, Ordering::SeqCst);
        // Wakes the listener so it sees it must stop, and closes its port.
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        while TcpStream::connect(("127.0.0.1", self.port)).is_ok() {
            std::thread::sleep(RETRY);
        }
    }

    fn come_back(&self) {
        let listener = TcpListener::bind(("127.0.0.1", self.port)).unwrap();
        self.up.store(true, Ordering::SeqCst);
        let (repo, up, hanging, moves) = (
            self.repo.clone(),
            self.up.clone(),
            self.hanging.clone(),
            self.moves.clone(),
        );
        std::thread::spawn(move || {
            let mut held = vec![];
            for stream in listener.incoming() {
                if !up.load(Ordering::SeqCst) {
                    break;
                }
                let stream = stream.unwrap();
                if hanging.load(Ordering::SeqCst) {
                    held.push(stream);
                    continue;
                }
                serve(&repo, &moves, stream);
            }
        });
    }
}

/// Answers one request the way GitHub answers `git push`.
fn serve(repo: &Path, moves: &Mutex<Vec<(CommitId, CommitId)>>, stream: TcpStream) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    let mut length = 0;
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).unwrap();
        if header.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let repository = gix::open(repo).unwrap();
    let format = if repository.object_hash() == Kind::Sha256 {
        "sha256"
    } else {
        "sha1"
    };
    let git = Git::open(repo, "main").unwrap();
    let (kind, answer) = if first.starts_with("GET ") {
        let advertised = match git.tip() {
            Ok(tip) => format!("{} refs/heads/main", tip.0),
            Err(_) => format!(
                "{} capabilities^{{}}",
                ObjectId::null(repository.object_hash())
            ),
        };
        let mut answer = packet("# service=git-receive-pack\n");
        answer.extend(b"0000");
        answer.extend(packet(&format!(
            "{advertised}\0report-status object-format={format}\n"
        )));
        answer.extend(b"0000");
        ("advertisement", answer)
    } else {
        let size = usize::from_str_radix(std::str::from_utf8(&body[..4]).unwrap(), 16).unwrap();
        let command = String::from_utf8(body[4..size].to_vec()).unwrap();
        let command = command.split('\0').next().unwrap();
        let [from, to, name] = command.split(' ').collect::<Vec<_>>()[..] else {
            panic!("not a push: {command}");
        };
        assert_eq!(&body[size..size + 4], b"0000");
        let (from, to) = (CommitId(from.to_string()), CommitId(to.to_string()));
        git.take_in(&body[size + 4..]).unwrap();
        // GitHub refuses a push whose commits it cannot read whole, so check the new one reads.
        assert!(git.content(&to, "").unwrap().is_some());
        let moved = if from.0.bytes().all(|digit| digit == b'0') {
            let to_id = ObjectId::from_hex(to.0.as_bytes()).unwrap();
            repository
                .reference(
                    "refs/heads/main",
                    to_id,
                    PreviousValue::MustNotExist,
                    "push",
                )
                .is_ok()
        } else {
            git.move_shared(&from, &to).unwrap() == Move::Moved
        };
        let mut answer = packet("unpack ok\n");
        if moved {
            moves.lock().unwrap().push((from, to));
            answer.extend(packet(&format!("ok {name}\n")));
        } else {
            answer.extend(packet(&format!("ng {name} fetch first\n")));
        }
        answer.extend(b"0000");
        ("result", answer)
    };
    let mut stream = stream;
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/x-git-receive-pack-{kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        answer.len()
    )
    .unwrap();
    stream.write_all(&answer).unwrap();
}

fn packet(line: &str) -> Vec<u8> {
    let mut out = format!("{:04x}", line.len() + 4).into_bytes();
    out.extend(line.as_bytes());
    out
}

fn init(path: &Path, kind: Kind) -> gix::Repository {
    gix::ThreadSafeRepository::init(
        path,
        gix::create::Kind::Bare,
        gix::create::Options {
            object_hash: Some(kind),
            ..Default::default()
        },
    )
    .unwrap();
    gix::open(path).unwrap()
}

/// Writes a commit on `parent` that adds `file`. The same file on the same
/// parent gives the same id in any repository, so the two repositories share history.
fn commit(repo: &gix::Repository, parent: Option<&CommitId>, file: &str) -> CommitId {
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
    let blob = repo.write_blob(format!("{file}\n").as_bytes()).unwrap();
    editor.upsert(file, EntryKind::Blob, blob).unwrap();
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

fn set_main(path: &Path, to: &CommitId) {
    let to = ObjectId::from_hex(to.0.as_bytes()).unwrap();
    gix::open(path)
        .unwrap()
        .reference("refs/heads/main", to, PreviousValue::Any, "set main")
        .unwrap();
}
