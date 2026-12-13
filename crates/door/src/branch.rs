//! The agent's side when work goes in through the repository's remote
//! (ADR-0024). The helper talks to no server: it gives the agent a folder
//! holding the remote's shared branch, looks checks up in the results the
//! server keeps on the remote, hands work in on the agent's own branch, and
//! reads the server's answer there. It keeps a bare git folder of its own,
//! the mirror, which is the only thing it fetches into and pushes from.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use landfall_core::{
    AgentFiles, AgentName, CheckName, CheckRun, CheckRunner, CommitId, Fault, Known, ResultStore,
};

use crate::helper::{in_use, lock, read_given, write_given};
use crate::remote::{ANSWER, ANSWERS, HAND_IN, HandIn, RESULTS, RESULTS_FILE, Reported};
use crate::wire::{Ask, Back, CheckTold, Heard, Said, Step, Told};

/// How often the remote is asked for an answer or a landing.
const ASK_EVERY: Duration = Duration::from_secs(1);

/// How long a "wait for news" stays open when nothing lands.
const WAIT_LIMIT: Duration = Duration::from_secs(30);

/// How long "I am done" waits for a server's answer, unless the helper is told otherwise.
pub const ANSWER_WAIT: Duration = Duration::from_secs(120);

/// How many times "I am done" hands in, merging the shared branch and running the checks the server asks for between.
const ROUNDS: usize = 20;

/// The repository's remote, as this agent reaches it with plain git and the
/// sign-in git already has.
pub struct Remote {
    url: String,
    mirror: PathBuf,
    shared: String,
    branch: String,
}

impl Remote {
    /// The remote named `remote` of the clone at `clone`, with the agent's branch
    /// being the clone's current branch, and the mirror kept under `root`. The
    /// shared branch is `shared`, or else `landing` when the remote has it, or
    /// else the remote's default branch. The error is one sentence for the agent.
    pub fn open(
        clone: &Path,
        remote: &str,
        shared: Option<String>,
        root: &Path,
    ) -> Result<Remote, String> {
        let asked = |args: &[&str]| {
            text(git(clone, args)).map_err(|e| {
                format!(
                    "The helper could not read the clone it started in ({e}); start it inside a clone of the repository, with --remote naming its remote if that is not origin."
                )
            })
        };
        let url = asked(&["remote", "get-url", remote])?;
        let branch = asked(&["branch", "--show-current"])?;
        if branch.is_empty() {
            return Err("The clone is on no branch, and the agent is named by its branch; switch to your work branch, then start the helper again.".to_string());
        }
        let format = asked(&["rev-parse", "--show-object-format"])?;
        let shared = match shared {
            Some(shared) => shared,
            None => default_shared(&url)?,
        };
        let agent = folder_name(&branch);
        let mirror = root.join(format!(".remote-{agent}.git"));
        let made = |e: String| {
            format!(
                "The helper could not make its git folder at {} ({e}); give --folders a folder you can write to, then start it again.",
                mirror.display()
            )
        };
        if !mirror.join("HEAD").exists() {
            std::fs::create_dir_all(&mirror).map_err(|e| made(e.to_string()))?;
            git(
                &mirror,
                &[
                    "init",
                    "--quiet",
                    "--bare",
                    &format!("--object-format={format}"),
                ],
            )
            .map_err(made)?;
        }
        // Folders are cloned from the mirror, and a clone holds the branch HEAD names.
        git(
            &mirror,
            &["symbolic-ref", "HEAD", &format!("refs/heads/{shared}")],
        )
        .map_err(made)?;
        Ok(Remote {
            url,
            mirror,
            shared,
            branch,
        })
    }

    /// The agent's work branch on the remote, which is the agent's name.
    pub fn branch(&self) -> &str {
        &self.branch
    }

    /// The name the agent's folder goes by, which holds no slash.
    pub fn agent(&self) -> AgentName {
        AgentName(folder_name(&self.branch))
    }

    /// The bare git folder the agent's folders are cloned from.
    pub fn mirror(&self) -> &Path {
        &self.mirror
    }

