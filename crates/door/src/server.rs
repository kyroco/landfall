//! The server's web front door. It takes the five requests over HTTP, each
//! with an agent's name, and hands them to the flow. It also passes the
//! helpers' own requests, under the same check of the name, to the link to the
//! helpers, which it is handed and does not own. It listens on this machine
//! only: the lock at Cloudflare's edge decides who reaches it (ADR-0023).

use std::collections::HashMap;
use std::io::Read;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use landfall_core::{AgentName, Fault, Flow, FrontDoor};
use tiny_http::{Header, Method, Response};

use crate::link::{HelperLink, Hi, Next, WIRE, Waited};
use crate::wire::{Said, Sent, Ticket};

/// The header naming the agent a request is from.
pub const AGENT_HEADER: &str = "Landfall-Agent";

/// What the server answers a request it turns away for its name, which setup also looks for to tell Landfall's answer from Cloudflare's.
pub const REFUSED: &str =
    "the request names no agent, or the agent's name is not only letters, digits, - and _";
/// The largest body a request may carry, far above any pack of an agent's
/// work, so a request claiming more is refused before any of it is read.
const LARGEST_BODY: usize = 1 << 30;
/// How long a request waits for its answer before the server says the work goes
/// on, well under the 100 seconds after which Cloudflare cuts a request off.
pub const HOLD: Duration = Duration::from_secs(20);
/// How long an answer is kept for a helper that lost its connection before it took it.
const KEPT: Duration = Duration::from_secs(600);

/// The front door on the server: it listens at one address.
pub struct WebDoor {
    http: tiny_http::Server,
    link: Arc<HelperLink>,
    asked: Arc<Asked>,
}

/// Each request under its agent and ticket, with the time its answer came, its status and its body.
type Requests = HashMap<(AgentName, String), Option<(Instant, u16, Vec<u8>)>>;

/// Each request an agent's helper made, under the ticket the helper gave it,
/// with its answer once the flow gave one.
#[derive(Default)]
struct Asked {
    requests: Mutex<Requests>,
    answered: Condvar,
}

impl Asked {
    fn lock(&self) -> MutexGuard<'_, Requests> {
        // The requests stay whole after a panic elsewhere, so keep using them.
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Notes the request with `ticket`, and says whether it is new, so it is done only once.
    fn begin(&self, agent: &AgentName, ticket: &str) -> bool {
        let mut requests = self.lock();
        requests.retain(|_, answer| answer.as_ref().is_none_or(|(at, _, _)| at.elapsed() < KEPT));
        let key = (agent.clone(), ticket.to_string());
        if requests.contains_key(&key) {
            return false;
        }
        requests.insert(key, None);
        true
    }

    fn end(&self, agent: &AgentName, ticket: &str, status: u16, body: Vec<u8>) {
        let key = (agent.clone(), ticket.to_string());
        self.lock()
            .insert(key, Some((Instant::now(), status, body)));
        self.answered.notify_all();
    }

    /// The answer to the request with `ticket` once it comes within `HOLD`, or
    /// that the work goes on, or that the server knows no such request.
    fn wait(&self, agent: &AgentName, ticket: &str) -> (u16, Vec<u8>) {
        let key = (agent.clone(), ticket.to_string());
        let deadline = Instant::now() + HOLD;
        let mut requests = self.lock();
        loop {
            match requests.get(&key) {
                None => {
                    return problem(
                        410,
                        "the server knows no such request, as after it started again",
                    );
                }
                Some(Some((_, status, body))) => return (*status, body.clone()),
                Some(None) => {}
            }
            let now = Instant::now();
            if now >= deadline {
                return (202, vec![]);
            }
            requests = self
                .answered
                .wait_timeout(requests, deadline - now)
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
    }
}

/// What the front door does with one request.
enum Handled {
    Now(u16, Vec<u8>),
    /// A new request of the five, to do under its ticket.
    Begin(AgentName, String, Vec<u8>),
}

/// Opens the front door at `listen` (such as `127.0.0.1:7777`), an address of
/// this machine only, passing the helpers' requests to `link`.
pub fn open(listen: &str, link: Arc<HelperLink>) -> Result<WebDoor, Fault> {
    // Nothing here checks who is asking, so only this machine and the tunnel it runs may reach the door.
    if !listen
        .parse::<std::net::SocketAddr>()
        .is_ok_and(|address| address.ip().is_loopback())
    {
        return Err(Fault(format!(
            "{listen} is not an address of this machine only, such as 127.0.0.1:7777; Landfall listens only there, behind the lock at Cloudflare's edge"
        )));
    }
    let http = tiny_http::Server::http(listen)
        .map_err(|e| Fault(format!("could not listen at {listen}: {e}")))?;
    Ok(WebDoor {
        http,
        link,
        asked: Arc::default(),
    })
}

impl WebDoor {
    /// The address the door listens at, with the port it was given.
    pub fn address(&self) -> String {
        self.http.server_addr().to_string()
    }

    fn handle(&self, flow: &Flow, mut request: tiny_http::Request) {
        match self.answer(&mut request) {
            Ok(Handled::Now(status, body)) | Err((status, body)) => respond(request, status, body),
            Ok(Handled::Begin(agent, ticket, body)) => {
                // The answer goes out within the hold from a thread of its own, while this one does the work.
                let asked = self.asked.clone();
                let (waiting, on) = (agent.clone(), ticket.clone());
                std::thread::spawn(move || {
                    let (status, body) = asked.wait(&waiting, &on);
                    respond(request, status, body);
                });
                let (status, body) = self.ask(flow, &agent, &body);
                self.asked.end(&agent, &ticket, status, body);
            }
        }
    }

