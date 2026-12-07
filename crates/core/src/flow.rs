//! The flow: take work in, merge it, look up the checks, land it or tell the agent.
//! It knows each part only by the point it fills.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::points::{
    AgentName, CheckName, CommitId, CopyState, Fault, Folder, Known, Merge, Move, News, Parts,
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
    Landed {
        commit: CommitId,
    },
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
    /// The shared branch's newest commit, the commit the asker's open work
    /// started from, and how the copy out stands.
    State {
        shared: CommitId,
        open_work: Option<CommitId>,
        copy: CopyState,
    },
    News(Option<News>),
    /// The request cannot be done as asked; the words say what to do instead.
    Refused(String),
}

/// One landing: who landed, and the shared branch's commit before and after it.
#[derive(Clone)]
struct Landing {
    agent: AgentName,
    before: CommitId,
    after: CommitId,
}

/// An agent's open work: where it started, and every landing since then.
struct Open {
    started: CommitId,
    landed_since: Vec<Landing>,
}

/// Why a landing stopped short of moving the shared branch.
enum Stop {
    Clash(Vec<String>),
    /// The check, what it printed last, and every path its failing run read.
    Failed(CheckName, String, Vec<String>),
}

/// The core. It holds the parts and which agents have work open.
pub struct Flow {
    parts: Parts,
    open: Mutex<HashMap<AgentName, Open>>,
}

impl Flow {
    pub fn new(parts: Parts) -> Self {
        Flow {
            parts,
            open: Mutex::new(HashMap::new()),
        }
    }

    /// Answers one request from `agent`.
    pub fn handle(&self, agent: &AgentName, request: Request) -> Result<Answer, Fault> {
        match request {
            Request::StartWork => self.start_work(agent),
            Request::RunCheck(checks) => self.run_checks(agent, checks),
            Request::Done(pack) => self.done(agent, &pack),
            Request::State => self.state(agent),
            Request::WaitForNews => Ok(Answer::News(self.parts.news.wait(agent)?)),
        }
    }

    fn start_work(&self, agent: &AgentName) -> Result<Answer, Fault> {
        // The tip is read under the lock a landing holds while it moves, so no landing is missed or counted twice.
        let tip = {
            let mut open = self.open_work();
            let tip = self.parts.git.tip()?;
            open.insert(
                agent.clone(),
                Open {
                    started: tip.clone(),
                    landed_since: vec![],
                },
            );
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
        for check in checks {
            // A check that passed with exactly these inputs is never run again; any other is.
            let known = self
                .parts
                .results
                .lookup(&check, &mut |path| files.content(agent, path))?;
            let answer = if known == Known::Passed {
                CheckAnswer {
                    check,
                    passed: true,
                    already_known: true,
                    printed: String::new(),
                }
            } else {
                let run = self.parts.runner.run_in_folder(agent, &check)?;
                self.parts.results.keep(&check, &run)?;
                CheckAnswer {
                    check,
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
                    Some((check, printed, read)) => Stop::Failed(check, printed, read),
                    None => {
                        if self.land(agent, &tip, &merged)? == Move::Moved {
                            break merged;
                        }
                        // Someone landed between our merge and our move, so merge onto their work and look again.
                        continue;
                    }
                },
            };
            return self.tell_both(agent, &tip, stop);
        };
        if let Some(copy_out) = &self.parts.copy_out {
            copy_out.copy(&landed);
        }
        self.parts.news.tell(agent, News::Landed(landed.clone()))?;
        Ok(Answer::Landed { commit: landed })
    }

    /// Moves the shared branch to `merged`, and on success closes the agent's
    /// work and notes the landing on every other open work.
    fn land(&self, agent: &AgentName, tip: &CommitId, merged: &CommitId) -> Result<Move, Fault> {
        let mut open = self.open_work();
        let moved = self.parts.git.move_shared(tip, merged)?;
        if moved == Move::Moved {
            open.remove(agent);
            let landing = Landing {
                agent: agent.clone(),
                before: tip.clone(),
                after: merged.clone(),
            };
            for other in open.values_mut() {
                other.landed_since.push(landing.clone());
            }
        }
        Ok(moved)
    }

    /// Answers the agent that said it was done, and keeps the same news, with
    /// that agent's name, for every agent whose landed work it met.
    fn tell_both(&self, agent: &AgentName, tip: &CommitId, stop: Stop) -> Result<Answer, Fault> {
        let read = match &stop {
            Stop::Clash(files) => files,
            Stop::Failed(_, _, read) => read,
        };
        let with = self.met(agent, tip, read)?;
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
        };
        for other in &with {
            self.parts.news.tell(other, news(vec![agent.clone()]))?;
        }
        self.parts.news.tell(agent, news(with.clone()))?;
        Ok(match stop {
            Stop::Clash(files) => Answer::Clash { files, with },
            Stop::Failed(check, printed, _) => Answer::CheckFailed {
                check,
                printed,
                with,
            },
        })
    }

    /// The agents who landed after `agent` started and up to `tip`, the shared
    /// commit its work was merged onto, and changed any of `paths`.
    fn met(
        &self,
        agent: &AgentName,
        tip: &CommitId,
        paths: &[String],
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
            for path in paths {
                if git.content(&landing.before, path)? != git.content(&landing.after, path)? {
                    with.push(landing.agent.clone());
                    break;
                }
            }
        }
        Ok(with)
    }

    /// Looks up every check on the merged files, runs only those with no kept
    /// result, and gives the first that fails, what it printed, and every path that run read.
    fn first_failing_check(
        &self,
        agent: &AgentName,
        tip: &CommitId,
        merged: &CommitId,
    ) -> Result<Option<(CheckName, String, Vec<String>)>, Fault> {
        let git = &self.parts.git;
        // The agent's machine holds the shared branch up to `tip` at least, so the merge's own commits are all it lacks.
        let pack = git.pack(merged, Some(tip))?;
        for check in self.parts.runner.checks_on(agent, merged, &pack)? {
            let known = self
                .parts
                .results
                .lookup(&check, &mut |path| git.content(merged, path))?;
            let (printed, read) = match known {
                Known::Passed => continue,
                Known::Failed { printed, read } => (printed, read),
                Known::Unknown => {
                    let run = self.parts.runner.run_on(agent, &check, merged, &pack)?;
                    self.parts.results.keep(&check, &run)?;
                    if run.passed {
                        continue;
                    }
                    let read = run.inputs.into_iter().map(|input| input.path).collect();
                    (run.printed_last, read)
                }
            };
            return Ok(Some((check, printed, read)));
        }
        Ok(None)
    }

    fn state(&self, agent: &AgentName) -> Result<Answer, Fault> {
        let shared = self.parts.git.tip()?;
        let open_work = self.open_work().get(agent).map(|open| open.started.clone());
        let copy = match &self.parts.copy_out {
            Some(copy_out) => copy_out.state(&shared)?,
            None => CopyState::NotSet,
        };
        Ok(Answer::State {
            shared,
            open_work,
            copy,
        })
    }

    fn open_work(&self) -> std::sync::MutexGuard<'_, HashMap<AgentName, Open>> {
        // A panic while the lock was held leaves the map whole, so keep using it.
        self.open
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn refused_without_work() -> Answer {
    Answer::Refused("start work first".to_string())
}