    /// The remote's ids for each of `refs` it holds.
    fn ids(&self, refs: &[String]) -> Result<HashMap<String, String>, String> {
        let mut args = vec!["ls-remote".to_string(), self.url.clone()];
        args.extend(refs.iter().cloned());
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let listed = text(git(&self.mirror, &args)).map_err(|e| self.unreached(e))?;
        Ok(listed
            .lines()
            .filter_map(|line| line.split_once('\t'))
            // ls-remote matches the end of a name, so only exact names count.
            .filter(|(_, name)| refs.iter().any(|asked| asked == name))
            .map(|(id, name)| (name.to_string(), id.to_string()))
            .collect())
    }

    pub fn shared_ref(&self) -> String {
        format!("refs/heads/{}", self.shared)
    }

    fn answer_ref(&self) -> String {
        format!("{ANSWERS}{}", self.branch)
    }

    /// Copies `name` from the remote into the mirror under the same name.
    fn fetch(&self, name: &str) -> Result<(), String> {
        git(
            &self.mirror,
            &[
                "fetch",
                "--quiet",
                "--no-tags",
                &self.url,
                &format!("+{name}:{name}"),
            ],
        )
        .map(drop)
        .map_err(|e| self.unreached(e))
    }

    /// The shared branch's newest commit on the remote, now held in the mirror.
    pub fn fetch_shared(&self) -> Result<CommitId, String> {
        self.fetch(&self.shared_ref())?;
        self.held(&self.shared_ref())
    }

    /// The shared branch's newest commit on the remote, without fetching it.
    pub fn shared_tip(&self) -> Result<Option<CommitId>, String> {
        let name = self.shared_ref();
        Ok(self.ids(&[name.clone()])?.remove(&name).map(CommitId))
    }

    fn held(&self, name: &str) -> Result<CommitId, String> {
        text(git(&self.mirror, &["rev-parse", name]))
            .map(CommitId)
            .map_err(|e| format!("The helper could not read {name} in its git folder ({e}); start the helper again."))
    }

    /// The kept results file, when its id on the remote is not `known`: its id
    /// and its bytes. `None` when nothing changed or the remote keeps none.
    pub fn results(&self, known: Option<&str>) -> Result<Option<(String, Vec<u8>)>, String> {
        let name = RESULTS.to_string();
        let Some(id) = self.ids(&[name.clone()])?.remove(&name) else {
            return Ok(None);
        };
        if Some(id.as_str()) == known {
            return Ok(None);
        }
        self.fetch(&name)?;
        // The server may have kept newer results since the remote was asked, so read what was fetched.
        let id = self.held(&name)?.0;
        if Some(id.as_str()) == known {
            return Ok(None);
        }
        let bytes = git(&self.mirror, &["cat-file", "blob", &format!("{id}:{RESULTS_FILE}")])
            .map_err(|e| format!("The kept results on the remote could not be read ({e}); tell the person who runs Landfall."))?;
        Ok(Some((id, bytes)))
    }

    /// Hands in `work`, the commit the agent's folder at `folder` holds, with
    /// `results`: a hand-in commit on the agent's branch, the only ref it pushes.
    pub fn hand_in(
        &self,
        folder: &Path,
        work: &CommitId,
        results: Vec<Reported>,
    ) -> Result<CommitId, String> {
        let could_not = |what: &str, e: String| {
            format!(
                "The helper could not {what} ({e}); check that your folder is a git repository with your commits, then say done again."
            )
        };
        let folder = folder.to_string_lossy();
        git(
            &self.mirror,
            &[
                "fetch",
                "--quiet",
                "--no-tags",
                &folder,
                "+HEAD:refs/landfall/work",
            ],
        )
        .map_err(|e| could_not("take your commits from the folder", e))?;
        if self.held("refs/landfall/work")? != *work {
            return Err("Your folder changed while it was handed in; say done again.".to_string());
        }
        let body = serde_json::to_string(&HandIn { results }).expect("plain values");
        let made = Command::new("git")
            .arg("-C")
            .arg(&self.mirror)
            .args(["commit-tree", "--no-gpg-sign"])
            .arg(format!("{}^{{tree}}", work.0))
            // The message goes on standard input, since Linux refuses one argument over 128 KiB.
            .args(["-p", &work.0, "-F", "-"])
            // The hand-in commit is never landed, so whose name it carries does not matter.
            .env("GIT_AUTHOR_NAME", "Landfall")
            .env("GIT_AUTHOR_EMAIL", "landfall@localhost")
            .env("GIT_COMMITTER_NAME", "Landfall")
            .env("GIT_COMMITTER_EMAIL", "landfall@localhost")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .and_then(|mut git| {
                let message = format!("{HAND_IN}\n\n{body}\n");
                let written = git
                    .stdin
                    .take()
                    .expect("piped")
                    .write_all(message.as_bytes());
                let output = git.wait_with_output()?;
                written.map(|()| output)
            });
        let hand_in = text(ran(made)).map_err(|e| could_not("make the hand-in commit", e))?;
        // The branch is the agent's own drop box, so the hand-in replaces whatever it held.
        git(
            &self.mirror,
            &[
                "push",
                "--quiet",
                &self.url,
                &format!("+{hand_in}:refs/heads/{}", self.branch),
            ],
        )
        .map_err(|e| {
            format!(
                "The helper could not push your work to branch {} of the remote ({e}); check that this machine may push that branch, then say done again.",
                self.branch
            )
        })?;
        Ok(CommitId(hand_in))
    }

