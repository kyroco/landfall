//! The remote door: the server takes work in through the remote the repository
//! already has, and writes each answer back there (ADR-0024). Every 2 seconds
//! it asks the remote for its refs with git, fetches the branches when one
//! changed, and lands each branch whose newest commit is a hand-in. It keeps a
//! bare git folder of its own and is the only thing that touches it; the
//! server's repository is reached only through `GitWork`, by git packs.
//!
//! On the server, `HandIns` fills `AgentFiles`: it names the work each agent
//! handed in, and gives each landing a plain checkout of the merge, where the
//! server runs the checks it has no kept result for.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use landfall_core::{
    AgentFiles, AgentName, Answer, CheckName, CheckRun, CommitId, Fault, Flow, Folder, FolderRun,
    FrontDoor, GitWork, Request, ResultStore,
};
use serde::{Deserialize, Serialize};

use crate::wire::{Ran, Said, Told};

/// The subject of the commit on top of an agent's work that hands it in.
pub const HAND_IN: &str = "landfall: hand in";
/// The subject of an answer commit.
pub const ANSWER: &str = "landfall: answer";
/// Where the answer to the hand-in on branch `<branch>` is: `ANSWERS` then the branch.
pub const ANSWERS: &str = "refs/landfall/answers/";
/// Where the kept results are, as one file in one commit.
pub const RESULTS: &str = "refs/landfall/results";
/// The name of that file.
pub const RESULTS_FILE: &str = "results.sqlite";
/// How often the remote is asked for its refs.
pub const EVERY: Duration = Duration::from_secs(2);

/// Where the door keeps the remote's branches in its own folder.
const IN: &str = "refs/landfall/in/";

/// The body of a hand-in commit: the results of the checks the agent ran.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct HandIn {
    #[serde(default)]
    pub results: Vec<Reported>,
}

/// One check the agent ran, and how it went.
#[derive(Debug, Serialize, Deserialize)]
pub struct Reported {
    pub check: String,
    #[serde(flatten)]
    pub ran: Ran,
}

/// The door's own git folder and what it knows of the remote.
pub struct Remote {
    folder: PathBuf,
    landings: PathBuf,
    url: String,
    shared: String,
    git: Arc<dyn GitWork>,
    /// The work each agent handed in, as the first parent of its hand-in commit.
    handed: Mutex<HashMap<AgentName, CommitId>>,
    /// The commit each landing folder holds.
    checked_out: Mutex<HashMap<AgentName, CommitId>>,
    /// Held while pushing, so two pushes never race each other.
    pushing: Mutex<()>,
}

/// Opens the door's own folder under `data` for the remote at `url`, whose
/// branch `shared` is the shared branch, making it when it is not there yet.
pub fn open(
    data: &Path,
    url: &str,
    shared: &str,
    git: Arc<dyn GitWork>,
) -> Result<Arc<Remote>, Fault> {
    let remote = Remote {
        folder: data.join("remote.git"),
        landings: data.join("landing"),
        url: url.to_string(),
        shared: shared.to_string(),
        git,
        handed: Mutex::default(),
        checked_out: Mutex::default(),
        pushing: Mutex::default(),
    };
    if !remote.folder.join("HEAD").exists() {
        // The folder must hold ids of the same length as the server's repository.
        let format = if remote.git.tip()?.0.len() == 64 {
            "sha256"
        } else {
            "sha1"
        };
        let made = Command::new("git")
            .args(["init", "-q", "--bare", &format!("--object-format={format}")])
            .arg(&remote.folder)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| Fault(format!("could not run git: {e}")))?;
        if !made.success() {
            return Err(Fault(format!(
                "could not make Landfall's copy of the remote at {}",
                remote.folder.display()
            )));
        }
    }
    let _ = std::fs::remove_dir_all(&remote.landings);
    Ok(Arc::new(remote))
}

