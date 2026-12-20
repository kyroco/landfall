//! The flow: take work in, merge it, land it or tell the agent. No check is
//! looked up or run to land work; checks belong to the agent's own folder.
//! It knows each part only by the point it fills.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::points::{
    AgentName, CheckName, CommitId, Fault, Folder, Input, KeptRed, Known, Landing, Merge, Move,
    News, NewsDesk, OpenWork, Parts, Red, counted,
};

/// The five things an agent can ask for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    StartWork,
    RunCheck(Checks),
    /// I am done: the agent's new commits come with it as a git pack.
    Done(Vec<u8>),
    State,
    WaitForNews,
}

/// Which checks an agent asks to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Checks {
    One(CheckName),
    Every,
}

/// How one check an agent asked for went. `already_known` says it passed with
/// exactly these inputs before, so nothing ran and nothing was printed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckAnswer {
    pub check: CheckName,
    pub passed: bool,
    pub already_known: bool,
    pub printed: String,
}

/// The flow's answer to one request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The agent's folder, and the checks the repository lists in it.
    Started {
        folder: Folder,
        checks: Vec<CheckName>,
    },
    /// One answer for each check asked for, in the order they were asked.
    Checks(Vec<CheckAnswer>),
    /// The work is on the shared branch as `commit`.
    Landed { commit: CommitId },
    /// The work changed the same lines as the agents in `with`, in these files,
    /// and the merge step could not combine them.
    Clash {
        files: Vec<String>,
        with: Vec<AgentName>,
    },
    /// The shared branch's newest commit, the asker's open work, and every
    /// other agent with open work.
    State {
        shared: CommitId,
        open_work: Option<OwnWork>,
        others: Vec<OtherWork>,
    },
    /// The news a "wait for news" was answered with, empty when the wait reached its limit.
    News(Vec<News>),
    /// The request cannot be done as asked; the words say what to do instead.
    Refused(String),
}

/// Where the asker's open work stands: the shared commit it started from, and
/// how many landings moved the shared branch since then.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnWork {
    pub started: CommitId,
    pub landings_since: usize,
}

/// Another agent with open work, and the checks that this agent and it are
/// each changing files of, as the asker was told with `News::Nearby`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OtherWork {
    pub agent: AgentName,
    pub shared_checks: Vec<CheckName>,
}

/// The answer to one request, and the news kept for the agent until then, so
/// news reaches an agent with whatever it asks next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub answer: Answer,
    pub news: Vec<News>,
}

/// How long a "wait for news" stays open when nothing happens, unless the
/// program that builds the flow sets another limit.
pub const WAIT_LIMIT: Duration = Duration::from_secs(30);

/// The open "wait for news" requests: how many each agent has open, and the
/// news about the agent's own work handed to them and to no one else.
#[derive(Default)]
struct Waits {
    open: HashMap<AgentName, usize>,
    handed: HashMap<AgentName, Vec<News>>,
}

/// A landing on the shared branch: whose work it was, the shared commit it
/// was merged onto, that work, the commit it landed as, and whether a merge
/// agent combined it.
struct Landed {
    agent: AgentName,
    onto: CommitId,
    work: CommitId,
    landed: CommitId,
    by_agent: bool,
}

/// The core. It holds the parts, which agents have work open, and who waits for news.
pub struct Flow {
    parts: Parts,
    open: Mutex<BTreeMap<AgentName, OpenWork>>,
    waits: Mutex<Waits>,
    news_came: Condvar,
    wait_limit: Duration,
    /// The landings not yet told of, kept until the front door says where they are published, or `None` when each is told of as it lands.
    held: Option<Mutex<Vec<Landed>>>,
}

impl Flow {
    /// A flow over `parts`, with every agent's open work as it was last kept.
    pub fn new(parts: Parts) -> Result<Self, Fault> {
        let open = parts.work.open_work()?;
        Ok(Flow {
            parts,
            open: Mutex::new(open),
            waits: Mutex::default(),
            news_came: Condvar::new(),
            wait_limit: WAIT_LIMIT,
            held: None,
        })
    }

    /// The same flow, which marks no red fixed, starts no check and tells no
    /// one of a landing until `published` says the published shared branch holds it.
    pub fn held_until_published(self) -> Self {
        Flow {
            held: Some(Mutex::default()),
            ..self
        }
    }