    /// The server's answer to `hand_in`, asked for until `wait` runs out, or
    /// `None` when none came.
    pub fn answer_to(&self, hand_in: &CommitId, wait: Duration) -> Result<Option<Said>, String> {
        let name = self.answer_ref();
        let deadline = Instant::now() + wait;
        let mut read = None;
        loop {
            if let Some(id) = self.ids(&[name.clone()])?.remove(&name)
                && read.as_ref() != Some(&id)
            {
                self.fetch(&name)?;
                let shown = text(git(
                    &self.mirror,
                    &["show", "-s", "--format=%P%x00%s%x00%b", &id],
                ))
                .map_err(|e| {
                    format!("The answer on the remote could not be read ({e}); say done again.")
                })?;
                let mut parts = shown.splitn(3, '\0');
                let (parents, subject, body) = (
                    parts.next().unwrap_or_default(),
                    parts.next().unwrap_or_default(),
                    parts.next().unwrap_or_default(),
                );
                // An answer to an earlier hand-in names that one as its parent.
                if parents == hand_in.0 && subject == ANSWER {
                    return serde_json::from_str(body).map(Some).map_err(|_| {
                        "The server's answer came in a form this helper cannot read; check that the helper and the server are the same version of Landfall.".to_string()
                    });
                }
                read = Some(id);
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            std::thread::sleep(ASK_EVERY);
        }
    }

    /// Whether `head` is `at` or in its history, so a folder at `head` holds
    /// nothing that `at` does not; a commit the mirror lacks is not.
    fn holds(&self, at: &CommitId, head: &CommitId) -> bool {
        at == head
            || git(
                &self.mirror,
                &["merge-base", "--is-ancestor", &head.0, &at.0],
            )
            .is_ok()
    }

    /// Each path that changed from `from` to `to`, and whether it was added or
    /// removed, which changes the listing of the folder it is in.
    pub fn changed(&self, from: &CommitId, to: &CommitId) -> Result<Vec<(String, bool)>, String> {
        let listed = text(git(
            &self.mirror,
            &["diff", "--name-status", "--no-renames", &from.0, &to.0],
        ))
        .map_err(|e| {
            format!("The helper could not compare two shared commits ({e}); wait again.")
        })?;
        Ok(listed
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .map(|(status, path)| (path.to_string(), status != "M"))
            .collect())
    }

    /// How many landings lead from `from` to `to` on the shared branch.
    pub fn landings(&self, from: &CommitId, to: &CommitId) -> Result<usize, String> {
        text(git(
            &self.mirror,
            &[
                "rev-list",
                "--first-parent",
                "--count",
                &format!("{}..{}", from.0, to.0),
            ],
        ))
        .ok()
        .and_then(|count| count.parse().ok())
        .ok_or_else(|| {
            "The helper could not count the landings since your work started; start work again."
                .to_string()
        })
    }

    fn unreached(&self, e: String) -> String {
        format!(
            "The helper could not reach the remote at {} ({e}); check this machine's network and git sign-in, then try again.",
            self.url
        )
    }
}

/// The remote's `landing` branch when it has one, or else its default branch;
/// the server picks the shared branch the same way. The error is one sentence.
pub fn default_shared(url: &str) -> Result<String, String> {
    let listed = text(git(
        Path::new("."),
        &["ls-remote", "--symref", url, "HEAD", "refs/heads/landing"],
    ))
    .map_err(|e| format!("Landfall could not reach the remote at {url} ({e}); check this machine's network and git sign-in, then start it again."))?;
    if listed
        .lines()
        .any(|line| line.ends_with("\trefs/heads/landing"))
    {
        return Ok("landing".to_string());
    }
    listed
        .lines()
        .find_map(|line| line.strip_prefix("ref: refs/heads/")?.strip_suffix("\tHEAD"))
        .map(str::to_string)
        .ok_or_else(|| format!("The remote at {url} names no default branch; name the shared branch with --branch, then start it again."))
}

/// The branch's name as a folder's name, which holds no slash.
fn folder_name(branch: &str) -> String {
    branch.replace('/', "-")
}

fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    ran(Command::new("git").arg("-C").arg(dir).args(args).output())
}

