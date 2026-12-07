//! A stand-in for every point, kept in memory, so the flow runs with no real part.
//! A real part replaces any one of these without a change to the core.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::flow::{Flow, Reply, Request};
use crate::points::{
    AgentFiles, AgentName, CheckName, CheckRun, CheckRunner, CommitId, CopyOut, CopyState, Fault,
    Folder, FrontDoor, GitWork, Input, Known, Merge, Move, News, NewsDesk, OpenWork, Parts,
    ResultStore, WorkBook, counted,
};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A stand-in's data stays whole after a panic elsewhere, so keep using it.
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Every stand-in, wired to each other, with handles a test can use to act as an agent.
pub struct StandIns {
    pub parts: Parts,
    pub git: Arc<StandInGit>,
    pub copy_out: Arc<StandInCopyOut>,
    pub results: Arc<StandInResults>,
    pub files: Arc<StandInFiles>,
    pub runner: Arc<StandInRunner>,
    pub news: Arc<StandInNews>,
}

impl StandIns {
    /// A shared branch whose first commit holds `files`, and a repository that lists `checks`.
    pub fn new(files: &[(&str, &str)], checks: &[&str]) -> Self {
        let git = Arc::new(StandInGit::new(files));
        let copy_out = Arc::new(StandInCopyOut::default());
        let results = Arc::new(StandInResults::default());
        let agent_files = Arc::new(StandInFiles::new(git.clone()));
        let paths: Vec<&str> = files.iter().map(|(path, _)| *path).collect();
        let runner = Arc::new(StandInRunner::new(
            git.clone(),
            agent_files.clone(),
            checks,
            &paths,
        ));
        let news = Arc::new(StandInNews::default());
        let parts = Parts {
            git: git.clone(),
            copy_out: Some(copy_out.clone()),
            results: results.clone(),
            files: agent_files.clone(),
            runner: runner.clone(),
            news: news.clone(),
            work: Arc::new(StandInWork::default()),
        };
        StandIns {
            parts,
            git,
            copy_out,
            results,
            files: agent_files,
            runner,
            news,
        }
    }
}

struct Commit {
    parents: Vec<CommitId>,
    files: BTreeMap<String, String>,
}

/// Git in memory: each commit is a full set of files, and the content id is the content itself.
pub struct StandInGit {
    commits: Mutex<HashMap<CommitId, Commit>>,
    shared: Mutex<CommitId>,
    copy_mark: Mutex<Option<CommitId>>,
}

impl StandInGit {
    fn new(files: &[(&str, &str)]) -> Self {
        let first = CommitId("c0".to_string());
        let files = files
            .iter()
            .map(|(path, content)| (path.to_string(), content.to_string()))
            .collect();
        let commits = HashMap::from([(
            first.clone(),
            Commit {
                parents: vec![],
                files,
            },
        )]);
        StandInGit {
            commits: Mutex::new(commits),
            shared: Mutex::new(first),
            copy_mark: Mutex::default(),
        }
    }

    /// Makes a commit on top of `parent` that writes `path`.
    pub fn commit(&self, parent: &CommitId, path: &str, content: &str) -> Result<CommitId, Fault> {
        let mut files = self.files(parent)?;
        files.insert(path.to_string(), content.to_string());
        Ok(self.add(vec![parent.clone()], files))
    }

    /// The files of commit `at`.
    pub fn files(&self, at: &CommitId) -> Result<BTreeMap<String, String>, Fault> {
        lock(&self.commits)
            .get(at)
            .map(|commit| commit.files.clone())
            .ok_or_else(|| unknown(at))
    }

    /// The parents of commit `at`.
    pub fn parents(&self, at: &CommitId) -> Result<Vec<CommitId>, Fault> {
        lock(&self.commits)
            .get(at)
            .map(|commit| commit.parents.clone())
            .ok_or_else(|| unknown(at))
    }