impl Remote {
    /// Runs git in the door's folder with `input` on its standard input, and
    /// hands back what it printed. Its errors are not kept, since they can
    /// quote the remote's address and whatever sign-in that holds.
    fn run(&self, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>, Fault> {
        let mut git = Command::new("git");
        git.arg("--git-dir").arg(&self.folder);
        self.run_as(git, args, input)
    }

    /// Runs git in the checkout `folder`, one of the door's landing folders.
    fn run_in(&self, folder: &Path, args: &[&str]) -> Result<Vec<u8>, Fault> {
        let mut git = Command::new("git");
        git.arg("-C").arg(folder);
        self.run_as(git, args, None)
    }

    fn run_as(
        &self,
        mut git: Command,
        args: &[&str],
        input: Option<&[u8]>,
    ) -> Result<Vec<u8>, Fault> {
        let failed = |e: std::io::Error| Fault(format!("could not run git {}: {e}", args[0]));
        git.args(args)
            // A sign-in git cannot make on its own must fail, not wait for a person.
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_AUTHOR_NAME", "Landfall")
            .env("GIT_AUTHOR_EMAIL", "landfall@localhost")
            .env("GIT_COMMITTER_NAME", "Landfall")
            .env("GIT_COMMITTER_EMAIL", "landfall@localhost")
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = git.spawn().map_err(failed)?;
        if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
            stdin.write_all(input).map_err(failed)?;
        }
        let out = child.wait_with_output().map_err(failed)?;
        if !out.status.success() {
            return Err(Fault(format!("git {} failed ({})", args[0], out.status)));
        }
        Ok(out.stdout)
    }

    fn text(&self, args: &[&str]) -> Result<String, Fault> {
        Ok(String::from_utf8_lossy(&self.run(args, None)?)
            .trim()
            .to_string())
    }

    /// Each ref under `prefix` in the door's folder, by its name after the prefix, with `field`.
    fn refs(&self, prefix: &str, field: &str) -> Result<BTreeMap<String, String>, Fault> {
        let format = format!("--format=%(refname)%00%({field})");
        let listed = self.text(&["for-each-ref", &format, prefix])?;
        Ok(listed
            .lines()
            .filter_map(|line| line.split_once('\0'))
            .filter_map(|(name, value)| {
                Some((name.strip_prefix(prefix)?.to_string(), value.to_string()))
            })
            .collect())
    }

    /// The remote's shared branch as last fetched or pushed.
    fn remote_shared(&self) -> Result<CommitId, Fault> {
        Ok(CommitId(self.text(&[
            "rev-parse",
            "--verify",
            &format!("{IN}{}", self.shared),
        ])?))
    }

    /// Makes sure the door's folder holds `commit`, taking it from the server's repository when it does not.
    fn bring(&self, commit: &CommitId) -> Result<(), Fault> {
        let wanted = format!("{}^{{commit}}", commit.0);
        if self.run(&["cat-file", "-e", &wanted], None).is_ok() {
            return Ok(());
        }
        let pack = self.git.pack(commit, Some(&self.remote_shared()?))?;
        self.run(&["index-pack", "--stdin", "--fix-thin"], Some(&pack))?;
        Ok(())
    }

    /// Pushes the server's shared branch, every answer and the kept results to the remote.
    fn publish(&self) -> Result<(), Fault> {
        let _pushing = lock(&self.pushing);
        let tip = self.git.tip()?;
        self.bring(&tip)?;
        let shared = format!("{}:refs/heads/{}", tip.0, self.shared);
        let mut args = vec!["push", "-q", self.url.as_str(), shared.as_str()];
        if !self.refs(ANSWERS, "objectname")?.is_empty() {
            args.push("+refs/landfall/answers/*:refs/landfall/answers/*");
        }
        if !self.refs(RESULTS, "objectname")?.is_empty() {
            args.push("+refs/landfall/results:refs/landfall/results");
        }
        // The remote may move its branch on its own, and the answers still go out beside it.
        let pushed = self.run(&args, None);
        let _ = self.run(
            &["update-ref", &format!("{IN}{}", self.shared), &tip.0],
            None,
        );
        pushed.map(|_| ())
    }