    /// Says the published shared branch is at `published`. Each held landing it
    /// holds is told of now, in the order they landed; each the shared branch no
    /// longer holds was taken back, so it is told of never and other open works
    /// stop counting it; the rest wait for a later call.
    pub fn published(&self, published: &CommitId) -> Result<(), Fault> {
        let Some(held) = &self.held else {
            return Ok(());
        };
        let mut taken_back = vec![];
        {
            let mut ready = vec![];
            let mut held = held.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            // The tip is read under the lock a landing takes to be held, so a landing made meanwhile is not taken for one taken back.
            let tip = self.parts.git.tip()?;
            for landing in std::mem::take(&mut *held) {
                match (
                    self.parts.git.holds(published, &landing.landed),
                    self.parts.git.holds(&tip, &landing.landed),
                ) {
                    (Ok(true), _) => ready.push(landing),
                    (Ok(false), Ok(false)) => taken_back.push(landing.landed),
                    // A landing whose place cannot be read now is kept, so it is not lost.
                    _ => held.push(landing),
                }
            }
            // The published landings are told of under the lock, before a release can look again, and before the work book, so a write that fails loses none of them.
            for landing in ready {
                self.tell_landed(landing);
            }
        }
        if !taken_back.is_empty() {
            let mut open = self.open_work();
            for work in open.values_mut() {
                work.landed_since
                    .retain(|landing| !taken_back.contains(&landing.after));
            }
            self.parts.work.keep(&open)?;
        }
        Ok(())
    }

    /// The same flow, with "wait for news" open for `limit` when nothing happens.
    pub fn with_wait_limit(self, limit: Duration) -> Self {
        Flow {
            wait_limit: limit,
            ..self
        }
    }

    /// Answers one request from `agent`, with every piece of news kept for it.
    pub fn handle(&self, agent: &AgentName, request: Request) -> Result<Reply, Fault> {
        let answer = match request {
            Request::StartWork => self.start_work(agent)?,
            Request::RunCheck(checks) => self.run_checks(agent, checks)?,
            Request::Done(pack) => self.done(agent, &pack)?,
            Request::State => self.state(agent)?,
            Request::WaitForNews => Answer::News(self.wait_for_news(agent)?),
        };
        // The news is taken after the answer is made, so news this request made comes with it.
        let news = self.parts.news.take(agent)?;
        Ok(Reply { answer, news })
    }

    /// Keeps a red reported on the shared branch, by Landfall's own check agent
    /// inside the server or through the remote, and hands it back with its number.
    pub fn report_red(&self, red: Red) -> Result<KeptRed, Fault> {
        keep_red(&*self.parts.news, red)
    }

    /// Closes red `number` as false for `by`, with the reason `why`, and hands the red back as it is after, so the asker sees whether it was open.
    pub fn close_red(&self, by: &AgentName, number: u64, why: &str) -> Result<KeptRed, Fault> {
        self.parts
            .news
            .close_red(number, by, why)?
            .ok_or_else(|| Fault(format!("there is no red {number}")))
    }

    /// Gives red `number` to `agent` when nobody holds it and it is not fixed, and hands the red back as it is after, so the asker sees whether it won.
    pub fn claim_red(&self, agent: &AgentName, number: u64) -> Result<KeptRed, Fault> {
        self.parts
            .news
            .claim_red(number, agent)?
            .ok_or_else(|| Fault(format!("there is no red {number}")))
    }

    /// Lets go of every red `holder` holds that is not fixed, for whatever started that worker once it ends, so the next claim wins; no timer does this.
    pub fn release_reds(&self, holder: &AgentName) -> Result<Vec<KeptRed>, Fault> {
        let Some(held) = &self.held else {
            return self.parts.news.release_reds(holder);
        };
        // The release is made under the lock a held landing is told of under, so a fix is never told of between the look and the release.
        let held = held.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        // A landing not yet published may be the fix, so its agent's claims stay with it until it is told of.
        if held.iter().any(|landing| landing.agent == *holder) {
            return Ok(vec![]);
        }
        self.parts.news.release_reds(holder)
    }

    /// Every red, open and fixed, oldest first.
    pub fn reds(&self) -> Result<Vec<KeptRed>, Fault> {
        self.parts.news.reds()
    }