    fn add(&self, parents: Vec<CommitId>, files: BTreeMap<String, String>) -> CommitId {
        let mut commits = lock(&self.commits);
        let id = CommitId(format!("c{}", commits.len()));
        commits.insert(id.clone(), Commit { parents, files });
        id
    }

    /// The files of `work` merged onto `onto`, and the paths both changed differently, sorted.
    fn merge_files(
        &self,
        onto: &CommitId,
        work: &CommitId,
    ) -> Result<(BTreeMap<String, String>, Vec<String>), Fault> {
        let onto_line = self.ancestors(onto);
        let base = self
            .ancestors(work)
            .into_iter()
            .find(|id| onto_line.contains(id))
            .ok_or_else(|| Fault("the two commits share no history".to_string()))?;
        let (base, ours, theirs) = (self.files(&base)?, self.files(onto)?, self.files(work)?);
        let paths: HashSet<&String> = base
            .keys()
            .chain(ours.keys())
            .chain(theirs.keys())
            .collect();
        let mut merged = BTreeMap::new();
        let mut clashes = vec![];
        for path in paths {
            let (was, mine, yours) = (base.get(path), ours.get(path), theirs.get(path));
            let kept = if mine == yours || yours == was {
                mine
            } else if mine == was {
                yours
            } else {
                clashes.push(path.clone());
                continue;
            };
            if let Some(content) = kept {
                merged.insert(path.clone(), content.clone());
            }
        }
        clashes.sort();
        Ok((merged, clashes))
    }

    fn ancestors(&self, from: &CommitId) -> Vec<CommitId> {
        let commits = lock(&self.commits);
        let mut seen = vec![];
        let mut queue = VecDeque::from([from.clone()]);
        while let Some(id) = queue.pop_front() {
            if seen.contains(&id) {
                continue;
            }
            if let Some(commit) = commits.get(&id) {
                queue.extend(commit.parents.iter().cloned());
            }
            seen.push(id);
        }
        seen
    }
}

fn unknown(at: &CommitId) -> Fault {
    Fault(format!("no commit {}", at.0))
}

impl GitWork for StandInGit {
    fn tip(&self) -> Result<CommitId, Fault> {
        Ok(lock(&self.shared).clone())
    }

    fn merge(&self, onto: &CommitId, work: &CommitId) -> Result<Merge, Fault> {
        let (merged, clashes) = self.merge_files(onto, work)?;
        if !clashes.is_empty() {
            return Ok(Merge::Clash(clashes));
        }
        Ok(Merge::Merged(
            self.add(vec![onto.clone(), work.clone()], merged),
        ))
    }

    fn content(&self, at: &CommitId, path: &str) -> Result<Option<String>, Fault> {
        let files = self.files(at)?;
        if let Some(content) = files.get(path) {
            return Ok(Some(format!("file:{content}")));
        }
        // A folder's content is its listing, one name a line, with a slash after each folder.
        let prefix = if path.is_empty() {
            String::new()
        } else {
            format!("{path}/")
        };
        let names: BTreeSet<String> = files
            .keys()
            .filter_map(|file| file.strip_prefix(&prefix))
            .map(|rest| match rest.split_once('/') {
                Some((folder, _)) => format!("{folder}/"),
                None => rest.to_string(),
            })
            .collect();
        Ok((!names.is_empty()).then(|| {
            format!(
                "folder:{}",
                names.into_iter().collect::<Vec<_>>().join("\n")
            )
        }))
    }

    fn read(&self, at: &CommitId, path: &str) -> Result<Option<Vec<u8>>, Fault> {
        Ok(self
            .files(at)?
            .get(path)
            .map(|content| content.clone().into_bytes()))
    }

    fn move_shared(&self, from: &CommitId, to: &CommitId) -> Result<Move, Fault> {
        let mut shared = lock(&self.shared);
        if *shared != *from {
            return Ok(Move::SomeoneMovedIt);
        }
        *shared = to.clone();
        Ok(Move::Moved)
    }

    fn take_in(&self, _pack: &[u8]) -> Result<(), Fault> {
        // A stand-in agent commits straight into this repository, so its commits are already here.
        Ok(())
    }