    /// Writes `bytes`, the kept results, as the one file of the results commit.
    fn keep_results(&self, bytes: &[u8]) -> Result<(), Fault> {
        let blob =
            String::from_utf8_lossy(&self.run(&["hash-object", "-w", "--stdin"], Some(bytes))?)
                .trim()
                .to_string();
        let listing = format!("100644 blob {blob}\t{RESULTS_FILE}\n");
        let tree = String::from_utf8_lossy(&self.run(&["mktree"], Some(listing.as_bytes()))?)
            .trim()
            .to_string();
        let commit = self.text(&[
            "commit-tree",
            "--no-gpg-sign",
            &tree,
            "-m",
            "landfall: results",
        ])?;
        self.run(&["update-ref", RESULTS, &commit], None)?;
        Ok(())
    }

    /// Writes `said` as the answer to the hand-in commit `hand_in` on `branch`.
    fn answer(&self, branch: &str, hand_in: &str, said: &Said) -> Result<(), Fault> {
        let json = serde_json::to_string(said)
            .map_err(|e| Fault(format!("could not write the answer: {e}")))?;
        let message = format!("{ANSWER}\n\n{json}\n");
        let tree = format!("{hand_in}^{{tree}}");
        let commit = String::from_utf8_lossy(&self.run(
            &[
                "commit-tree",
                "--no-gpg-sign",
                &tree,
                "-p",
                hand_in,
                "-F",
                "-",
            ],
            Some(message.as_bytes()),
        )?)
        .trim()
        .to_string();
        self.run(
            &["update-ref", &format!("{ANSWERS}{branch}"), &commit],
            None,
        )?;
        Ok(())
    }

    /// The shared branch's newest commit when it already holds the work the
    /// hand-in commit `hand_in` hands in, or `None` when that work has not landed.
    fn landed(&self, hand_in: &str) -> Result<Option<CommitId>, Fault> {
        let tip = self.git.tip()?;
        self.bring(&tip)?;
        let work = format!("{hand_in}^1");
        let on = self
            .run(&["merge-base", "--is-ancestor", &work, &tip.0], None)
            .is_ok();
        Ok(on.then_some(tip))
    }

