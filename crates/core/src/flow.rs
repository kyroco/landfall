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
    RunCheck(CheckName),
    Done,
    State,
    WaitForNews,
}

/// The flow's answer to one request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Started(Folder),
    CheckRan {
        passed: bool,
    },
    /// The work is on the shared branch as `commit`; `copied_out` says whether
    /// the copy out went through too, and is false when no copy out is set.
    Landed {
        commit: CommitId,
        copied_out: bool,
    },
    Clash(Vec<String>),
    CheckFailed(CheckName),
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

/// The core. It holds the parts and which agents have work open.
pub struct Flow {
    parts: Parts,
    open: Mutex<HashMap<AgentName, CommitId>>,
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
            Request::RunCheck(check) => self.run_check(agent, &check),
            Request::Done => self.done(agent),
            Request::State => self.state(agent),
            Request::WaitForNews => Ok(Answer::News(self.parts.news.wait(agent)?)),
        }
    }

    fn start_work(&self, agent: &AgentName) -> Result<Answer, Fault> {
        let tip = self.parts.git.tip()?;
        let folder = self.parts.files.give(agent, &tip)?;
        self.open_work().insert(agent.clone(), tip);
        Ok(Answer::Started(folder))
    }

    fn run_check(&self, agent: &AgentName, check: &CheckName) -> Result<Answer, Fault> {
        if !self.open_work().contains_key(agent) {
            return Ok(refused_without_work());
        }
        // A check that passed with exactly these inputs is never run again; any other is.
        let files = &self.parts.files;
        let known = self
            .parts
            .results
            .lookup(check, &mut |path| files.content(agent, path))?;
        if known == Known::Passed {
            return Ok(Answer::CheckRan { passed: true });
        }
        let run = self.parts.runner.run_in_folder(agent, check)?;
        self.parts.results.keep(check, &run)?;
        Ok(Answer::CheckRan { passed: run.passed })
    }

    fn done(&self, agent: &AgentName) -> Result<Answer, Fault> {
        if !self.open_work().contains_key(agent) {
            return Ok(refused_without_work());
        }
        let work = self.parts.files.handed_in(agent)?;
        let landed = loop {
            let tip = self.parts.git.tip()?;
            let merged = match self.parts.git.merge(&tip, &work)? {
                Merge::Merged(merged) => merged,
                Merge::Clash(files) => {
                    self.parts.news.tell(agent, News::Clash(files.clone()))?;
                    return Ok(Answer::Clash(files));
                }
            };
            if let Some(failed) = self.first_failing_check(agent, &merged)? {
                self.parts
                    .news
                    .tell(agent, News::CheckFailed(failed.clone()))?;
                return Ok(Answer::CheckFailed(failed));
            }
            // Someone landed between our merge and our move, so merge onto their work and look again.
            if self.parts.git.move_shared(&tip, &merged)? == Move::Moved {
                break merged;
            }
        };
        self.open_work().remove(agent);
        // A copy out that fails does not undo the landing; the copy out tries again later.
        let copied_out = match &self.parts.copy_out {
            Some(copy_out) => copy_out.copy(&landed).is_ok(),
            None => false,
        };
        self.parts.news.tell(agent, News::Landed(landed.clone()))?;
        Ok(Answer::Landed {
            commit: landed,
            copied_out,
        })
    }

    /// Looks up every check on the merged files, runs only those with no kept
    /// result, and gives the first that fails.
    fn first_failing_check(
        &self,
        agent: &AgentName,
        merged: &CommitId,
    ) -> Result<Option<CheckName>, Fault> {
        let git = &self.parts.git;
        for check in self.parts.runner.checks(agent, merged)? {
            let known = self
                .parts
                .results
                .lookup(&check, &mut |path| git.content(merged, path))?;
            let passed = match known {
                Known::Passed => true,
                Known::Failed(_) => false,
                Known::Unknown => {
                    let run = self.parts.runner.run_on(agent, &check, merged)?;
                    self.parts.results.keep(&check, &run)?;
                    run.passed
                }
            };
            if !passed {
                return Ok(Some(check));
            }
        }
        Ok(None)
    }

    fn state(&self, agent: &AgentName) -> Result<Answer, Fault> {
        let shared = self.parts.git.tip()?;
        let open_work = self.open_work().get(agent).cloned();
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

    fn open_work(&self) -> std::sync::MutexGuard<'_, HashMap<AgentName, CommitId>> {
        // A panic while the lock was held leaves the map whole, so keep using it.
        self.open
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn refused_without_work() -> Answer {
    Answer::Refused("start work first".to_string())
}