    fn pack(&self, _work: &CommitId, _since: Option<&CommitId>) -> Result<Vec<u8>, Fault> {
        // Every stand-in commit is already wherever it is needed, so a pack carries nothing.
        Ok(vec![])
    }

    fn landings_between(&self, older: &CommitId, newer: &CommitId) -> Result<Option<usize>, Fault> {
        let commits = lock(&self.commits);
        let (mut at, mut count) = (newer.clone(), 0);
        while at != *older {
            match commits.get(&at).and_then(|commit| commit.parents.first()) {
                Some(parent) => at = parent.clone(),
                None => return Ok(None),
            }
            count += 1;
        }
        Ok(Some(count))
    }

    fn copy_mark(&self) -> Result<Option<CommitId>, Fault> {
        Ok(lock(&self.copy_mark).clone())
    }

    fn set_copy_mark(&self, at: &CommitId) -> Result<(), Fault> {
        *lock(&self.copy_mark) = Some(at.clone());
        Ok(())
    }
}

/// Copies out to a list in memory, so it always holds the newest landing.
#[derive(Default)]
pub struct StandInCopyOut {
    copied: Mutex<Vec<CommitId>>,
}

impl StandInCopyOut {
    pub fn copied(&self) -> Vec<CommitId> {
        lock(&self.copied).clone()
    }
}

impl CopyOut for StandInCopyOut {
    fn copy(&self, landed: &CommitId) {
        lock(&self.copied).push(landed.clone());
    }

    fn state(&self, _shared: &CommitId) -> Result<CopyState, Fault> {
        Ok(CopyState::UpToDate)
    }
}

/// Keeps results in a list in memory, newest last.
#[derive(Default)]
pub struct StandInResults {
    kept: Mutex<Vec<(CheckName, CheckRun)>>,
}

impl ResultStore for StandInResults {
    fn lookup(
        &self,
        check: &CheckName,
        read: &mut dyn FnMut(&str) -> Result<Option<String>, Fault>,
    ) -> Result<Known, Fault> {
        let kept = lock(&self.kept).clone();
        for run in kept
            .iter()
            .rev()
            .filter(|(name, _)| name == check)
            .map(|(_, run)| run)
        {
            let mut same = true;
            for input in &run.inputs {
                let now = read(&input.path)?;
                let same_input = counted(now.as_deref(), input.looked)
                    == counted(input.content.as_deref(), input.looked);
                if !same_input {
                    same = false;
                    break;
                }
            }
            if same {
                return Ok(if run.passed {
                    Known::Passed {
                        read: run.inputs.clone(),
                    }
                } else {
                    Known::Failed {
                        printed: run.printed_last.clone(),
                        read: run.inputs.clone(),
                    }
                });
            }
        }
        Ok(Known::Unknown)
    }

    fn keep(&self, check: &CheckName, run: &CheckRun) -> Result<(), Fault> {
        lock(&self.kept).push((check.clone(), run.clone()));
        Ok(())
    }
}

/// Gives each agent a pretend folder that is just the commit it is on.
pub struct StandInFiles {
    git: Arc<StandInGit>,
    heads: Mutex<HashMap<AgentName, CommitId>>,
}

impl StandInFiles {
    fn new(git: Arc<StandInGit>) -> Self {
        StandInFiles {
            git,
            heads: Mutex::new(HashMap::new()),
        }
    }

    /// Acts as the agent editing `path` in its folder and committing it.
    pub fn edit_and_commit(
        &self,
        agent: &AgentName,
        path: &str,
        content: &str,
    ) -> Result<CommitId, Fault> {
        let mut heads = lock(&self.heads);
        let head = heads
            .get(agent)
            .ok_or_else(|| Fault(format!("{} has no folder", agent.0)))?;
        let next = self.git.commit(head, path, content)?;
        heads.insert(agent.clone(), next.clone());
        Ok(next)
    }

