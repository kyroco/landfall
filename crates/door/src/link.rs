//! The server's link to the agents' helpers. A helper asks for calls with a
//! request that waits and posts each answer back, so the agent's machine never
//! needs to be reachable. The link is its own piece: the front door only hands
//! it the helpers' requests, and two fills use it, `HelperFiles` for the
//! `AgentFiles` point and `HelperChecks` for the `CheckRunner` point, so a
//! different front door can stand beside or replace this one without them.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use landfall_core::{
    AgentFiles, AgentName, CheckName, CheckRun, CheckRunner, CommitId, Fault, Folder, GitWork,
};
use serde::{Deserialize, Serialize};

use crate::wire::{self, Call, Done};

/// How long a helper's request for calls stays open when there is none.
pub const POLL: Duration = Duration::from_secs(20);
/// A helper that has not asked for calls for this long is taken to be gone;
/// it is longer than a helper keeps trying through a lost connection, so its answer is still taken.
const GONE: Duration = Duration::from_secs(150);
/// A folder names its paths' contents in well under a second, so a helper that
/// has not done so in this long is not answering now, as when its machine just
/// dropped off; it is asked no more such calls until it asks for calls again.
const NAMED_WITHIN: Duration = Duration::from_secs(5);
/// The form of the calls between helper and server, which a helper names in its
/// hello, so one that cannot read the calls is refused instead of handed them.
pub const WIRE: u32 = 2;
/// How often a waiting call looks again whether its helper is still there.
const LOOK_AGAIN: Duration = Duration::from_secs(5);

/// What the server says to a helper that starts: the shared branch's name,
/// and the number of this helper's session.
#[derive(Serialize, Deserialize)]
pub struct Hello {
    pub branch: String,
    pub session: u64,
}

/// What a helper says when it starts: the form of the calls it reads.
#[derive(Serialize, Deserialize)]
pub struct Hi {
    pub wire: u32,
}

/// A call handed to a helper, with the number its answer comes back under.
#[derive(Serialize, Deserialize)]
pub struct Numbered {
    pub id: u64,
    #[serde(flatten)]
    pub call: Call,
}

/// A helper's answer to one call.
#[derive(Serialize, Deserialize)]
pub struct Answered {
    pub session: u64,
    pub id: u64,
    pub done: Done,
}

/// A helper's request for its next call, with the calls it already holds, so
/// a call whose handing out was lost with a connection is handed out again.
#[derive(Serialize, Deserialize)]
pub struct Next {
    pub session: u64,
    #[serde(default)]
    pub holds: Vec<u64>,
}

/// What a helper's request for a call gets.
pub enum Waited {
    Call(Numbered),
    /// No call came before the wait ended; ask again.
    Nothing,
    /// A newer helper for the same agent took over.
    TakenOver,
    /// The server knows no helper for this agent, as after it started again; say hello again.
    Unknown,
}

/// One helper's link to the server.
struct Joined {
    session: u64,
    seen: Instant,
    calls: VecDeque<(u64, Call)>,
    answers: HashMap<u64, Done>,
    /// The newest commit whose whole history this helper was sent, so a pack holds only what it lacks.
    held: Option<CommitId>,
    /// A call with a time limit went unanswered, so the next ones fail at once until the helper asks for calls again.
    missed: bool,
}

/// The link to every agent's helper.
pub struct HelperLink {
    branch: String,
    git: Arc<dyn GitWork>,
    joined: Mutex<HashMap<AgentName, Joined>>,
    changed: Condvar,
    next: AtomicU64,
}

