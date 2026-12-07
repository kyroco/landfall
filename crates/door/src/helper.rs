//! The helper's side of the front door. It runs beside one agent, on the
//! agent's own machine. It carries the agent's requests from the command line
//! to the server with the agent's token, and answers the server's calls about
//! the agent's folder and checks with the parts this machine has.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use landfall_core::{AgentFiles, AgentName, CheckName, CheckRunner, CommitId, Fault, GitWork};
use ureq::tls::{RootCerts, TlsConfig};

use crate::server::{AGENT_HEADER, Answered, Hello, Next, Numbered, POLL};
use crate::wire::{self, Ask, Back, Call, Done, Said, Sent};

/// Opens the git part on a folder, so the helper can pack the agent's new commits.
pub type OpenGit = Box<dyn Fn(&Path) -> Result<Arc<dyn GitWork>, Fault> + Send + Sync>;

/// A helper that the server knows, before it serves.
pub struct Helper {
    server: String,
    authorization: String,
    http: ureq::Agent,
    agent: AgentName,
    branch: String,
    session: u64,
}

/// The parts the helper answers the server's calls with.
pub struct Local {
    pub files: Arc<dyn AgentFiles>,
    pub runner: Arc<dyn CheckRunner>,
    pub open_git: OpenGit,
}

/// The folder the server last gave the agent, and the commit it held then.
type Given = Mutex<Option<(PathBuf, CommitId)>>;

impl Helper {
    /// Tells the server at `server` (such as `https://landfall.example.com`)
    /// that the agent named `name`, whose token is `token`, has a helper now.
    /// The error is one sentence for the agent.
    pub fn connect(server: &str, name: &str, token: &str) -> Result<Helper, String> {
        let http = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .tls_config(
                TlsConfig::builder()
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            )
            .build()
            .into();
        let mut helper = Helper {
            server: server.trim_end_matches('/').to_string(),
            authorization: format!("Bearer {token}"),
            http,
            agent: AgentName(name.to_string()),
            branch: String::new(),
            session: 0,
        };
        let hello: Hello = serde_json::from_slice(&helper.post("/helper/hello", b"{}")?)
            .map_err(|_| helper.garbled())?;
        helper.branch = hello.branch;
        helper.session = hello.session;
        Ok(helper)
    }

    /// The agent this helper serves.
    pub fn agent(&self) -> &AgentName {
        &self.agent
    }

    /// The name of the repository's shared branch.
    pub fn branch(&self) -> &str {
        &self.branch
    }