    /// Acts as the agent merging the shared branch into its folder, as an agent
    /// does to fix a clash, writing `content` at each path that clashed.
    pub fn merge_shared(&self, agent: &AgentName, content: &str) -> Result<CommitId, Fault> {
        let mut heads = lock(&self.heads);
        let head = heads
            .get(agent)
            .cloned()
            .ok_or_else(|| Fault(format!("{} has no folder", agent.0)))?;
        let tip = self.git.tip()?;
        let (mut files, clashes) = self.git.merge_files(&tip, &head)?;
        for path in clashes {
            files.insert(path, content.to_string());
        }
        let next = self.git.add(vec![head, tip], files);
        heads.insert(agent.clone(), next.clone());
        Ok(next)
    }
}

impl AgentFiles for StandInFiles {
    fn give(&self, agent: &AgentName, at: &CommitId) -> Result<Folder, Fault> {
        lock(&self.heads).insert(agent.clone(), at.clone());
        Ok(Folder(format!("stand-in/{}", agent.0)))
    }

    fn handed_in(&self, agent: &AgentName) -> Result<CommitId, Fault> {
        lock(&self.heads)
            .get(agent)
            .cloned()
            .ok_or_else(|| Fault(format!("{} has no folder", agent.0)))
    }

    fn content(&self, agent: &AgentName, path: &str) -> Result<Option<String>, Fault> {
        self.git.content(&self.handed_in(agent)?, path)
    }
}

/// Runs a check by reading a set list of files and listing every folder they
/// sit in, through the git and agent's files points only, and passes unless
/// told to fail it.
pub struct StandInRunner {
    git: Arc<dyn GitWork>,
    files: Arc<dyn AgentFiles>,
    checks: Vec<CheckName>,
    reads: BTreeSet<String>,
    reads_of: Mutex<HashMap<CheckName, BTreeSet<String>>>,
    looks_at: Mutex<HashMap<CheckName, BTreeSet<String>>>,
    failing: Mutex<HashSet<CheckName>>,
    runs: Mutex<Vec<(CheckName, CommitId)>>,
}

impl StandInRunner {
    /// A runner whose every check reads the files at `paths` and lists each folder they sit in.
    pub fn new(
        git: Arc<dyn GitWork>,
        files: Arc<dyn AgentFiles>,
        checks: &[&str],
        paths: &[&str],
    ) -> Self {
        let checks = checks
            .iter()
            .map(|name| CheckName(name.to_string()))
            .collect();
        StandInRunner {
            git,
            files,
            checks,
            reads: with_folders(paths),
            reads_of: Mutex::default(),
            looks_at: Mutex::default(),
            failing: Mutex::default(),
            runs: Mutex::default(),
        }
    }

    /// Makes `check` read only the files at `paths`, and the folders they sit in, from now on.
    pub fn reads(&self, check: &str, paths: &[&str]) {
        lock(&self.reads_of).insert(CheckName(check.to_string()), with_folders(paths));
    }

    /// Makes `check` also look at the names `paths` without opening them, from now on.
    pub fn looks_at(&self, check: &str, paths: &[&str]) {
        let paths = paths.iter().map(|path| path.to_string()).collect();
        lock(&self.looks_at).insert(CheckName(check.to_string()), paths);
    }

    /// Makes `check` pass again from now on.
    pub fn pass(&self, check: &str) {
        lock(&self.failing).remove(&CheckName(check.to_string()));
    }

    /// Makes `check` fail from now on.
    pub fn fail(&self, check: &str) {
        lock(&self.failing).insert(CheckName(check.to_string()));
    }

    /// Every run so far: which check, on which commit.
    pub fn runs(&self) -> Vec<(CheckName, CommitId)> {
        lock(&self.runs).clone()
    }