    fn handed(&self) -> MutexGuard<'_, HashMap<AgentName, CommitId>> {
        lock(&self.handed)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic while the lock was held leaves the value whole, so keep using it.
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The door that takes work in through the remote.
pub struct RemoteDoor {
    remote: Arc<Remote>,
    results: Arc<dyn ResultStore>,
    every: Duration,
}

impl RemoteDoor {
    /// The door over `remote`, keeping the results agents report in `results`.
    pub fn new(remote: Arc<Remote>, results: Arc<dyn ResultStore>) -> Self {
        RemoteDoor {
            remote,
            results,
            every: EVERY,
        }
    }
}

impl FrontDoor for RemoteDoor {
    fn serve(&self, flow: &Flow) -> Result<(), Fault> {
        let landing: Mutex<HashSet<String>> = Mutex::default();
        let mut seen = String::new();
        std::thread::scope(|threads| {
            loop {
                match self.round(flow, &mut seen, &landing) {
                    Ok(handed_in) => {
                        for (branch, hand_in) in handed_in {
                            let landing = &landing;
                            threads.spawn(move || {
                                self.land(flow, &branch, &hand_in);
                                lock(landing).remove(&branch);
                            });
                        }
                    }
                    // The remote may be out of reach for a while; the next round tries again.
                    Err(fault) => eprintln!("Landfall could not reach the remote: {fault}"),
                }
                std::thread::sleep(self.every);
            }
        })
    }
}

impl RemoteDoor {
    /// Asks the remote for its refs, fetches when a branch changed, pushes what
    /// the remote lacks, and opens the work of each new hand-in. Hands back the
    /// branches to land, each with its hand-in commit.
    fn round(
        &self,
        flow: &Flow,
        seen: &mut String,
        landing: &Mutex<HashSet<String>>,
    ) -> Result<Vec<(String, String)>, Fault> {
        let remote = &self.remote;
        let listed = remote.text(&["ls-remote", &remote.url, "refs/heads/*", "refs/landfall/*"])?;
        let theirs: BTreeMap<&str, &str> = listed
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .map(|(id, name)| (name, id))
            .collect();
        let heads: String = listed
            .lines()
            .filter(|line| line.contains("\trefs/heads/"))
            .collect::<Vec<_>>()
            .join("\n");
        if heads != *seen {
            remote.run(
                &[
                    "fetch",
                    "-q",
                    "--prune",
                    &remote.url,
                    &format!("+refs/heads/*:{IN}*"),
                ],
                None,
            )?;
            *seen = heads;
        }
        let answers = remote.refs(ANSWERS, "objectname")?;
        let results = remote.refs(RESULTS, "objectname")?;
        let shared = theirs.get(format!("refs/heads/{}", remote.shared).as_str());
        let behind = shared != Some(&remote.git.tip()?.0.as_str())
            || answers.iter().any(|(branch, id)| {
                theirs.get(format!("{ANSWERS}{branch}").as_str()) != Some(&id.as_str())
            })
            || results
                .values()
                .any(|id| theirs.get(RESULTS) != Some(&id.as_str()));
        if behind {
            // A push that fails is tried again next round, since the remote still differs.
            let _ = remote.publish();
        }
        let answered = remote.refs(ANSWERS, "parent")?;
        let mut new = vec![];
        for (branch, line) in remote.refs(IN, "objectname)%00%(subject")? {
            let Some((tip, subject)) = line.split_once('\0') else {
                continue;
            };
            if branch == remote.shared
                || subject != HAND_IN
                || answered.get(&branch).map(String::as_str) == Some(tip)
                || !lock(landing).insert(branch.clone())
            {
                continue;
            }
            new.push((branch, tip.to_string()));
        }
        // Every new hand-in is opened before any lands, so two that arrive together each know of the other.
        let mut to_land = vec![];
        for (branch, hand_in) in new {
            // Work already on the shared branch landed before its answer was written, so it is answered and not landed again.
            let answered = match remote.landed(&hand_in) {
                Ok(Some(commit)) => Some(Said {
                    answer: Told::Landed { commit: commit.0 },
                    news: vec![],
                }),
                Ok(None) => match self.open_work(flow, &branch, &hand_in) {
                    Ok(()) => None,
                    Err(fault) => Some(refused(&fault)),
                },
                Err(fault) => Some(refused(&fault)),
            };
            match answered {
                None => to_land.push((branch, hand_in)),
                Some(said) => {
                    let _ = remote.answer(&branch, &hand_in, &said);
                    let _ = remote.publish();
                    lock(landing).remove(&branch);
                }
            }
        }
        Ok(to_land)
    }

    /// Keeps the results reported with the hand-in, notes its work, and opens the agent's work.
    fn open_work(&self, flow: &Flow, branch: &str, hand_in: &str) -> Result<(), Fault> {
        let remote = &self.remote;
        let body = remote.text(&["log", "-1", "--format=%b", hand_in])?;
        let reported: HandIn = if body.is_empty() {
            HandIn::default()
        } else {
            serde_json::from_str(&body).map_err(|_| {
                Fault("the hand-in's results are not written as ADR-0024 says".to_string())
            })?
        };
        for one in &reported.results {
            let run: CheckRun = one.ran.clone().into();
            // A run that read nothing would answer every later lookup, so it is not kept.
            if !run.inputs.is_empty() {
                self.results.keep(&CheckName(one.check.clone()), &run)?;
            }
        }
        if !reported.results.is_empty() {
            // A store that cannot hand its results out still lands work; agents then run their checks.
            if let Ok(bytes) = self.results.export() {
                remote.keep_results(&bytes)?;
            }
        }
        let work = CommitId(remote.text(&["rev-parse", "--verify", &format!("{hand_in}^1")])?);
        let agent = AgentName(branch.to_string());
        remote.handed().insert(agent.clone(), work);
        flow.handle(&agent, Request::StartWork)?;
        Ok(())
    }

    /// Hands the work in, writes the answer and pushes it with the shared branch.
    fn land(&self, flow: &Flow, branch: &str, hand_in: &str) {
        let remote = &self.remote;
        let agent = AgentName(branch.to_string());
        let said = match self.hand_in(flow, &agent) {
            Ok(said) => said,
            Err(fault) => refused(&fault),
        };
        if remote.answer(branch, hand_in, &said).is_ok() {
            // A push that fails now is tried again next round.
            let _ = remote.publish();
        }
    }

