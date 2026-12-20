//! A stand-in for every point, kept in memory, so the flow runs with no real part.
//! A real part replaces any one of these without a change to the core.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::flow::{Flow, Reply, Request};
use crate::points::{
    AgentFiles, AgentName, CheckName, CheckRun, CheckRunner, CommitId, Fault, Folder, FrontDoor,
    GitWork, Input, KeptRed, Known, LandingCheck, Merge, MergeStep, Move, News, NewsDesk, OpenWork,
    Parts, Red, ResultStore, WorkBook, counted,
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
    pub results: Arc<StandInResults>,
    pub files: Arc<StandInFiles>,
    pub runner: Arc<StandInRunner>,
    pub news: Arc<StandInNews>,
}

impl StandIns {
    /// A shared branch whose first commit holds `files`, and a repository that lists `checks`.
    pub fn new(files: &[(&str, &str)], checks: &[&str]) -> Self {
        let git = Arc::new(StandInGit::new(files));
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
            results: results.clone(),
            files: agent_files.clone(),
            runner: runner.clone(),
            merger: Arc::new(StandInMergeStep),
            checker: Arc::new(StandInLandingCheck),
            news: news.clone(),
            work: Arc::new(StandInWork::default()),
        };
        StandIns {
            parts,
            git,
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

    fn holds(&self, newer: &CommitId, older: &CommitId) -> Result<bool, Fault> {
        // The walk from `newer` starts with `newer` itself, so a commit holds itself.
        Ok(self.ancestors(newer).contains(older))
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
}

/// A merge step that combines nothing: work that clashes as text stays a clash.
pub struct StandInMergeStep;

impl MergeStep for StandInMergeStep {
    fn combine(
        &self,
        _agent: &AgentName,
        _onto: &CommitId,
        _work: &CommitId,
        files: &[String],
    ) -> Result<Merge, Fault> {
        Ok(Merge::Clash(files.to_vec()))
    }
}

/// A landing check that checks and notes nothing.
pub struct StandInLandingCheck;

impl LandingCheck for StandInLandingCheck {
    fn check(
        &self,
        _agent: &AgentName,
        _onto: &CommitId,
        _work: &CommitId,
        _landed: &CommitId,
        _report: &dyn Fn(Red) -> Result<KeptRed, Fault>,
    ) -> Result<(), Fault> {
        Ok(())
    }
}

/// Keeps each agent's news in a queue in memory, and the reds, open and fixed, in a list.
#[derive(Default)]
pub struct StandInNews {
    queues: Mutex<HashMap<AgentName, Vec<News>>>,
    reds: Mutex<Vec<KeptRed>>,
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

    fn keep_red(&self, red: Red, since: u64) -> Result<KeptRed, Fault> {
        let mut reds = lock(&self.reds);
        if let Some(open) = reds
            .iter_mut()
            .find(|kept| kept.red.check == red.check && kept.fixed.is_none() && kept.closed.is_none())
        {
            // A later failure of the same check adds its landings and what it printed to the open red.
            for landing in red.landings {
                if !open.red.landings.contains(&landing) {
                    open.red.landings.push(landing);
                }
            }
            if !red.printed.is_empty() {
                open.red.printed = red.printed;
            }
            return Ok(open.clone());
        }
        let kept = KeptRed {
            number: reds.len() as u64 + 1,
            since,
            red,
            claimed: None,
            fixed: None,
            closed: None,
        };
        reds.push(kept.clone());
        Ok(kept)
    }

    fn reds(&self) -> Result<Vec<KeptRed>, Fault> {
        Ok(lock(&self.reds).clone())
    }

    fn claim_red(&self, number: u64, agent: &AgentName) -> Result<Option<KeptRed>, Fault> {
        let mut reds = lock(&self.reds);
        let Some(kept) = reds.iter_mut().find(|kept| kept.number == number) else {
            return Ok(None);
        };
        if kept.claimed.is_none() && kept.fixed.is_none() && kept.closed.is_none() {
            kept.claimed = Some(agent.clone());
        }
        Ok(Some(kept.clone()))
    }

    fn close_red(&self, number: u64, by: &AgentName, why: &str) -> Result<Option<KeptRed>, Fault> {
        let mut reds = lock(&self.reds);
        let Some(kept) = reds.iter_mut().find(|kept| kept.number == number) else {
            return Ok(None);
        };
        if kept.fixed.is_none() && kept.closed.is_none() {
            kept.claimed = None;
            kept.closed = Some((by.clone(), why.to_string()));
        }
        Ok(Some(kept.clone()))
    }

    fn fix_reds(&self, agent: &AgentName, commit: &CommitId) -> Result<(), Fault> {
        for kept in lock(&self.reds).iter_mut() {
            if kept.claimed.as_ref() == Some(agent) && kept.fixed.is_none() {
                kept.fixed = Some(commit.clone());
            }
        }
        Ok(())
    }

    fn release_reds(&self, holder: &AgentName) -> Result<Vec<KeptRed>, Fault> {
        let mut released = vec![];
        for kept in lock(&self.reds).iter_mut() {
            if kept.claimed.as_ref() == Some(holder) && kept.fixed.is_none() {
                kept.claimed = None;
                released.push(kept.clone());
            }
        }
        Ok(released)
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