    /// What to do with `request`, or the problem to answer at once.
    fn answer(&self, request: &mut tiny_http::Request) -> Result<Handled, (u16, Vec<u8>)> {
        if *request.method() != Method::Post {
            return Err(problem(405, "the front door takes only POST requests"));
        }
        // Checked on the length the request claims, before the name, so a request from anyone is refused unread.
        if request
            .body_length()
            .is_some_and(|length| length > LARGEST_BODY)
        {
            eprintln!("landfall: refused a request whose body is too large");
            return Err(problem(
                413,
                "the request's body is larger than the front door takes",
            ));
        }
        let header = |name: &str| {
            request
                .headers()
                .iter()
                .find(|header| header.field.as_str().as_str().eq_ignore_ascii_case(name))
                .map(|header| header.value.as_str().to_string())
        };
        // A browser marks every POST with Origin, and a page on this machine could otherwise reach the door with no key; the helper and the tunnel never send one (ADR-0023).
        if header("Origin").is_some() {
            eprintln!("landfall: refused a request a web browser sent");
            return Err(problem(
                403,
                "the front door takes no request from a web browser",
            ));
        }
        // Whoever reached the door came through the lock, and is trusted to give its own name (ADR-0023).
        let agent = match header(AGENT_HEADER) {
            Some(name) if fits(&name) => AgentName(name),
            _ => {
                eprintln!("landfall: refused a request whose agent has no fit name");
                return Err(problem(401, REFUSED));
            }
        };
        let mut body = Vec::new();
        // A body sent in pieces names no length up front, so it is cut off one byte past the largest taken.
        if let Err(e) =
            Read::take(request.as_reader(), LARGEST_BODY as u64 + 1).read_to_end(&mut body)
        {
            return Err(problem(400, &format!("could not read the request: {e}")));
        }
        if body.len() > LARGEST_BODY {
            return Err(problem(
                413,
                "the request's body is larger than the front door takes",
            ));
        }
        let (status, body) = match request.url() {
            "/ask" => {
                let Ok(Ticket { ticket }) = serde_json::from_slice(&body) else {
                    return Err(problem(
                        400,
                        "the request carries no ticket; use a helper of the same version as the server",
                    ));
                };
                if self.asked.begin(&agent, &ticket) {
                    return Ok(Handled::Begin(agent, ticket, body));
                }
                // The helper sent it again after it lost the answer, so it gets the answer of the first.
                self.asked.wait(&agent, &ticket)
            }
            "/answer" => match serde_json::from_slice(&body) {
                Ok(Ticket { ticket }) => self.asked.wait(&agent, &ticket),
                Err(_) => problem(400, "the request for an answer names no ticket"),
            },
            "/helper/hello" => self.hello(&agent, &body),
            "/helper/next" => self.next(&agent, &body),
            "/helper/answer" => self.answered(&agent, &body),
            _ => problem(404, "the front door has no such address"),
        };
        Ok(Handled::Now(status, body))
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
                // A fault's words can quote a file or name a path, so only the agent sees them.
                eprintln!("landfall: {} asked to {what}: it failed", agent.0);
                problem(500, &fault.0)
            }
        }
    }

    fn hello(&self, agent: &AgentName, body: &[u8]) -> (u16, Vec<u8>) {
        if !serde_json::from_slice::<Hi>(body).is_ok_and(|hi| hi.wire == WIRE) {
            eprintln!("landfall: refused {}'s helper of another version", agent.0);
            return problem(
                426,
                "this helper is of another version than the server; install the same version of Landfall on both, then start the helper again",
            );
        }
        let hello = self.link.hello(agent);
        (200, serde_json::to_vec(&hello).expect("plain values"))
    }

    fn next(&self, agent: &AgentName, body: &[u8]) -> (u16, Vec<u8>) {
        let Ok(Next { session, holds }) = serde_json::from_slice(body) else {
            return problem(400, "the request for a call names no session");
        };
        match self.link.next(agent, session, &holds) {
            Waited::Call(numbered) => (200, serde_json::to_vec(&numbered).expect("plain values")),
            Waited::Nothing => (204, vec![]),
            Waited::TakenOver => problem(409, "another helper for this agent started"),
            Waited::Unknown => problem(410, "the server knows no helper for this agent"),
        }
    }

    fn answered(&self, agent: &AgentName, body: &[u8]) -> (u16, Vec<u8>) {
        let Ok(answered) = serde_json::from_slice(body) else {
            return problem(400, "the answer is not in the helper's form");
        };
        if self.link.answered(agent, answered) {
            (200, b"{}".to_vec())
        } else {
            problem(
                409,
                "this helper is no longer the one in use, so its answer is dropped",
            )
        }
    }
}

impl FrontDoor for WebDoor {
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

/// Whether `name` can be an agent's name: letters, digits, - and _, starting with a letter or digit.
fn fits(name: &str) -> bool {
    name.chars()
        .next()
        .is_some_and(|first| first.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn respond(request: tiny_http::Request, status: u16, body: Vec<u8>) {
    let json = Header::from_bytes("Content-Type", "application/json").expect("a valid header");
    let response = Response::from_data(body)
        .with_status_code(status)
        .with_header(json);
    // An agent that hung up gets no answer, and nothing else is lost.
    let _ = request.respond(response);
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
        Told::RunChecks { .. } => "not landed, checks to run".to_string(),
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