    /// Hands back the agent's news as soon as there is any, or nothing once the wait reaches its limit.
    fn wait_for_news(&self, agent: &AgentName) -> Result<Vec<News>, Fault> {
        let deadline = Instant::now() + self.wait_limit;
        let mut waits = self.waits();
        *waits.open.entry(agent.clone()).or_default() += 1;
        let news = loop {
            let mut news = match self.parts.news.take(agent) {
                Ok(kept) => kept,
                Err(fault) => break Err(fault),
            };
            news.extend(waits.handed.remove(agent).unwrap_or_default());
            let now = Instant::now();
            if !news.is_empty() || now >= deadline {
                break Ok(news);
            }
            waits = match self.news_came.wait_timeout(waits, deadline - now) {
                Ok((waits, _)) => waits,
                Err(poisoned) => poisoned.into_inner().0,
            };
        };
        let open = waits.open.get_mut(agent).map(|count| {
            *count -= 1;
            *count
        });
        if open == Some(0) {
            waits.open.remove(agent);
            waits.handed.remove(agent);
        }
        news
    }

    /// Keeps news for `agent` until its next request, and answers its open wait at once.
    fn tell(&self, agent: &AgentName, news: News) -> Result<(), Fault> {
        let _waits = self.waits();
        self.parts.news.keep(agent, news)?;
        self.news_came.notify_all();
        Ok(())
    }

    /// Hands news about the agent's own request to its open wait, and keeps it
    /// nowhere else, since the answer to that request already says it.
    fn tell_if_waiting(&self, agent: &AgentName, news: News) {
        let mut waits = self.waits();
        if waits.open.contains_key(agent) {
            waits.handed.entry(agent.clone()).or_default().push(news);
            self.news_came.notify_all();
        }
    }

    fn start_work(&self, agent: &AgentName) -> Result<Answer, Fault> {
        // The tip is read under the lock a landing holds while it moves, so no landing is missed or counted twice.
        let tip = {
            let mut open = self.open_work();
            let tip = self.parts.git.tip()?;
            open.insert(
                agent.clone(),
                OpenWork {
                    started: tip.clone(),
                    landed_since: vec![],
                    told_near: Default::default(),
                },
            );
            forget_near(&mut open, agent);
            self.parts.work.keep(&open)?;
            tip
        };
        let folder = self.parts.files.give(agent, &tip)?;
        let checks = self.parts.runner.checks(agent)?;
        Ok(Answer::Started { folder, checks })
    }

    fn run_checks(&self, agent: &AgentName, checks: Checks) -> Result<Answer, Fault> {
        if !self.open_work().contains_key(agent) {
            return Ok(refused_without_work());
        }
        let checks = match checks {
            Checks::One(check) => vec![check],
            Checks::Every => self.parts.runner.checks(agent)?,
        };
        let files = &self.parts.files;
        let mut answers = vec![];
        // What the lookups read, asked of the folder in one call; a run may change the folder, so it is asked again after one.
        let mut now: HashMap<String, Option<String>> = HashMap::new();
        let mut fresh = false;
        for (at, check) in checks.iter().enumerate() {
            if !fresh {
                let mut paths = vec![];
                for later in &checks[at..] {
                    paths.extend(self.parts.results.paths(later)?);
                }
                paths.sort();
                paths.dedup();
                now = if paths.is_empty() {
                    HashMap::new()
                } else {
                    let contents = files.contents(agent, &paths)?;
                    paths.into_iter().zip(contents).collect()
                };
                fresh = true;
            }
            // A check that passed with exactly these inputs is never run again; any other is.
            let known = self
                .parts
                .results
                .lookup(check, &mut |path| match now.get(path) {
                    Some(content) => Ok(content.clone()),
                    None => files.content(agent, path),
                })?;
            let answer = if let Known::Passed { read } = known {
                // A pass already kept says what the check reads, so agents changing those files still hear of each other.
                self.tell_nearby(agent, check, &read)?;
                CheckAnswer {
                    check: check.clone(),
                    passed: true,
                    already_known: true,
                    printed: String::new(),
                }
            } else {
                let run = self.parts.runner.run_in_folder(agent, check)?;
                fresh = false;
                // The agents nearby are told before the result is kept, so a run whose news could not be kept runs again.
                self.tell_nearby(agent, check, &run.inputs)?;
                self.parts.results.keep(check, &run)?;
                CheckAnswer {
                    check: check.clone(),
                    passed: run.passed,
                    already_known: false,
                    printed: run.printed_last,
                }
            };
            answers.push(answer);
        }
        Ok(Answer::Checks(answers))
    }

