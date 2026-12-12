//! The flow: take work in, merge it, look up the checks, land it or tell the agent.
//! It knows each part only by the point it fills.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::points::{
    AgentName, CheckName, CommitId, CopyState, Fault, Folder, Input, Known, Landing, Merge, Move,
    News, OpenWork, Parts, counted,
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
    /// The work changed the same lines as the agents in `with`, in these files.
    Clash {
        files: Vec<String>,
        with: Vec<AgentName>,
    },
    /// The check failed on this work together with the agents' in `with`.
    CheckFailed {
        check: CheckName,
        printed: String,
        with: Vec<AgentName>,
    },
    /// Not landed: these checks have no kept result for the work merged onto
    /// the shared commit `on`, and the agent runs them on top of it, then hands in again.
    RunChecks {
        on: CommitId,
        checks: Vec<CheckName>,
    },
    /// The shared branch's newest commit, the asker's open work, every other
    /// agent with open work, and how the copy out stands.
    State {
        shared: CommitId,
        open_work: Option<OwnWork>,
        others: Vec<OtherWork>,
        copy: CopyState,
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

/// Why a landing stopped short of moving the shared branch.
enum Stop {
    Clash(Vec<String>),
    /// The check, what it printed last, and everything its failing run read.
    Failed(CheckName, String, Vec<Input>),
    /// These checks have no kept result, and the runner does not run checks at landing.
    RunFirst(Vec<CheckName>),
}

/// The open "wait for news" requests: how many each agent has open, and the
/// news about the agent's own work handed to them and to no one else.
#[derive(Default)]
struct Waits {
    open: HashMap<AgentName, usize>,
    handed: HashMap<AgentName, Vec<News>>,
}

/// The core. It holds the parts, which agents have work open, and who waits for news.
pub struct Flow {
    parts: Parts,
    open: Mutex<BTreeMap<AgentName, OpenWork>>,
    waits: Mutex<Waits>,
    news_came: Condvar,
    wait_limit: Duration,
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
        })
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
        let work = self.parts.files.handed_in(agent)?;
        let landed = loop {
            let tip = self.parts.git.tip()?;
            let stop = match self.parts.git.merge(&tip, &work)? {
                Merge::Clash(files) => Stop::Clash(files),
                Merge::Merged(merged) => match self.first_failing_check(agent, &tip, &merged)? {
                    Some(stop) => stop,
                    None => {
                        if self.land(agent, &tip, &merged)? == Move::Moved {
                            break merged;
                        }
                        // Someone landed between our merge and our move, so merge onto their work and look again.
                        continue;
                    }
                },
            };
            if let Stop::RunFirst(checks) = stop {
                // Nothing failed and nobody else's work is in question, so only the agent hears of it.
                return Ok(Answer::RunChecks { on: tip, checks });
            }
            return self.tell_both(agent, &tip, stop);
        };
        if let Some(copy_out) = &self.parts.copy_out {
            copy_out.copy(&landed);
        }
        self.tell_if_waiting(agent, News::Landed(landed.clone()));
        Ok(Answer::Landed { commit: landed })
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
            open.remove(agent);
            forget_near(&mut open, agent);
            let landing = Landing {
                agent: agent.clone(),
                before: tip.clone(),
                after: merged.clone(),
            };
            for other in open.values_mut() {
                other.landed_since.push(landing.clone());
            }
            self.parts.work.keep(&open)?;
        }
        Ok(moved)
    }

    /// Answers the agent that said it was done, and keeps the same news, with
    /// that agent's name, for every agent whose landed work it met.
    fn tell_both(&self, agent: &AgentName, tip: &CommitId, stop: Stop) -> Result<Answer, Fault> {
        let read = match &stop {
            Stop::Clash(files) => files
                .iter()
                .map(|path| Input {
                    path: path.clone(),
                    content: None,
                    looked: false,
                })
                .collect(),
            Stop::Failed(_, _, read) => read.clone(),
            Stop::RunFirst(_) => vec![],
        };
        let with = self.met(agent, tip, &read)?;
        let news = |with: Vec<AgentName>| match &stop {
            Stop::Clash(files) => News::Clash {
                files: files.clone(),
                with,
            },
            Stop::Failed(check, printed, _) => News::CheckFailed {
                check: check.clone(),
                printed: printed.clone(),
                with,
            },
            Stop::RunFirst(_) => unreachable!("done answers RunFirst itself"),
        };
        for other in &with {
            self.tell(other, news(vec![agent.clone()]))?;
        }
        self.tell_if_waiting(agent, news(with.clone()));
        Ok(match stop {
            Stop::Clash(files) => Answer::Clash { files, with },
            Stop::Failed(check, printed, _) => Answer::CheckFailed {
                check,
                printed,
                with,
            },
            Stop::RunFirst(_) => unreachable!("done answers RunFirst itself"),
        })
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

    /// Looks up every check on the merged files, runs only those with no kept
    /// result, and gives the first that fails, what it printed, and every path
    /// that run read; or, when the runner does not run checks at landing, every
    /// check with no kept result.
    fn first_failing_check(
        &self,
        agent: &AgentName,
        tip: &CommitId,
        merged: &CommitId,
    ) -> Result<Option<Stop>, Fault> {
        let git = &self.parts.git;
        let runner = &self.parts.runner;
        // The agent's machine holds the shared branch up to `tip` at least, so the merge's own commits are all it lacks.
        let pack = git.pack(merged, Some(tip))?;
        let mut unknown = vec![];
        for check in runner.checks_on(agent, merged, &pack)? {
            let known = self
                .parts
                .results
                .lookup(&check, &mut |path| git.content(merged, path))?;
            let (printed, read) = match known {
                Known::Passed { .. } => continue,
                Known::Failed { printed, read } => (printed, read),
                Known::Unknown if !runner.runs_at_landing() => {
                    unknown.push(check);
                    continue;
                }
                Known::Unknown => {
                    let run = runner.run_on(agent, &check, merged, &pack)?;
                    self.parts.results.keep(&check, &run)?;
                    if run.passed {
                        continue;
                    }
                    (run.printed_last, run.inputs)
                }
            };
            return Ok(Some(Stop::Failed(check, printed, read)));
        }
        Ok((!unknown.is_empty()).then_some(Stop::RunFirst(unknown)))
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
        let copy = match &self.parts.copy_out {
            Some(copy_out) => copy_out.state(&shared)?,
            None => CopyState::NotSet,
        };
        Ok(Answer::State {
            shared,
            open_work,
            others,
            copy,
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