    fn hand_in(&self, flow: &Flow, agent: &AgentName) -> Result<Said, Fault> {
        let remote = &self.remote;
        let work = remote
            .handed()
            .get(agent)
            .cloned()
            .ok_or_else(|| Fault("the hand-in was not opened".to_string()))?;
        let wanted = format!("{}\n^{}\n", work.0, remote.remote_shared()?.0);
        let pack = remote.run(
            &["pack-objects", "--revs", "--stdout", "-q"],
            Some(wanted.as_bytes()),
        )?;
        let reply = flow.handle(agent, Request::Done(pack))?;
        if let Answer::Landed { commit } = &reply.answer {
            remote.bring(commit)?;
        }
        Ok(reply.into())
    }
}

fn refused(fault: &Fault) -> Said {
    Said {
        answer: Told::Refused {
            why: format!("the server could not land this hand-in: {fault}"),
        },
        news: vec![],
    }
}

/// On the server, the files of each hand-in and of each landing: an agent's
/// folder is on its own machine, so only the work it handed in is known here,
/// and a landing folder is a plain checkout of the merge.
pub struct HandIns(pub Arc<Remote>);

impl HandIns {
    fn landing_folder(&self, agent: &AgentName) -> Result<PathBuf, Fault> {
        let owner = agent
            .landing_of()
            .ok_or_else(|| Fault(format!("{}'s folder is on its own machine", agent.0)))?;
        // A branch name can hold slashes, and one folder stands for each name.
        let name = owner.0.replace('%', "%25").replace('/', "%2F");
        Ok(self.0.landings.join(name))
    }
}

impl AgentFiles for HandIns {
    fn give(&self, agent: &AgentName, _at: &CommitId) -> Result<Folder, Fault> {
        // The agent made its own folder from the remote.
        Ok(Folder(agent.0.clone()))
    }

    fn handed_in(&self, agent: &AgentName) -> Result<CommitId, Fault> {
        let held = if agent.landing_of().is_some() {
            lock(&self.0.checked_out).get(agent).cloned()
        } else {
            self.0.handed().get(agent).cloned()
        };
        held.ok_or_else(|| Fault(format!("{} has handed nothing in", agent.0)))
    }

    fn content(&self, agent: &AgentName, _path: &str) -> Result<Option<String>, Fault> {
        Err(Fault(format!(
            "{}'s files are not seen from the server",
            agent.0
        )))
    }

    fn read(&self, agent: &AgentName, path: &str) -> Result<Option<Vec<u8>>, Fault> {
        let Ok(folder) = self.landing_folder(agent) else {
            // The server sees no file of an agent's own folder, so it lists the checks only at landing.
            return Ok(None);
        };
        match std::fs::read(folder.join(path)) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(Fault(format!("could not read {path} at landing: {e}"))),
        }
    }

    fn give_with(&self, agent: &AgentName, at: &CommitId, _pack: &[u8]) -> Result<Folder, Fault> {
        let folder = self.landing_folder(agent)?;
        let remote = &self.0;
        remote.bring(at)?;
        let place = folder.to_string_lossy().into_owned();
        if folder.exists() {
            remote.run_in(&folder, &["checkout", "-q", "--force", "--detach", &at.0])?;
            remote.run_in(&folder, &["clean", "-q", "-ffdx"])?;
        } else {
            remote.run(
                &[
                    "worktree", "add", "-q", "--force", "--detach", &place, &at.0,
                ],
                None,
            )?;
        }
        lock(&remote.checked_out).insert(agent.clone(), at.clone());
        Ok(Folder(place))
    }

    fn run(&self, agent: &AgentName, command: &mut Command) -> Result<FolderRun, Fault> {
        let folder = self.landing_folder(agent)?;
        let status = command
            .current_dir(&folder)
            .status()
            .map_err(|e| Fault(format!("could not run the check: {e}")))?;
        // A plain folder cannot see what the command read, so the run names nothing and is not kept.
        Ok(FolderRun {
            status,
            inputs: vec![],
        })
    }
}