    fn done(&self, agent: &AgentName, pack: &[u8]) -> Result<Answer, Fault> {
        if !self.open_work().contains_key(agent) {
            return Ok(refused_without_work());
        }
        self.parts.git.take_in(pack)?;
        let mut work = self.parts.files.handed_in(agent)?;
        let mut by_agent = false;
        let (landed, tip) = loop {
            let tip = self.parts.git.tip()?;
            // Another thread already landed this combined work, so this agent's open work only closes.
            if by_agent && self.parts.git.holds(&tip, &work)? {
                let mut open = self.open_work();
                self.close(&mut open, agent, None)?;
                break (tip.clone(), tip);
            }
            let merged = match self.parts.git.merge(&tip, &work)? {
                Merge::Merged(merged) => merged,
                // Only work git cannot merge as text goes to the merge step, so clean work never waits on it.
                Merge::Clash(files) => {
                    match self.parts.merger.combine(agent, &tip, &work, &files)? {
                        Merge::Merged(combined) => {
                            // A retry must merge the combined commit, or a landing made meanwhile sends the same clash to another merge agent.
                            work = combined.clone();
                            by_agent = true;
                            // A combined commit that misses the newest tip must merge onto it again, so it does not land as it is.
                            if !self.parts.git.holds(&combined, &tip)? {
                                continue;
                            }
                            combined
                        }
                        Merge::Clash(files) => return self.tell_clash(agent, &tip, files),
                    }
                }
            };
            if self.land(agent, &tip, &merged)? == Move::Moved {
                break (merged, tip);
            }
            // Someone landed between our merge and our move, so merge onto their work and land again.
        };
        let landing = Landed {
            agent: agent.clone(),
            onto: tip,
            work,
            landed: landed.clone(),
            by_agent,
        };
        match &self.held {
            Some(held) => held
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(landing),
            None => self.tell_landed(landing),
        }
        Ok(Answer::Landed { commit: landed })
    }

    /// Marks the agent's claimed reds fixed by the landing, starts its check
    /// unless a merge agent combined it, and tells the agent's open wait.
    fn tell_landed(&self, landing: Landed) {
        let Landed {
            agent,
            onto,
            work,
            landed,
            by_agent,
        } = landing;
        // The landing stands even when the news desk cannot mark the red it fixed.
        let _ = self.parts.news.fix_reds(&agent, &landed);
        self.tell_if_waiting(&agent, News::Landed(landed.clone()));
        if by_agent {
            // A combined landing is not checked again, and its note says so.
            self.parts.checker.combined(&agent, &landed);
        } else {
            self.start_check(agent, onto, work, landed);
        }
    }

    /// Hands a landing to the landing check on a thread of its own, so no landing waits for it.
    fn start_check(&self, agent: AgentName, onto: CommitId, work: CommitId, landed: CommitId) {
        let checker = self.parts.checker.clone();
        let news = self.parts.news.clone();
        std::thread::spawn(move || {
            let report = |red: Red| keep_red(&*news, red);
            // The check part logs its own failures, since the core keeps no log.
            let _ = checker.check(&agent, &onto, &work, &landed, &report);
        });
    }

    /// Hands back to the landing check every landing whose check never finished, for the server to call once when it starts.
    pub fn check_unfinished(&self) {
        for (agent, onto, work, landed) in self.parts.checker.unfinished() {
            self.start_check(agent, onto, work, landed);
        }
    }

