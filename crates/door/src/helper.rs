//! The helper's side of the front door. It runs beside one agent, on the
//! agent's own machine. It carries the agent's requests from the command line
//! to the server with the agent's name, and answers the server's calls about
//! the agent's folder and checks with the parts this machine has.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use landfall_core::{AgentFiles, AgentName, CheckName, CheckRunner, CommitId, Fault, GitWork};
use ureq::tls::{RootCerts, TlsConfig};

use crate::link::{Answered, Hello, Hi, Next, Numbered, POLL, WIRE};
use crate::server::{AGENT_HEADER, HOLD, REFUSED};
use crate::wire::{self, Ask, Back, Call, Done, Said, Sent, Ticket, Told};

/// How long the helper keeps trying to reach the server again after it lost it
/// partway through a request, before it tells the agent.
const LOST: Duration = Duration::from_secs(120);

/// Opens the git part on a folder, so the helper can pack the agent's new commits.
pub type OpenGit = Box<dyn Fn(&Path) -> Result<Arc<dyn GitWork>, Fault> + Send + Sync>;

/// A helper that the server knows, before it serves.
pub struct Helper {
    server: String,
    http: ureq::Agent,
    agent: AgentName,
    branch: String,
    /// The server numbers each hello, and a server started again needs a new one.
    session: AtomicU64,
    /// How many folders this helper has given, so a request can tell whether it made one.
    gives: AtomicU64,
    /// How many requests this helper has sent, for each request's ticket.
    sent: AtomicU64,
    /// The calls taken and not yet answered, so the server hands out again only one that was lost.
    holds: Mutex<Vec<u64>>,
}

/// Opens the socket at `socket` that the agent's commands talk to, before the
/// helper says hello, so a helper that cannot serve never takes over from one
/// that can. The error is one sentence for the agent.
pub fn listen(socket: &Path) -> Result<UnixListener, String> {
    if UnixStream::connect(socket).is_ok() {
        return Err(format!(
            "A helper already answers at {}; use it, or stop it and start this one again.",
            socket.display()
        ));
    }
    // A socket left by a helper that stopped answers nothing, so it is cleared.
    let _ = std::fs::remove_file(socket);
    socket
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| UnixListener::bind(socket))
        .map_err(|e| {
            format!(
                "The helper could not open its socket at {} ({e}); give --socket a path in a folder you can write to, then start the helper again.",
                socket.display()
            )
        })
}

/// The parts the helper answers the server's calls with.
pub struct Local {
    pub files: Arc<dyn AgentFiles>,
    pub runner: Arc<dyn CheckRunner>,
    pub open_git: OpenGit,
    /// Where the helper keeps the folder it last gave and that folder's first
    /// commit, so a helper started again can still hand the agent's work in.
    pub given_at: PathBuf,
}

/// The folder the server last gave the agent, and the commit it held then.
type Given = Mutex<Option<(PathBuf, CommitId)>>;

