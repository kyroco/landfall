//! The server's side of the front door. It takes the five requests over HTTP,
//! each with an agent's token, and hands them to the flow. It also fills the
//! `AgentFiles` and `CheckRunner` points by handing each call to the helper of
//! the agent it is about: the helper asks for calls with a request that waits,
//! and posts each answer back, so the agent's machine never needs to be reachable.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use landfall_core::{
    AgentFiles, AgentName, CheckName, CheckRun, CheckRunner, CommitId, Fault, Flow, Folder,
    FrontDoor, GitWork,
};
use serde::{Deserialize, Serialize};
use tiny_http::{Header, Method, Response};

use crate::agents;
use crate::wire::{self, Call, Done, Said, Sent};

/// The header naming the agent a request is from; its token must be that agent's.
pub const AGENT_HEADER: &str = "Landfall-Agent";
/// How long a helper's request for calls stays open when there is none.
pub const POLL: Duration = Duration::from_secs(20);
/// A helper that has not asked for calls for this long is taken to be gone.
const GONE: Duration = Duration::from_secs(45);
/// How often a waiting call looks again whether its helper is still there.
const LOOK_AGAIN: Duration = Duration::from_secs(5);

/// What the server says to a helper that starts: the shared branch's name,
/// and the number of this helper's session.
#[derive(Serialize, Deserialize)]
pub struct Hello {
    pub branch: String,
    pub session: u64,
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

/// A helper's request for its next call.
#[derive(Serialize, Deserialize)]
pub struct Next {
    pub session: u64,
}

/// One helper's link to the server.
struct Link {
    session: u64,
    seen: Instant,
    calls: VecDeque<(u64, Call)>,
    answers: HashMap<u64, Done>,
    /// The newest commit whose whole history this helper was sent, so a pack holds only what it lacks.
    held: Option<CommitId>,
}

/// Every helper's link, keyed by the agent it serves.
#[derive(Default)]
struct Links {
    links: Mutex<HashMap<AgentName, Link>>,
    changed: Condvar,
    next: AtomicU64,
}

impl Links {
    fn lock(&self) -> MutexGuard<'_, HashMap<AgentName, Link>> {
        // The links stay whole after a panic elsewhere, so keep using them.
        self.links
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// The front door on the server: it listens at one address.
pub struct Door {
    http: tiny_http::Server,
    data: PathBuf,
    branch: String,
    links: Arc<Links>,
}

/// The agents' helpers, as the flow's agent's files and check runner.
pub struct Helpers {
    git: Arc<dyn GitWork>,
    links: Arc<Links>,
}

/// Opens the front door at `listen` (such as `127.0.0.1:7777`), for agents
/// whose tokens are kept in the data folder `data`, on a repository whose
/// shared branch is `branch` and whose git work `git` does, and hands back the
/// helpers it reaches, for the flow's parts.
pub fn open(
    listen: &str,
    data: PathBuf,
    branch: &str,
    git: Arc<dyn GitWork>,
) -> Result<(Door, Arc<Helpers>), Fault> {
    let http = tiny_http::Server::http(listen)
        .map_err(|e| Fault(format!("could not listen at {listen}: {e}")))?;
    let links = Arc::new(Links::default());
    let helpers = Arc::new(Helpers {
        git,
        links: links.clone(),
    });
    Ok((
        Door {
            http,
            data,
            branch: branch.to_string(),
            links,
        },
        helpers,
    ))
}

impl Door {
    /// The address the door listens at, with the port it was given.
    pub fn address(&self) -> String {
        self.http.server_addr().to_string()
    }

    fn handle(&self, flow: &Flow, mut request: tiny_http::Request) {
        let (status, body) = self.answer(flow, &mut request);
        let json = Header::from_bytes("Content-Type", "application/json").expect("a valid header");
        // An agent that hung up gets no answer, and nothing else is lost.
        let _ = request.respond(
            Response::from_data(body)
                .with_status_code(status)
                .with_header(json),
        );
    }