    /// Answers the server's calls with `local`, and the agent's requests made on
    /// the command line through the socket at `socket`, until the server says
    /// this helper's token was taken away or another helper took over.
    pub fn serve(self, local: Local, socket: &Path) -> Result<(), Fault> {
        let _ = std::fs::remove_file(socket);
        if let Some(folder) = socket.parent() {
            std::fs::create_dir_all(folder)
                .map_err(|e| Fault(format!("could not make the socket's folder: {e}")))?;
        }
        let listener = UnixListener::bind(socket).map_err(|e| {
            Fault(format!(
                "could not open the socket at {}: {e}",
                socket.display()
            ))
        })?;
        let helper = Arc::new(self);
        let local = Arc::new(local);
        let given: Arc<Given> = Arc::default();
        {
            let (helper, local, given) = (helper.clone(), local.clone(), given.clone());
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let (helper, local, given) = (helper.clone(), local.clone(), given.clone());
                    std::thread::spawn(move || helper.talk(stream, &local, &given));
                }
            });
        }
        eprintln!("landfall helper: serving {}", helper.agent.0);
        helper.answer_calls(&local, &given)
    }

    /// Asks the server for calls, and answers each on a thread of its own, so a
    /// long check never holds up a quick call.
    fn answer_calls(self: &Arc<Self>, local: &Arc<Local>, given: &Arc<Given>) -> Result<(), Fault> {
        let next = serde_json::to_vec(&Next {
            session: self.session,
        })
        .expect("plain values");
        loop {
            let response = self
                .http
                .post(format!("{}/helper/next", self.server))
                .header("Authorization", &self.authorization)
                .header(AGENT_HEADER, &self.agent.0)
                .config()
                .timeout_global(Some(POLL * 3))
                .build()
                .send(&next[..]);
            let mut response = match response {
                Ok(response) => response,
                Err(e) => {
                    eprintln!("landfall helper: could not reach the server, trying again: {e}");
                    std::thread::sleep(Duration::from_secs(2));
                    continue;
                }
            };
            match response.status().as_u16() {
                200 => {}
                204 => continue,
                401 => {
                    return Err(Fault(
                        "the server refused this agent's token, so the helper stops".to_string(),
                    ));
                }
                409 => {
                    return Err(Fault(
                        "another helper for this agent started, so this one stops".to_string(),
                    ));
                }
                status => {
                    eprintln!("landfall helper: the server answered {status}, trying again");
                    std::thread::sleep(Duration::from_secs(2));
                    continue;
                }
            }
            let numbered = response.body_mut().read_to_vec().ok();
            let Some(Numbered { id, call }) =
                numbered.and_then(|body| serde_json::from_slice(&body).ok())
            else {
                eprintln!("landfall helper: a call came in a form it cannot read");
                continue;
            };
            let (helper, local, given) = (self.clone(), local.clone(), given.clone());
            std::thread::spawn(move || {
                let kind = call.kind();
                let done = helper.do_call(call, &local, &given);
                let ended = if matches!(done, Done::Fault(_)) {
                    "failed"
                } else {
                    "done"
                };
                eprintln!("landfall helper: the server asked to {kind}: {ended}");
                let answered = Answered {
                    session: helper.session,
                    id,
                    done,
                };
                let body = serde_json::to_vec(&answered).expect("plain values");
                if let Err(problem) = helper.post("/helper/answer", &body) {
                    eprintln!("landfall helper: could not hand an answer back: {problem}");
                }
            });
        }
    }

    fn do_call(&self, call: Call, local: &Local, given: &Given) -> Done {
        let agent = &self.agent;
        let unpacked = |pack: &str| wire::unpack(pack);
        match call {
            Call::Give { at, pack } => {
                let at = CommitId(at);
                let folder =
                    unpacked(&pack).and_then(|pack| local.files.give_with(agent, &at, &pack));
                if let Ok(folder) = &folder {
                    *lock(given) = Some((PathBuf::from(&folder.0), at));
                }
                Done::folder(folder)
            }
            Call::HandedIn => Done::commit(local.files.handed_in(agent)),
            Call::Content { path } => Done::content(local.files.content(agent, &path)),
            Call::Checks => Done::names(local.runner.checks(agent)),
            Call::RunInFolder { check } => {
                Done::run(local.runner.run_in_folder(agent, &CheckName(check)))
            }
            Call::ChecksOn { at, pack } => Done::names(
                unpacked(&pack)
                    .and_then(|pack| local.runner.checks_on(agent, &CommitId(at), &pack)),
            ),
            Call::RunOn { check, at, pack } => Done::run(unpacked(&pack).and_then(|pack| {
                local
                    .runner
                    .run_on(agent, &CheckName(check), &CommitId(at), &pack)
            })),
        }
    }

    /// Takes one request from the command line and writes back its answer.
    fn talk(&self, stream: UnixStream, local: &Local, given: &Given) {
        let mut line = String::new();
        if BufReader::new(&stream).read_line(&mut line).is_err() {
            return;
        }
        let back = match serde_json::from_str::<Ask>(&line) {
            Ok(ask) => self.carry(ask, local, given),
            Err(_) => Back::Problem(
                "The helper could not read that request; use a landfall command of the same version as the helper.".to_string(),
            ),
        };
        let mut out = serde_json::to_vec(&back).expect("plain values");
        out.push(b'\n');
        // A command line that hung up gets no answer, and nothing else is lost.
        let _ = (&stream).write_all(&out);
    }

    /// Carries one request to the server, with the agent's new commits for "I am done".
    fn carry(&self, ask: Ask, local: &Local, given: &Given) -> Back {
        let what = match &ask {
            Ask::StartWork => "start work",
            Ask::RunCheck { .. } => "run checks",
            Ask::Done => "hand in its work",
            Ask::State => "see the state",
            Ask::WaitForNews => "wait for news",
        };
        let pack = match ask {
            Ask::Done => match self.new_commits(local, given) {
                Ok(pack) => Some(wire::pack(&pack)),
                Err(problem) => return Back::Problem(problem),
            },
            _ => None,
        };
        let sent = serde_json::to_vec(&Sent { ask, pack }).expect("plain values");
        let back = match self.post("/ask", &sent) {
            Ok(body) => match serde_json::from_slice::<Said>(&body) {
                Ok(said) => Back::Reply(said),
                Err(_) => Back::Problem(self.garbled()),
            },
            Err(problem) => Back::Problem(problem),
        };
        let ended = if matches!(back, Back::Problem(_)) {
            "a problem"
        } else {
            "answered"
        };
        eprintln!("landfall helper: the agent asked to {what}: {ended}");
        back
    }

    /// A git pack of the commits the agent made in its folder since the server gave it.
    fn new_commits(&self, local: &Local, given: &Given) -> Result<Vec<u8>, String> {
        let Some((folder, at)) = lock(given).clone() else {
            return Err(
                "This helper has given the agent no folder, so there is no work to hand in; start work first.".to_string(),
            );
        };
        let fault = |fault: Fault| {
            format!(
                "The helper could not pack the commits in the folder: {fault}; check that the folder is a git repository with your commits, then say done again."
            )
        };
        let head = local.files.handed_in(&self.agent).map_err(fault)?;
        if head == at {
            return Err(
                "Your folder has no new commits, so there is nothing to hand in; commit your work in the folder, then say done again.".to_string(),
            );
        }
        let git = (local.open_git)(&folder).map_err(fault)?;
        git.pack(&head, Some(&at)).map_err(fault)
    }

    /// Posts `body` to the server's `address` with the agent's token, and hands
    /// back the answer's body, or one sentence for the agent saying what went wrong.
    fn post(&self, address: &str, body: &[u8]) -> Result<Vec<u8>, String> {
        let response = self
            .http
            .post(format!("{}{address}", self.server))
            .header("Authorization", &self.authorization)
            .header(AGENT_HEADER, &self.agent.0)
            .header("Content-Type", "application/json")
            .send(body);
        let mut response = response.map_err(|e| {
            format!(
                "The helper could not reach the Landfall server at {}: {e}; check that the server is running and the address is right, then try again.",
                self.server
            )
        })?;
        let status = response.status().as_u16();
        let body = response.body_mut().read_to_vec().map_err(|e| {
            format!("The helper lost the server's answer on the way: {e}; try again.")
        })?;
        match status {
            200 => Ok(body),
            401 => Err(
                "The server refused this agent's token because it is missing, is not this agent's, or was taken away; ask the person who runs Landfall for this agent's token and start the helper with it.".to_string(),
            ),
            _ => Err(format!(
                "The server could not do that: {}; try again, and if it fails the same way, tell the person who runs Landfall.",
                String::from_utf8_lossy(&body).trim_end_matches('.')
            )),
        }
    }

    fn garbled(&self) -> String {
        format!(
            "The server at {} answered in a form this helper cannot read; check that the helper and the server are the same version of Landfall.",
            self.server
        )
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // The folder kept here stays whole after a panic elsewhere, so keep using it.
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