impl HelperLink {
    /// A link for helpers of a repository whose shared branch is `branch` and
    /// whose git work `git` does, which makes the packs sent to them.
    pub fn new(branch: &str, git: Arc<dyn GitWork>) -> Arc<HelperLink> {
        Arc::new(HelperLink {
            branch: branch.to_string(),
            git,
            joined: Mutex::new(HashMap::new()),
            changed: Condvar::new(),
            next: AtomicU64::new(0),
        })
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<AgentName, Joined>> {
        // The links stay whole after a panic elsewhere, so keep using them.
        self.joined
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A helper for `agent` starts; a new one takes over, and calls the old one held fail at once.
    pub fn hello(&self, agent: &AgentName) -> Hello {
        let session = self.next.fetch_add(1, Ordering::SeqCst);
        self.lock().insert(
            agent.clone(),
            Joined {
                session,
                seen: Instant::now(),
                calls: VecDeque::new(),
                answers: HashMap::new(),
                held: None,
                missed: false,
            },
        );
        self.changed.notify_all();
        eprintln!("landfall: {}'s helper started", agent.0);
        Hello {
            branch: self.branch.clone(),
            session,
        }
    }

    /// The next call for the helper of `agent` in `session` that it does not
    /// already hold, waiting up to `POLL` for one. A call stays until it is answered.
    pub fn next(&self, agent: &AgentName, session: u64, holds: &[u64]) -> Waited {
        let deadline = Instant::now() + POLL;
        let mut joined = self.lock();
        // A helper that asks for calls is answering again.
        if let Some(link) = joined.get_mut(agent).filter(|link| link.session == session) {
            link.missed = false;
        }
        loop {
            let Some(link) = joined.get_mut(agent) else {
                return Waited::Unknown;
            };
            if link.session != session {
                return Waited::TakenOver;
            }
            let now = Instant::now();
            link.seen = now;
            if let Some((id, call)) = link.calls.iter().find(|(id, _)| !holds.contains(id)) {
                return Waited::Call(Numbered {
                    id: *id,
                    call: call.clone(),
                });
            }
            if now >= deadline {
                return Waited::Nothing;
            }
            joined = self
                .changed
                .wait_timeout(joined, (deadline - now).min(LOOK_AGAIN))
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
    }

    /// Takes the answer of the helper of `agent`, and says whether that helper is still the one in use.
    pub fn answered(&self, agent: &AgentName, answered: Answered) -> bool {
        let mut joined = self.lock();
        match joined
            .get_mut(agent)
            .filter(|link| link.session == answered.session)
        {
            Some(link) => {
                // An answer sent again after its first got through finds its call gone, and is dropped.
                if link.calls.iter().any(|(id, _)| *id == answered.id) {
                    link.calls.retain(|(id, _)| *id != answered.id);
                    link.answers.insert(answered.id, answered.done);
                    self.changed.notify_all();
                }
                true
            }
            None => false,
        }
    }

    /// Hands `call` to the helper of `agent` and waits for its answer, while the helper is there.
    fn call(&self, agent: &AgentName, call: Call) -> Result<(u64, Done), Fault> {
        self.call_within(agent, call, None)
    }

    /// Hands `call` to the helper of `agent` and waits for its answer, while the
    /// helper is there, and no longer than `within` when it is given.
    fn call_within(
        &self,
        agent: &AgentName,
        call: Call,
        within: Option<Duration>,
    ) -> Result<(u64, Done), Fault> {
        let deadline = within.map(|within| Instant::now() + within);
        let mut joined = self.lock();
        let Some(link) = joined
            .get_mut(agent)
            .filter(|link| link.seen.elapsed() < GONE && !(within.is_some() && link.missed))
        else {
            return Err(Fault(format!("{}'s helper is not connected", agent.0)));
        };
        let session = link.session;
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        link.calls.push_back((id, call));
        self.changed.notify_all();
        loop {
            let Some(link) = joined.get_mut(agent).filter(|link| link.session == session) else {
                return Err(Fault(format!("{}'s helper started again", agent.0)));
            };
            if let Some(done) = link.answers.remove(&id) {
                return Ok((session, done));
            }
            if link.seen.elapsed() >= GONE {
                link.calls.retain(|(waiting, _)| *waiting != id);
                return Err(Fault(format!("{}'s helper stopped answering", agent.0)));
            }
            let now = Instant::now();
            if deadline.is_some_and(|deadline| now >= deadline) {
                link.calls.retain(|(waiting, _)| *waiting != id);
                link.missed = true;
                return Err(Fault(format!(
                    "{}'s helper did not answer in time; try again",
                    agent.0
                )));
            }
            let wait = deadline.map_or(LOOK_AGAIN, |deadline| (deadline - now).min(LOOK_AGAIN));
            joined = self
                .changed
                .wait_timeout(joined, wait)
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
    }

    /// Hands a call about commit `at` to the helper of `agent`, with a pack of
    /// the commits it lacks, and notes that it holds `at` once it answers.
    fn call_at(
        &self,
        agent: &AgentName,
        at: &CommitId,
        call: impl FnOnce(String) -> Call,
    ) -> Result<Done, Fault> {
        let held = self.lock().get(agent).and_then(|link| link.held.clone());
        let pack = if held.as_ref() == Some(at) {
            vec![]
        } else {
            self.git.pack(at, held.as_ref())?
        };
        let (session, done) = self.call(agent, call(wire::pack(&pack)))?;
        if !matches!(done, Done::Fault(_))
            && let Some(link) = self
                .lock()
                .get_mut(agent)
                .filter(|link| link.session == session)
        {
            link.held = Some(at.clone());
        }
        Ok(done)
    }

    fn done(&self, agent: &AgentName, call: Call) -> Result<Done, Fault> {
        self.call(agent, call).map(|(_, done)| done)
    }
}

/// The agents' folders on the server, each reached through its agent's helper.
pub struct HelperFiles(pub Arc<HelperLink>);

impl AgentFiles for HelperFiles {
    fn give(&self, agent: &AgentName, at: &CommitId) -> Result<Folder, Fault> {
        let done = self.0.call_at(agent, at, |pack| Call::Give {
            at: at.0.clone(),
            pack,
        })?;
        wire::expect(done, |done| match done {
            Done::Folder(folder) => Some(Folder(folder)),
            _ => None,
        })
    }

    fn handed_in(&self, agent: &AgentName) -> Result<CommitId, Fault> {
        wire::expect(self.0.done(agent, Call::HandedIn)?, |done| match done {
            Done::Commit(commit) => Some(CommitId(commit)),
            _ => None,
        })
    }

    fn content(&self, agent: &AgentName, path: &str) -> Result<Option<String>, Fault> {
        let call = Call::Content {
            path: path.to_string(),
        };
        wire::expect(self.0.done(agent, call)?, |done| match done {
            Done::Content(content) => Some(content),
            _ => None,
        })
    }

    fn contents(&self, agent: &AgentName, paths: &[String]) -> Result<Vec<Option<String>>, Fault> {
        let call = Call::Contents {
            paths: paths.to_vec(),
        };
        let (_, done) = self.0.call_within(agent, call, Some(NAMED_WITHIN))?;
        wire::expect(done, |done| match done {
            Done::Contents(contents) if contents.len() == paths.len() => Some(contents),
            _ => None,
        })
    }
}

/// The agents' checks on the server, each run by its agent's helper.
pub struct HelperChecks(pub Arc<HelperLink>);

fn names(done: Done) -> Result<Vec<CheckName>, Fault> {
    wire::expect(done, |done| match done {
        Done::Names(names) => Some(names.into_iter().map(CheckName).collect()),
        _ => None,
    })
}

fn run(done: Done) -> Result<CheckRun, Fault> {
    wire::expect(done, |done| match done {
        Done::Run(ran) => Some(ran.into()),
        _ => None,
    })
}

impl CheckRunner for HelperChecks {
    fn checks(&self, agent: &AgentName) -> Result<Vec<CheckName>, Fault> {
        names(self.0.done(agent, Call::Checks)?)
    }

    fn run_in_folder(&self, agent: &AgentName, check: &CheckName) -> Result<CheckRun, Fault> {
        let call = Call::RunInFolder {
            check: check.0.clone(),
        };
        run(self.0.done(agent, call)?)
    }

    // The flow's pack assumes the helper holds the shared branch it merged onto, which a helper
    // that started before other landings lacks, so the pack sent is the one the link knows it needs.
    fn checks_on(
        &self,
        agent: &AgentName,
        at: &CommitId,
        _pack: &[u8],
    ) -> Result<Vec<CheckName>, Fault> {
        names(self.0.call_at(agent, at, |pack| Call::ChecksOn {
            at: at.0.clone(),
            pack,
        })?)
    }

    fn run_on(
        &self,
        agent: &AgentName,
        check: &CheckName,
        at: &CommitId,
        _pack: &[u8],
    ) -> Result<CheckRun, Fault> {
        run(self.0.call_at(agent, at, |pack| Call::RunOn {
            check: check.0.clone(),
            at: at.0.clone(),
            pack,
        })?)
    }
}