impl Helper {
    /// Tells the server at `server` (such as `https://landfall.example.com`)
    /// that the agent named `name` has a helper now. The machine key the lock
    /// asks for is added on the way by the cloud's proxy, never by the helper.
    /// The error is one sentence for the agent.
    pub fn connect(server: &str, name: &str) -> Result<Helper, String> {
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
            http,
            agent: AgentName(name.to_string()),
            branch: String::new(),
            session: AtomicU64::new(0),
            gives: AtomicU64::new(0),
            sent: AtomicU64::new(0),
            holds: Mutex::new(vec![]),
        };
        helper.branch = helper.hello()?;
        Ok(helper)
    }

    /// Says hello to the server, keeps the session it numbers, and hands back the shared branch's name.
    fn hello(&self) -> Result<String, String> {
        let hi = serde_json::to_vec(&Hi { wire: WIRE }).expect("plain values");
        let hello: Hello = serde_json::from_slice(&self.post("/helper/hello", &hi)?)
            .map_err(|_| self.garbled())?;
        self.session.store(hello.session, Ordering::SeqCst);
        // A new session starts with no calls, and the server may number them afresh.
        lock(&self.holds).clear();
        Ok(hello.branch)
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
    /// the command line through `listener`, until another helper
    /// for the same agent takes over. The error is one sentence for the agent.
    pub fn serve(self, local: Local, listener: UnixListener) -> Result<(), String> {
        let helper = Arc::new(self);
        // A helper started again picks up the folder the last one gave, so its work can still be handed in.
        let given: Arc<Given> = Arc::new(Mutex::new(read_given(&local.given_at)));
        let local = Arc::new(local);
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
    fn answer_calls(
        self: &Arc<Self>,
        local: &Arc<Local>,
        given: &Arc<Given>,
    ) -> Result<(), String> {
        let mut refused = false;
        loop {
            let next = serde_json::to_vec(&Next {
                session: self.session.load(Ordering::SeqCst),
                holds: lock(&self.holds).clone(),
            })
            .expect("plain values");
            let response = self
                .http
                .post(format!("{}/helper/next", self.server))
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
                200 => refused = false,
                204 => continue,
                // The helper stays, so each request the agent makes is told why it is refused and what to do.
                401 => {
                    if !refused {
                        eprintln!(
                            "landfall helper: the request was refused at the lock or for the agent's name"
                        );
                        refused = true;
                    }
                    std::thread::sleep(POLL);
                    continue;
                }
                409 => {
                    return Err(
                        "Another helper for this agent started, so this one stopped; use that helper, or stop it and start this one again.".to_string(),
                    );
                }
                // The server started again and knows no helper, so this one says hello again.
                410 => {
                    eprintln!(
                        "landfall helper: the server started again, so the helper says hello again"
                    );
                    if self.hello().is_err() {
                        std::thread::sleep(Duration::from_secs(2));
                    }
                    continue;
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
            lock(&self.holds).push(id);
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
                    session: helper.session.load(Ordering::SeqCst),
                    id,
                    done,
                };
                let body = serde_json::to_vec(&answered).expect("plain values");
                if helper.through("/helper/answer", &body).is_err() {
                    eprintln!("landfall helper: could not hand an answer back");
                }
                lock(&helper.holds).retain(|held| *held != id);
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
                    let folder = PathBuf::from(&folder.0);
                    write_given(&local.given_at, &folder, &at);
                    *lock(given) = Some((folder, at));
                    self.gives.fetch_add(1, Ordering::SeqCst);
                }
                Done::folder(folder)
            }
            Call::HandedIn => Done::commit(local.files.handed_in(agent)),
            Call::Content { path } => Done::content(local.files.content(agent, &path)),
            Call::Contents { paths } => Done::contents(local.files.contents(agent, &paths)),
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
        let gives = self.gives.load(Ordering::SeqCst);
        let starting = matches!(ask, Ask::StartWork);
        if starting
            && let Some(problem) = self.not_handed_in(local, given).or_else(|| in_use(given))
        {
            return Back::Problem(problem);
        }
        let mut handing_in = None;
        let pack = match ask {
            Ask::Done => match self.new_commits(local, given) {
                Ok((head, pack)) => {
                    handing_in = Some(head);
                    Some(wire::pack(&pack))
                }
                Err(problem) => return Back::Problem(problem),
            },
            _ => None,
        };
        let ticket = self.ticket();
        let sent = serde_json::to_vec(&Sent {
            ticket: ticket.clone(),
            ask,
            pack,
        })
        .expect("plain values");
        let back = match self.ask_until_answered(&sent, ticket) {
            Ok(body) => match serde_json::from_slice::<Said>(&body) {
                Ok(said) => {
                    // Landed commits are handed in, so the folder is free to be replaced by a new start.
                    if let (Told::Landed { .. }, Some(head)) = (&said.answer, handing_in)
                        && let Some((folder, at)) = lock(given).as_mut()
                    {
                        write_given(&local.given_at, folder, &head);
                        *at = head;
                    }
                    Back::Reply(said)
                }
                Err(_) => Back::Problem(self.garbled()),
            },
            // A start that failed after the folder was made names it, so the agent can mend what broke there.
            Err(problem) => match lock(given).clone() {
                Some((folder, _)) if starting && self.gives.load(Ordering::SeqCst) != gives => {
                    Back::Problem(format!(
                        "{problem}\nYour new folder is {}, holding the newest shared branch.",
                        folder.display()
                    ))
                }
                _ => Back::Problem(problem),
            },
        };
        let ended = if matches!(back, Back::Problem(_)) {
            "a problem"
        } else {
            "answered"
        };
        eprintln!("landfall helper: the agent asked to {what}: {ended}");
        back
    }

    /// Says so in one sentence when the agent's folder holds commits it has not
    /// handed in, since a new start would replace the folder and lose them.
    fn not_handed_in(&self, local: &Local, given: &Given) -> Option<String> {
        let (folder, at) = lock(given).clone()?;
        // A folder that is gone or unreadable holds nothing to lose.
        let head = local.files.handed_in(&self.agent).ok()?;
        (head != at).then(|| {
            format!(
                "Your folder {} holds commits that are not handed in, so it was kept as it is; hand them in with landfall done, or drop them with git reset --keep {} in the folder, then start work again.",
                folder.display(),
                at.0
            )
        })
    }

    /// The commit the agent's folder holds, and a git pack of the commits the
    /// agent made there since the server gave it.
    fn new_commits(&self, local: &Local, given: &Given) -> Result<(CommitId, Vec<u8>), String> {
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
        let pack = git.pack(&head, Some(&at)).map_err(fault)?;
        Ok((head, pack))
    }

    /// A ticket no other request of this agent's carries, even one from a helper before this one.
    fn ticket(&self) -> String {
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        format!("{now}-{}", self.sent.fetch_add(1, Ordering::SeqCst))
    }

    /// Sends one of the five requests, and asks for its answer again each time
    /// the server says the work goes on, so no request stays open long. A
    /// connection lost on the way is tried again under the same ticket, which
    /// the server does only once.
    fn ask_until_answered(&self, sent: &[u8], ticket: String) -> Result<Vec<u8>, String> {
        let again = serde_json::to_vec(&Ticket { ticket }).expect("plain values");
        let (mut address, mut body) = ("/ask", sent);
        loop {
            let (status, answer) = self.through(address, body)?;
            if status != 202 {
                return self.read(status, answer);
            }
            (address, body) = ("/answer", &again[..]);
        }
    }

    /// Posts `body` to the server's `address`, trying again through a lost
    /// connection for up to `LOST`, and hands back the status and body.
    fn through(&self, address: &str, body: &[u8]) -> Result<(u16, Vec<u8>), String> {
        let mut lost: Option<Instant> = None;
        loop {
            match self.exchange(address, body) {
                Ok(answer) => return Ok(answer),
                Err(e) if lost.get_or_insert_with(Instant::now).elapsed() >= LOST => {
                    return Err(format!(
                        "The helper could not reach the Landfall server at {}: {e}; check that the server is running and the address is right, then try again.",
                        self.server
                    ));
                }
                Err(_) => {
                    eprintln!("landfall helper: lost the server, trying again");
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
        }
    }

    /// Posts `body` to the server's `address` with the agent's name once, and
    /// hands back the status and body, or what kept them from coming.
    fn exchange(&self, address: &str, body: &[u8]) -> Result<(u16, Vec<u8>), ureq::Error> {
        let mut response = self
            .http
            .post(format!("{}{address}", self.server))
            .header(AGENT_HEADER, &self.agent.0)
            .header("Content-Type", "application/json")
            .config()
            // The server answers within its hold, so a longer silence is a connection lost without a word.
            .timeout_recv_response(Some(HOLD * 3))
            .build()
            .send(body)?;
        let status = response.status().as_u16();
        Ok((status, response.body_mut().read_to_vec()?))
    }

    /// Posts `body` to the server's `address` with the agent's name, and hands
    /// back the answer's body, or one sentence for the agent saying what went wrong.
    fn post(&self, address: &str, body: &[u8]) -> Result<Vec<u8>, String> {
        let (status, body) = self.exchange(address, body).map_err(|e| {
            format!(
                "The helper could not reach the Landfall server at {}: {e}; check that the server is running and the address is right, then try again.",
                self.server
            )
        })?;
        self.read(status, body)
    }

    /// The body of an answer the server gave with `status`, or one sentence for the agent saying what went wrong.
    fn read(&self, status: u16, body: Vec<u8>) -> Result<Vec<u8>, String> {
        match status {
            200 => Ok(body),
            // Only Landfall's own refusal names the agent; any other is Cloudflare's lock.
            401 if String::from_utf8_lossy(&body).contains(REFUSED) => Err(
                "The request was refused because the agent's name is not only letters, digits, - and _; connect again with such a name.".to_string(),
            ),
            401 => Err(
                "The request was refused at the lock in front of the server, because it did not carry the machine key; ask the person who runs Landfall to add the key as a Network secret for this address where the agent runs.".to_string(),
            ),
            _ => Err(format!(
                "The server could not do that, for the reason below; mend what it names if it is in your folder, such as landfall.toml or a check's name, or else try again, and if it fails the same way, tell the person who runs Landfall.\n{}",
                String::from_utf8_lossy(&body)
                    .lines()
                    .map(|line| format!("    {line}\n"))
                    .collect::<String>()
                    .trim_end_matches('\n')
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

/// Says so in one sentence when a program sits inside the folder, since the
/// folder cannot be taken down while one does.
pub(crate) fn in_use(given: &Given) -> Option<String> {
    let (folder, _) = lock(given).clone()?;
    // A program's working folder and open files are named by their real path, so the folder is matched by its real path too.
    let real = std::fs::canonicalize(&folder).unwrap_or_else(|_| folder.clone());
    let inside = |link: PathBuf| std::fs::read_link(link).is_ok_and(|to| to.starts_with(&real));
    // Only Linux has /proc, and only Linux serves the folder, so elsewhere nothing is found.
    let programs = std::fs::read_dir("/proc").ok()?;
    let held = programs.flatten().any(|program| {
        // Only numbered entries are programs, and the helper itself may have been started inside the folder but never needs to leave it.
        let number = program
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok());
        if number.is_none_or(|number: u32| number == std::process::id()) {
            return false;
        }
        let at = program.path();
        let open = std::fs::read_dir(at.join("fd"))
            .into_iter()
            .flatten()
            .flatten();
        inside(at.join("cwd")) || open.map(|file| file.path()).any(&inside)
    });
    held.then(|| {
        format!(
            "Your folder {} is in use by a program inside it, such as a shell whose working folder is there, so it was kept as it is; leave the folder, for example with cd ~, then start work again.",
            folder.display()
        )
    })
}

/// The folder a helper last gave and its first commit, as kept at `at`, if any.
pub(crate) fn read_given(at: &Path) -> Option<(PathBuf, CommitId)> {
    let kept = std::fs::read_to_string(at).ok()?;
    let (commit, folder) = kept.trim_end().split_once('\n')?;
    Some((PathBuf::from(folder), CommitId(commit.to_string())))
}

pub(crate) fn write_given(at: &Path, folder: &Path, commit: &CommitId) {
    let kept = format!("{}\n{}\n", commit.0, folder.display());
    // Without the note a helper started again cannot hand this folder in, so the agent starts work again.
    if at
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(at, kept))
        .is_err()
    {
        eprintln!("landfall helper: could not note the folder it gave");
    }
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // The folder kept here stays whole after a panic elsewhere, so keep using it.
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