fn ran(output: std::io::Result<std::process::Output>) -> Result<Vec<u8>, String> {
    let output = output.map_err(|e| format!("git could not start: {e}"))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

fn text(bytes: Result<Vec<u8>, String>) -> Result<String, String> {
    bytes.map(|bytes| String::from_utf8_lossy(&bytes).trim().to_string())
}

/// Opens the results file at a path with the results part.
pub type OpenResults = Box<dyn Fn(&Path) -> Result<Arc<dyn ResultStore>, Fault> + Send + Sync>;

/// The parts the helper works with on this machine.
pub struct Local {
    pub files: Arc<dyn AgentFiles>,
    pub runner: Arc<dyn CheckRunner>,
    pub open_results: OpenResults,
    /// Where the helper keeps the folder it last gave and that folder's first commit.
    pub given_at: PathBuf,
    /// Where the helper keeps its copy of the kept results.
    pub results_at: PathBuf,
    /// How long "I am done" waits for the server's answer.
    pub answer_wait: Duration,
}

/// What the helper knows of the agent's work.
#[derive(Default)]
struct Work {
    /// The shared commit the open work started from, or `None` when no work is open.
    started: Option<CommitId>,
    /// The shared commit the agent last heard of, so a wait tells only of later landings.
    seen: Option<CommitId>,
    /// The kept results this helper last read, by their id on the remote.
    results: Option<(String, Arc<dyn ResultStore>)>,
    /// The runs made here and not yet on the remote, kept again whenever the kept results are read afresh.
    unsent: Vec<Reported>,
    /// Every path each check read, as last looked up or run.
    reads: BTreeMap<String, BTreeSet<String>>,
    /// The last hand-in and the work it carries, so saying done again for the same work sends no second one.
    handed: Option<(CommitId, CommitId)>,
    /// The round "I am done" is on while it carries a hand-in, so state can say so.
    round: Option<usize>,
    /// The landing of the last work handed in, until work starts again, so a wait after it answers at once.
    landed: Option<CommitId>,
}

/// The helper for one agent whose work goes through the repository's remote.
pub struct OnBranch {
    remote: Remote,
    agent: AgentName,
    local: Local,
    given: Mutex<Option<(PathBuf, CommitId)>>,
    work: Mutex<Work>,
    /// One request that changes the folder or the work at a time.
    busy: Mutex<()>,
}

impl OnBranch {
    pub fn new(remote: Remote, local: Local) -> Self {
        let given = Mutex::new(read_given(&local.given_at));
        OnBranch {
            agent: remote.agent(),
            remote,
            local,
            given,
            work: Mutex::default(),
            busy: Mutex::new(()),
        }
    }

    /// Answers the agent's requests made through `listener`, for good.
    pub fn serve(self, listener: UnixListener) -> Result<(), String> {
        let helper = Arc::new(self);
        eprintln!(
            "landfall helper: serving {}; checks run with the PATH and locale this helper started with, so start it again after changing them",
            helper.remote.branch()
        );
        for stream in listener.incoming().flatten() {
            let helper = helper.clone();
            std::thread::spawn(move || helper.talk(stream));
        }
        Ok(())
    }

    fn talk(&self, stream: UnixStream) {
        let mut line = String::new();
        if BufReader::new(&stream).read_line(&mut line).is_err() {
            return;
        }
        // A command line that hung up gets no more steps, and the work goes on.
        let mut tell = |step: Step| {
            let mut out = serde_json::to_vec(&Back::Step(step)).expect("plain values");
            out.push(b'\n');
            let _ = (&stream).write_all(&out);
        };
        let back = match serde_json::from_str::<Ask>(&line) {
            Ok(ask) => self.carry(ask, &mut tell),
            Err(_) => Back::Problem(
                "The helper could not read that request; use a landfall command of the same version as the helper.".to_string(),
            ),
        };
        let mut out = serde_json::to_vec(&back).expect("plain values");
        out.push(b'\n');
        // A command line that hung up gets no answer, and nothing else is lost.
        let _ = (&stream).write_all(&out);
    }

    fn carry(&self, ask: Ask, tell: &mut dyn FnMut(Step)) -> Back {
        let what = ask_name(&ask);
        let answered = match ask {
            Ask::StartWork => self.start(),
            Ask::RunCheck { check } => self.check(check),
            Ask::Done => {
                let done = self.done(tell);
                lock(&self.work).round = None;
                done
            }
            Ask::State => self.state(),
            Ask::WaitForNews => self.wait(),
        };
        let back = match answered {
            Ok(answer) => Back::Reply(Said {
                answer,
                news: vec![],
            }),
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

    fn start(&self) -> Result<Told, String> {
        let _busy = lock(&self.busy);
        if let Some((folder, at)) = self.not_handed_in() {
            return self.take_up(folder, at);
        }
        if let Some(problem) = in_use(&self.given) {
            return Err(problem);
        }
        let tip = self.remote.fetch_shared()?;
        let folder = self.local.files.give(&self.agent, &tip).map_err(|f| {
            format!("The helper could not make your folder: {f}; mend what it names, then start work again.")
        })?;
        let path = PathBuf::from(&folder.0);
        write_given(&self.local.given_at, &path, &tip);
        *lock(&self.given) = Some((path, tip.clone()));
        {
            let mut work = lock(&self.work);
            work.started = Some(tip.clone());
            work.seen = Some(tip);
            work.reads.clear();
            work.landed = None;
        }
        let checks = self.local.runner.checks(&self.agent).map_err(|f| {
            format!(
                "{}\nYour new folder is {}, holding the newest shared branch.",
                lists_no_checks(f),
                folder.0
            )
        })?;
        Ok(Told::Started {
            folder: folder.0,
            checks: checks.into_iter().map(|check| check.0).collect(),
            kept: false,
        })
    }

    /// Makes the commits not handed in at `folder` the open work, started from
    /// shared commit `at`, since a helper that stopped may have left them there.
    fn take_up(&self, folder: PathBuf, at: CommitId) -> Result<Told, String> {
        {
            let mut work = lock(&self.work);
            work.started = Some(at.clone());
            work.seen.get_or_insert(at);
            work.landed = None;
        }
        let checks = self.listed()?;
        Ok(Told::Started {
            folder: folder.to_string_lossy().into_owned(),
            checks: checks.into_iter().map(|check| check.0).collect(),
            kept: true,
        })
    }

    fn check(&self, check: Option<String>) -> Result<Told, String> {
        let _busy = lock(&self.busy);
        if lock(&self.work).started.is_none() {
            return Ok(refused_without_work());
        }
        let names = match check {
            Some(name) => vec![CheckName(name)],
            None => self.listed()?,
        };
        let begun = Instant::now();
        let (told, _) = self.look_up_or_run(names)?;
        Ok(Told::Checks {
            checks: told,
            seconds: Some(begun.elapsed().as_secs()),
        })
    }

    /// Every check the repository lists in the agent's folder.
    fn listed(&self) -> Result<Vec<CheckName>, String> {
        self.local
            .runner
            .checks(&self.agent)
            .map_err(lists_no_checks)
    }

    /// Looks up each of `names` in the kept results and runs only those not
    /// passed with exactly the folder's files: how each went, and each one's
    /// result as the server is told it.
    fn look_up_or_run(
        &self,
        names: Vec<CheckName>,
    ) -> Result<(Vec<CheckTold>, Vec<Reported>), String> {
        let store = self.fresh_results()?;
        let files = &self.local.files;
        let (mut told, mut reported) = (vec![], vec![]);
        for name in names {
            let known = store
                .lookup(&name, &mut |path| files.content(&self.agent, path))
                .map_err(|f| {
                    format!(
                        "The helper could not look up check {}: {f}; run it again.",
                        name.0
                    )
                })?;
            let (run, already_known) = match known {
                Known::Passed { read } => (
                    CheckRun {
                        passed: true,
                        inputs: read,
                        printed_last: String::new(),
                    },
                    true,
                ),
                _ => {
                    let run = self
                        .local
                        .runner
                        .run_in_folder(&self.agent, &name)
                        .map_err(|f| format!("Check {} could not run: {f}; mend what it names, then run it again.", name.0))?;
                    store.keep(&name, &run).map_err(|f| {
                        format!(
                            "The helper could not keep the result of check {}: {f}; run it again.",
                            name.0
                        )
                    })?;
                    lock(&self.work).unsent.push(Reported {
                        check: name.0.clone(),
                        ran: run.clone().into(),
                    });
                    (run, false)
                }
            };
            lock(&self.work).reads.insert(
                name.0.clone(),
                run.inputs.iter().map(|input| input.path.clone()).collect(),
            );
            told.push(CheckTold {
                check: name.0.clone(),
                passed: run.passed,
                already_known,
                printed: run.printed_last.clone(),
            });
            reported.push(Reported {
                check: name.0,
                ran: run.into(),
            });
        }
        Ok((told, reported))
    }

    /// The kept results as the remote has them now, with this helper's own runs not yet handed in.
    fn fresh_results(&self) -> Result<Arc<dyn ResultStore>, String> {
        let known = lock(&self.work).results.as_ref().map(|(id, _)| id.clone());
        let fetched = self.remote.results(known.as_deref())?;
        let mut work = lock(&self.work);
        let could_not = |f: String| {
            format!(
                "The helper could not keep its copy of the results at {} ({f}); give --folders a folder you can write to, then start the helper again.",
                self.local.results_at.display()
            )
        };
        match (fetched, &work.results) {
            (None, Some((_, store))) => return Ok(store.clone()),
            (None, None) => {
                let store = self.fresh_file(None).map_err(could_not)?;
                work.results = Some((String::new(), store.clone()));
                return Ok(store);
            }
            (Some((id, bytes)), _) => {
                // The old file is let go before it is replaced.
                work.results = None;
                let store = self.fresh_file(Some(&bytes)).map_err(could_not)?;
                for reported in &work.unsent {
                    store
                        .keep(
                            &CheckName(reported.check.clone()),
                            &reported.ran.clone().into(),
                        )
                        .map_err(|f| could_not(f.0))?;
                }
                work.results = Some((id, store.clone()));
                Ok(store)
            }
        }
    }

    /// The results file made afresh, holding `bytes` or nothing.
    fn fresh_file(&self, bytes: Option<&[u8]>) -> Result<Arc<dyn ResultStore>, String> {
        let at = &self.local.results_at;
        for side in ["", "-wal", "-shm"] {
            let path = PathBuf::from(format!("{}{side}", at.display()));
            if path.exists() {
                std::fs::remove_file(&path).map_err(|e| e.to_string())?;
            }
        }
        if let Some(parent) = at.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        if let Some(bytes) = bytes {
            std::fs::write(at, bytes).map_err(|e| e.to_string())?;
        }
        (self.local.open_results)(at).map_err(|f| f.0)
    }

    fn done(&self, tell: &mut dyn FnMut(Step)) -> Result<Told, String> {
        let _busy = lock(&self.busy);
        if lock(&self.work).started.is_none() {
            return Ok(refused_without_work());
        }
        let Some((folder, at)) = lock(&self.given).clone() else {
            return Ok(refused_without_work());
        };
        let read_head = || {
            self.local.files.handed_in(&self.agent).map_err(|f| {
                format!("The helper could not read your folder: {f}; check that the folder is a git repository with your commits, then say done again.")
            })
        };
        let mut head = read_head()?;
        if self.remote.holds(&at, &head) {
            return Err("Your folder has no new commits, so there is nothing to hand in; commit your work in the folder, then say done again.".to_string());
        }
        let mut said = None;
        for round in 1..=ROUNDS {
            let handed = {
                let mut work = lock(&self.work);
                work.round = Some(round);
                work.handed.clone()
            };
            let hand_in = match handed {
                // The same work was handed in already, so its answer is read and no second hand-in is sent.
                Some((work, hand_in)) if work == head => hand_in,
                _ => {
                    // The server looks up only the checks a hand-in reports, so every listed check is reported.
                    let begun = Instant::now();
                    let (told, results) = self.look_up_or_run(self.listed()?)?;
                    let hand_in = self.remote.hand_in(&folder, &head, results)?;
                    {
                        let mut work = lock(&self.work);
                        work.unsent.clear();
                        work.handed = Some((head.clone(), hand_in.clone()));
                    }
                    let kept = told.iter().filter(|check| check.already_known).count();
                    tell(Step::HandedIn {
                        round,
                        kept,
                        ran: told.len() - kept,
                        seconds: begun.elapsed().as_secs(),
                    });
                    hand_in
                }
            };
            let Some(answered) = self.remote.answer_to(&hand_in, self.local.answer_wait)? else {
                return Err(format!(
                    "No Landfall server answered within {} seconds. Your work is safe on branch {} of the remote, handed in, and a server lands it and answers there when it runs; say done again to read its answer.",
                    self.local.answer_wait.as_secs(),
                    self.remote.branch()
                ));
            };
            let again = matches!(answered.answer, Told::RunChecks { .. });
            if let Told::RunChecks { on, checks } = &answered.answer {
                // The checks run here, on the work merged with the shared commit the server named.
                if let Some(clash) = self.merge_in(&folder, &CommitId(on.clone()))? {
                    return Ok(clash);
                }
                head = read_head()?;
                lock(&self.work).handed = None;
                if round < ROUNDS {
                    tell(Step::Moved {
                        on: on.clone(),
                        round: round + 1,
                        checks: checks.clone(),
                    });
                }
            }
            said = Some(answered);
            if !again {
                break;
            }
        }
        let said = said.expect("at least one round");
        if let Told::Landed { commit } = &said.answer {
            // The landing is on the shared branch and holds the folder's commits, so later work starts from it; without it in the mirror, the folder's own commit stands in.
            let noted = match self.remote.fetch_shared() {
                Ok(_) => CommitId(commit.clone()),
                Err(_) => head,
            };
            write_given(&self.local.given_at, &folder, &noted);
            if let Some((_, at)) = lock(&self.given).as_mut() {
                *at = noted;
            }
            let mut work = lock(&self.work);
            work.started = None;
            work.seen = Some(CommitId(commit.clone()));
            work.landed = Some(CommitId(commit.clone()));
        }
        Ok(said.answer)
    }

    /// Merges shared commit `on` into the work in `folder`, with git there, or
    /// hands back the clash, naming its files, and leaves the work as it was.
    fn merge_in(&self, folder: &Path, on: &CommitId) -> Result<Option<Told>, String> {
        self.remote.fetch_shared()?;
        git(
            folder,
            &[
                "fetch",
                "--quiet",
                "--no-tags",
                "origin",
                &format!("+{}", self.remote.shared_ref()),
            ],
        )
        .map_err(|e| {
            format!("The helper could not bring the shared branch into your folder ({e}); say done again.")
        })?;
        let merged = ran(Command::new("git")
            .arg("-C")
            .arg(folder)
            .args([
                "-c",
                "user.name=Landfall",
                "-c",
                "user.email=landfall@localhost",
            ])
            .args(["merge", "--quiet", "--no-edit", "--no-gpg-sign", &on.0])
            .output());
        if merged.is_ok() {
            return Ok(None);
        }
        let files =
            text(git(folder, &["diff", "--name-only", "--diff-filter=U"])).unwrap_or_default();
        let _ = git(folder, &["merge", "--abort"]);
        Ok(Some(Told::Clash {
            files: files.lines().map(str::to_string).collect(),
            with: vec![],
        }))
    }

    fn state(&self) -> Result<Told, String> {
        let shared = self.remote.fetch_shared()?;
        let (started, handing_in) = {
            let work = lock(&self.work);
            (work.started.clone(), work.round)
        };
        let open_work = match started {
            Some(started) => {
                let landings = self.remote.landings(&started, &shared)?;
                Some((started.0, landings))
            }
            None => None,
        };
        Ok(Told::State {
            shared: shared.0,
            open_work,
            others: vec![],
            handing_in,
        })
    }

    /// Asks the remote until the shared branch moves with a change to a path
    /// one of this agent's checks read, or the wait reaches its limit.
    fn wait(&self) -> Result<Told, String> {
        let deadline = Instant::now() + WAIT_LIMIT;
        loop {
            let (seen, open, landed) = {
                let work = lock(&self.work);
                (
                    work.seen.clone(),
                    work.started.is_some(),
                    work.landed.clone(),
                )
            };
            // With no open work no news can come, so the wait answers at once.
            if !open {
                return Ok(match landed {
                    Some(commit) => Told::News {
                        news: vec![Heard::Landed { commit: commit.0 }],
                    },
                    None => Told::Refused {
                        why: "there is no open work to wait for news on; start work first"
                            .to_string(),
                    },
                });
            }
            if let Some(tip) = self.remote.shared_tip()?
                && seen.as_ref() != Some(&tip)
            {
                self.remote.fetch_shared()?;
                let news = match &seen {
                    Some(seen) => self.news_between(seen, &tip)?,
                    None => vec![],
                };
                lock(&self.work).seen = Some(tip);
                if !news.is_empty() {
                    return Ok(Told::News { news });
                }
            }
            if Instant::now() >= deadline {
                return Ok(Told::News { news: vec![] });
            }
            std::thread::sleep(ASK_EVERY);
        }
    }

    /// One piece of news naming every check that read a path the landings from `seen` to `tip` changed, or none.
    fn news_between(&self, seen: &CommitId, tip: &CommitId) -> Result<Vec<Heard>, String> {
        let changed = self.remote.changed(seen, tip)?;
        let (reads, taken_up) = {
            let work = lock(&self.work);
            (work.reads.clone(), work.round.is_some())
        };
        let (mut checks, mut files) = (vec![], BTreeSet::new());
        for (check, read) in reads {
            let hit: Vec<&String> = changed
                .iter()
                .filter(|(path, listing)| {
                    // A name added or removed changes the listing of the folder it is in.
                    let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
                    read.contains(path) || (*listing && read.contains(folder))
                })
                .map(|(path, _)| path)
                .collect();
            if !hit.is_empty() {
                checks.push(check);
                files.extend(hit.into_iter().cloned());
            }
        }
        Ok(if checks.is_empty() {
            vec![]
        } else {
            vec![Heard::LandedNear {
                commit: tip.0.clone(),
                checks,
                files: files.into_iter().collect(),
                taken_up,
            }]
        })
    }

    /// The folder the helper last gave and the shared commit it started from,
    /// when the folder holds commits not handed in, which a new start must keep.
    fn not_handed_in(&self) -> Option<(PathBuf, CommitId)> {
        let (folder, at) = lock(&self.given).clone()?;
        // A folder that is gone or unreadable holds nothing to lose.
        let head = self.local.files.handed_in(&self.agent).ok()?;
        (!self.remote.holds(&at, &head)).then_some((folder, at))
    }
}

fn ask_name(ask: &Ask) -> &'static str {
    match ask {
        Ask::StartWork => "start work",
        Ask::RunCheck { .. } => "run checks",
        Ask::Done => "hand in its work",
        Ask::State => "see the state",
        Ask::WaitForNews => "wait for news",
    }
}

fn lists_no_checks(f: Fault) -> String {
    format!(
        "The checks could not be listed: {f}; mend landfall.toml in your folder, then try again."
    )
}

fn refused_without_work() -> Told {
    Told::Refused {
        why: "there is no open work to check or hand in; start work first".to_string(),
    }
}