    fn answer(&self, flow: &Flow, request: &mut tiny_http::Request) -> (u16, Vec<u8>) {
        if *request.method() != Method::Post {
            return problem(405, "the front door takes only POST requests");
        }
        let header = |name: &str| {
            request
                .headers()
                .iter()
                .find(|header| header.field.as_str().as_str().eq_ignore_ascii_case(name))
                .map(|header| header.value.as_str().to_string())
        };
        let named = header(AGENT_HEADER);
        let token = header("Authorization")
            .and_then(|value| value.strip_prefix("Bearer ").map(str::to_string));
        // The name and the token must agree, so no agent can act as another, even with its token.
        let agent = match token.map(|token| agents::whose(&self.data, &token)) {
            Some(Ok(Some(agent))) if named.as_deref() == Some(agent.0.as_str()) => agent,
            Some(Err(fault)) => {
                eprintln!("landfall: could not read the agents: {fault}");
                return problem(500, &fault.0);
            }
            _ => {
                eprintln!(
                    "landfall: refused a request whose token is missing or is not the named agent's"
                );
                return problem(401, "the token is missing or is not the named agent's");
            }
        };
        let mut body = Vec::new();
        if let Err(e) = request.as_reader().read_to_end(&mut body) {
            return problem(400, &format!("could not read the request: {e}"));
        }
        match request.url() {
            "/ask" => self.ask(flow, &agent, &body),
            "/helper/hello" => self.hello(&agent),
            "/helper/next" => self.next(&agent, &body),
            "/helper/answer" => self.answered(&agent, &body),
            _ => problem(404, "the front door has no such address"),
        }
    }

    fn ask(&self, flow: &Flow, agent: &AgentName, body: &[u8]) -> (u16, Vec<u8>) {
        let request = match serde_json::from_slice::<Sent>(body)
            .map_err(|e| Fault(format!("the request is not one of the five: {e}")))
            .and_then(Sent::request)
        {
            Ok(request) => request,
            Err(fault) => return problem(400, &fault.0),
        };
        let what = asked(&request);
        match flow.handle(agent, request) {
            Ok(reply) => {
                let said = Said::from(reply);
                eprintln!("landfall: {} asked to {what}: {}", agent.0, outcome(&said));
                (200, serde_json::to_vec(&said).expect("plain values"))
            }
            Err(fault) => {
                eprintln!("landfall: {} asked to {what}: it failed: {fault}", agent.0);
                problem(500, &fault.0)
            }
        }
    }

    fn hello(&self, agent: &AgentName) -> (u16, Vec<u8>) {
        let session = self.links.next.fetch_add(1, Ordering::SeqCst);
        // A new helper for the agent takes over, and calls the old one held fail at once.
        self.links.lock().insert(
            agent.clone(),
            Link {
                session,
                seen: Instant::now(),
                calls: VecDeque::new(),
                answers: HashMap::new(),
                held: None,
            },
        );
        self.links.changed.notify_all();
        eprintln!("landfall: {}'s helper started", agent.0);
        let hello = Hello {
            branch: self.branch.clone(),
            session,
        };
        (200, serde_json::to_vec(&hello).expect("plain values"))
    }