    /// When `agent` changed a file that this run of `check` read, tells it and
    /// every other agent that changed a file the run read about each other,
    /// once for each check and pair of agents while both works stay open.
    fn tell_nearby(
        &self,
        agent: &AgentName,
        check: &CheckName,
        inputs: &[Input],
    ) -> Result<(), Fault> {
        // Each agent's work, with every commit the shared branch has held since it started.
        let works: Vec<(AgentName, Vec<CommitId>)> = self
            .open_work()
            .iter()
            .map(|(who, open)| {
                let mut shared = vec![open.started.clone()];
                shared.extend(
                    open.landed_since
                        .iter()
                        .map(|landing| landing.after.clone()),
                );
                (who.clone(), shared)
            })
            .collect();
        let Some((_, shared)) = works.iter().find(|(who, _)| who == agent) else {
            return Ok(());
        };
        let mut changed_here = false;
        for input in inputs {
            if self.changed(shared, input, &input.content)? {
                changed_here = true;
                break;
            }
        }
        if !changed_here {
            return Ok(());
        }
        // Each other agent is asked at once, so one whose machine dropped off delays the rest by no more than its own wait.
        let asked: Vec<(AgentName, Result<bool, Fault>)> = std::thread::scope(|threads| {
            let asking: Vec<_> = works
                .iter()
                .filter(|(other, _)| other != agent)
                .map(|(other, shared)| {
                    (
                        other.clone(),
                        threads.spawn(move || self.changes_any(other, shared, inputs)),
                    )
                })
                .collect();
            asking
                .into_iter()
                .map(|(other, asked)| {
                    let changed = asked.join().unwrap_or_else(|_| {
                        Err(Fault("a look at another agent's folder failed".to_string()))
                    });
                    (other, changed)
                })
                .collect()
        });
        let mut near = vec![];
        for (other, changed) in asked {
            if changed? {
                near.push(other);
            }
        }
        near.sort();
        let told = |who: &AgentName, of: &AgentName| {
            self.open_work()
                .get(who)
                .is_none_or(|work| work.told_near.contains(&(check.clone(), of.clone())))
        };
        let mark = |who: &AgentName, of: &AgentName| {
            let mut open = self.open_work();
            let marked = open
                .get_mut(who)
                .is_some_and(|work| work.told_near.insert((check.clone(), of.clone())));
            if marked {
                self.parts.work.keep(&open)?;
            }
            Ok(())
        };
        // Each side is marked only once its news is kept, so news that could not be kept is tried again.
        let mut with = vec![];
        for other in near {
            if !told(&other, agent) {
                let news = News::Nearby {
                    check: check.clone(),
                    with: vec![agent.clone()],
                };
                self.tell(&other, news)?;
                mark(&other, agent)?;
            }
            if !told(agent, &other) {
                with.push(other);
            }
        }
        if with.is_empty() {
            return Ok(());
        }
        let news = News::Nearby {
            check: check.clone(),
            with: with.clone(),
        };
        self.tell(agent, news)?;
        for other in &with {
            mark(agent, other)?;
        }
        Ok(())
    }