    fn run(&self, check: &CheckName, at: &CommitId) -> Result<CheckRun, Fault> {
        lock(&self.runs).push((check.clone(), at.clone()));
        // Only ids are asked for, so this runs beside any git part, whatever its ids look like.
        let reads = lock(&self.reads_of)
            .get(check)
            .cloned()
            .unwrap_or_else(|| self.reads.clone());
        let looked = lock(&self.looks_at).get(check).cloned().unwrap_or_default();
        let mut inputs = vec![];
        for (path, looked) in reads
            .iter()
            .map(|p| (p, false))
            .chain(looked.iter().map(|p| (p, true)))
        {
            let content = self.git.content(at, path)?;
            inputs.push(Input {
                path: path.clone(),
                content,
                looked,
            });
        }
        let passed = !lock(&self.failing).contains(check);
        let printed_last = if passed {
            String::new()
        } else {
            format!("{} failed", check.0)
        };
        Ok(CheckRun {
            passed,
            inputs,
            printed_last,
        })
    }
}

/// The paths, every folder they sit in, and the top folder.
fn with_folders(paths: &[&str]) -> BTreeSet<String> {
    let mut reads = BTreeSet::from([String::new()]);
    for path in paths {
        reads.insert(path.to_string());
        let mut folder = *path;
        while let Some((up, _)) = folder.rsplit_once('/') {
            reads.insert(up.to_string());
            folder = up;
        }
    }
    reads
}

impl CheckRunner for StandInRunner {
    fn checks(&self, _agent: &AgentName) -> Result<Vec<CheckName>, Fault> {
        Ok(self.checks.clone())
    }

    fn run_in_folder(&self, agent: &AgentName, check: &CheckName) -> Result<CheckRun, Fault> {
        self.run(check, &self.files.handed_in(agent)?)
    }

    fn checks_on(
        &self,
        _agent: &AgentName,
        _at: &CommitId,
        _pack: &[u8],
    ) -> Result<Vec<CheckName>, Fault> {
        Ok(self.checks.clone())
    }

    fn run_on(
        &self,
        _agent: &AgentName,
        check: &CheckName,
        at: &CommitId,
        _pack: &[u8],
    ) -> Result<CheckRun, Fault> {
        self.run(check, at)
    }
}

/// Keeps each agent's news in a queue in memory.
#[derive(Default)]
pub struct StandInNews {
    queues: Mutex<HashMap<AgentName, Vec<News>>>,
}

impl NewsDesk for StandInNews {
    fn keep(&self, agent: &AgentName, news: News) -> Result<(), Fault> {
        lock(&self.queues)
            .entry(agent.clone())
            .or_default()
            .push(news);
        Ok(())
    }

    fn take(&self, agent: &AgentName) -> Result<Vec<News>, Fault> {
        Ok(lock(&self.queues).remove(agent).unwrap_or_default())
    }
}

/// Keeps every agent's open work in memory.
#[derive(Default)]
pub struct StandInWork {
    open: Mutex<BTreeMap<AgentName, OpenWork>>,
}

impl WorkBook for StandInWork {
    fn open_work(&self) -> Result<BTreeMap<AgentName, OpenWork>, Fault> {
        Ok(lock(&self.open).clone())
    }

    fn keep(&self, open: &BTreeMap<AgentName, OpenWork>) -> Result<(), Fault> {
        *lock(&self.open) = open.clone();
        Ok(())
    }
}

/// A front door that plays a list of requests and keeps every reply.
pub struct StandInFrontDoor {
    requests: Vec<(AgentName, Request)>,
    replies: Mutex<Vec<Reply>>,
}

impl StandInFrontDoor {
    pub fn new(requests: Vec<(AgentName, Request)>) -> Self {
        StandInFrontDoor {
            requests,
            replies: Mutex::default(),
        }
    }

    pub fn replies(&self) -> Vec<Reply> {
        lock(&self.replies).clone()
    }
}

impl FrontDoor for StandInFrontDoor {
    fn serve(&self, flow: &Flow) -> Result<(), Fault> {
        for (agent, request) in &self.requests {
            let reply = flow.handle(agent, request.clone())?;
            lock(&self.replies).push(reply);
        }
        Ok(())
    }
}