    fn next(&self, agent: &AgentName, body: &[u8]) -> (u16, Vec<u8>) {
        let Ok(Next { session }) = serde_json::from_slice(body) else {
            return problem(400, "the request for a call names no session");
        };
        let deadline = Instant::now() + POLL;
        let mut links = self.links.lock();
        loop {
            let Some(link) = links.get_mut(agent).filter(|link| link.session == session) else {
                return problem(
                    409,
                    "another helper for this agent started, so this one stops",
                );
            };
            let now = Instant::now();
            link.seen = now;
            if let Some((id, call)) = link.calls.pop_front() {
                let numbered = Numbered { id, call };
                return (200, serde_json::to_vec(&numbered).expect("plain values"));
            }
            if now >= deadline {
                return (204, vec![]);
            }
            links = self
                .links
                .changed
                .wait_timeout(links, (deadline - now).min(LOOK_AGAIN))
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
    }

    fn answered(&self, agent: &AgentName, body: &[u8]) -> (u16, Vec<u8>) {
        let Ok(Answered { session, id, done }) = serde_json::from_slice(body) else {
            return problem(400, "the answer is not in the helper's form");
        };
        let mut links = self.links.lock();
        match links.get_mut(agent).filter(|link| link.session == session) {
            Some(link) => {
                link.answers.insert(id, done);
                self.links.changed.notify_all();
                (200, b"{}".to_vec())
            }
            None => problem(
                409,
                "another helper for this agent started, so this answer is dropped",
            ),
        }
    }
}

impl FrontDoor for Door {
    fn serve(&self, flow: &Flow) -> Result<(), Fault> {
        std::thread::scope(|threads| {
            for request in self.http.incoming_requests() {
                // Each request has a thread of its own, since a wait for news or a landing can take long.
                threads.spawn(|| self.handle(flow, request));
            }
        });
        Ok(())
    }
}

impl Helpers {
    /// Hands `call` to the helper of `agent` and waits for its answer, while the helper is there.
    fn call(&self, agent: &AgentName, call: Call) -> Result<(u64, Done), Fault> {
        let links = &self.links;
        let mut held = links.lock();
        let Some(link) = held
            .get_mut(agent)
            .filter(|link| link.seen.elapsed() < GONE)
        else {
            return Err(Fault(format!("{}'s helper is not connected", agent.0)));
        };
        let session = link.session;
        let id = links.next.fetch_add(1, Ordering::SeqCst);
        link.calls.push_back((id, call));
        links.changed.notify_all();
        loop {
            let Some(link) = held.get_mut(agent).filter(|link| link.session == session) else {
                return Err(Fault(format!("{}'s helper started again", agent.0)));
            };
            if let Some(done) = link.answers.remove(&id) {
                return Ok((session, done));
            }
            if link.seen.elapsed() >= GONE {
                link.calls.retain(|(waiting, _)| *waiting != id);
                return Err(Fault(format!("{}'s helper stopped answering", agent.0)));
            }
            held = links
                .changed
                .wait_timeout(held, LOOK_AGAIN)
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
        let held = self
            .links
            .lock()
            .get(agent)
            .and_then(|link| link.held.clone());
        let pack = if held.as_ref() == Some(at) {
            vec![]
        } else {
            self.git.pack(at, held.as_ref())?
        };
        let (session, done) = self.call(agent, call(wire::pack(&pack)))?;
        if !matches!(done, Done::Fault(_))
            && let Some(link) = self
                .links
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

impl AgentFiles for Helpers {
    fn give(&self, agent: &AgentName, at: &CommitId) -> Result<Folder, Fault> {
        let done = self.call_at(agent, at, |pack| Call::Give {
            at: at.0.clone(),
            pack,
        })?;
        wire::expect(done, |done| match done {
            Done::Folder(folder) => Some(Folder(folder)),
            _ => None,
        })
    }

    fn handed_in(&self, agent: &AgentName) -> Result<CommitId, Fault> {
        wire::expect(self.done(agent, Call::HandedIn)?, |done| match done {
            Done::Commit(commit) => Some(CommitId(commit)),
            _ => None,
        })
    }

    fn content(&self, agent: &AgentName, path: &str) -> Result<Option<String>, Fault> {
        let call = Call::Content {
            path: path.to_string(),
        };
        wire::expect(self.done(agent, call)?, |done| match done {
            Done::Content(content) => Some(content),
            _ => None,
        })
    }
}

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

impl CheckRunner for Helpers {
    fn checks(&self, agent: &AgentName) -> Result<Vec<CheckName>, Fault> {
        names(self.done(agent, Call::Checks)?)
    }

    fn run_in_folder(&self, agent: &AgentName, check: &CheckName) -> Result<CheckRun, Fault> {
        let call = Call::RunInFolder {
            check: check.0.clone(),
        };
        run(self.done(agent, call)?)
    }

    // The flow's pack assumes the helper holds the shared branch it merged onto, which a helper
    // that started before other landings lacks, so the pack sent is the one this side knows it needs.
    fn checks_on(
        &self,
        agent: &AgentName,
        at: &CommitId,
        _pack: &[u8],
    ) -> Result<Vec<CheckName>, Fault> {
        names(self.call_at(agent, at, |pack| Call::ChecksOn {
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
        run(self.call_at(agent, at, |pack| Call::RunOn {
            check: check.0.clone(),
            at: at.0.clone(),
            pack,
        })?)
    }
}

fn problem(status: u16, words: &str) -> (u16, Vec<u8>) {
    (status, words.as_bytes().to_vec())
}

/// What was asked, for a log line, with no name of a check and no content.
fn asked(request: &landfall_core::Request) -> &'static str {
    use landfall_core::Request;
    match request {
        Request::StartWork => "start work",
        Request::RunCheck(_) => "run checks",
        Request::Done(_) => "hand in its work",
        Request::State => "see the state",
        Request::WaitForNews => "wait for news",
    }
}

/// How a request ended, for a log line, with nothing a check printed and no file's content.
fn outcome(said: &Said) -> String {
    use crate::wire::Told;
    let answer = match &said.answer {
        Told::Started { .. } => "started".to_string(),
        Told::Checks { checks } => format!(
            "{} of {} checks passed",
            checks.iter().filter(|check| check.passed).count(),
            checks.len()
        ),
        Told::Landed { commit } => format!("landed as {commit}"),
        Told::Clash { .. } => "not landed, a clash".to_string(),
        Told::CheckFailed { .. } => "not landed, a check failed".to_string(),
        Told::State { .. } => "answered".to_string(),
        Told::News { news } => format!("{} pieces of news", news.len()),
        Told::Refused { .. } => "refused".to_string(),
    };
    if said.news.is_empty() {
        answer
    } else {
        format!("{answer}, and news handed over: {}", said.news.len())
    }
}