    /// Whether the folder of `agent`, whose shared branch has held the commits
    /// `shared` since its work started, now holds a change of its own to any of `inputs`.
    fn changes_any(
        &self,
        agent: &AgentName,
        shared: &[CommitId],
        inputs: &[Input],
    ) -> Result<bool, Fault> {
        let paths: Vec<String> = inputs.iter().map(|input| input.path.clone()).collect();
        // An agent whose folder is still being made has changed nothing yet.
        let Ok(contents) = self.parts.files.contents(agent, &paths) else {
            return Ok(false);
        };
        for (input, now) in inputs.iter().zip(&contents) {
            if self.changed(shared, input, now)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether `now`, the content of `input`'s path in an agent's folder, is the
    /// agent's own change: none of what the shared branch held since its work
    /// started, since an agent that merged the shared branch in changed none of that.
    fn changed(
        &self,
        shared: &[CommitId],
        input: &Input,
        now: &Option<String>,
    ) -> Result<bool, Fault> {
        let now = counted(now.as_deref(), input.looked);
        for commit in shared {
            let then = self.parts.git.content(commit, &input.path)?;
            if counted(then.as_deref(), input.looked) == now {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Moves the shared branch to `merged`, and on success closes the agent's
    /// work and notes the landing on every other open work.
    fn land(&self, agent: &AgentName, tip: &CommitId, merged: &CommitId) -> Result<Move, Fault> {
        let mut open = self.open_work();
        let moved = self.parts.git.move_shared(tip, merged)?;
        if moved == Move::Moved {
            let landing = Landing {
                agent: agent.clone(),
                before: tip.clone(),
                after: merged.clone(),
            };
            self.close(&mut open, agent, Some(&landing))?;
        }
        Ok(moved)
    }

    /// Closes the agent's work once it is on the shared branch, and tells the other open works of a landing only when this call moved the branch.
    fn close(
        &self,
        open: &mut BTreeMap<AgentName, OpenWork>,
        agent: &AgentName,
        landing: Option<&Landing>,
    ) -> Result<(), Fault> {
        open.remove(agent);
        forget_near(open, agent);
        if let Some(landing) = landing {
            for other in open.values_mut() {
                other.landed_since.push(landing.clone());
            }
        }
        self.parts.work.keep(open)
    }

    /// Answers the agent that said it was done with the clash, and keeps the
    /// same news, with that agent's name, for every agent whose landed work it met.
    fn tell_clash(
        &self,
        agent: &AgentName,
        tip: &CommitId,
        files: Vec<String>,
    ) -> Result<Answer, Fault> {
        let read: Vec<Input> = files
            .iter()
            .map(|path| Input {
                path: path.clone(),
                content: None,
                looked: false,
            })
            .collect();
        let with = self.met(agent, tip, &read)?;
        for other in &with {
            let news = News::Clash {
                files: files.clone(),
                with: vec![agent.clone()],
            };
            self.tell(other, news)?;
        }
        let news = News::Clash {
            files: files.clone(),
            with: with.clone(),
        };
        self.tell_if_waiting(agent, news);
        Ok(Answer::Clash { files, with })
    }

    /// The agents who landed after `agent` started and up to `tip`, the shared
    /// commit its work was merged onto, and changed any of `read` in a way that counts.
    fn met(
        &self,
        agent: &AgentName,
        tip: &CommitId,
        read: &[Input],
    ) -> Result<Vec<AgentName>, Fault> {
        let mut landings = vec![];
        if let Some(open) = self.open_work().get(agent)
            && open.started != *tip
        {
            for landing in &open.landed_since {
                landings.push(landing.clone());
                if landing.after == *tip {
                    break;
                }
            }
        }
        let git = &self.parts.git;
        let mut with: Vec<AgentName> = vec![];
        for landing in landings {
            if with.contains(&landing.agent) {
                continue;
            }
            for input in read {
                let before = git.content(&landing.before, &input.path)?;
                let after = git.content(&landing.after, &input.path)?;
                if counted(before.as_deref(), input.looked)
                    != counted(after.as_deref(), input.looked)
                {
                    with.push(landing.agent.clone());
                    break;
                }
            }
        }
        Ok(with)
    }

    fn state(&self, agent: &AgentName) -> Result<Answer, Fault> {
        let shared = self.parts.git.tip()?;
        let (open_work, others) = {
            let open = self.open_work();
            let own = open.get(agent);
            let mut others: Vec<OtherWork> = open
                .keys()
                .filter(|other| *other != agent)
                .map(|other| {
                    let mut shared_checks: Vec<CheckName> = own
                        .iter()
                        .flat_map(|own| &own.told_near)
                        .filter(|(_, of)| of == other)
                        .map(|(check, _)| check.clone())
                        .collect();
                    shared_checks.sort();
                    OtherWork {
                        agent: other.clone(),
                        shared_checks,
                    }
                })
                .collect();
            others.sort_by(|a, b| a.agent.cmp(&b.agent));
            let own = own.map(|own| OwnWork {
                started: own.started.clone(),
                landings_since: own.landed_since.len(),
            });
            (own, others)
        };
        Ok(Answer::State {
            shared,
            open_work,
            others,
        })
    }

    fn open_work(&self) -> MutexGuard<'_, BTreeMap<AgentName, OpenWork>> {
        // A panic while the lock was held leaves the map whole, so keep using it.
        self.open
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn waits(&self) -> MutexGuard<'_, Waits> {
        // A panic while the lock was held leaves the counts whole, so keep using it.
        self.waits
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Forgets, for every other open work, that it was told it is near `agent`,
/// whose work just ended or started over.
fn forget_near(open: &mut BTreeMap<AgentName, OpenWork>, agent: &AgentName) {
    for work in open.values_mut() {
        work.told_near.retain(|(_, of)| of != agent);
    }
}

fn refused_without_work() -> Answer {
    Answer::Refused("there is no open work to check or hand in; start work first".to_string())
}

/// This is the one way a red is kept, whether it came through the remote or from the check agent.
fn keep_red(news: &dyn NewsDesk, red: Red) -> Result<KeptRed, Fault> {
    // A clock set before 1970 counts as 0, so the red is still kept.
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    news.keep_red(red, since)
}
