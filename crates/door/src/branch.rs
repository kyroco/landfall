//! The agent's side when work goes in through the repository's remote
//! (ADR-0024). The helper talks to no server: it gives the agent a folder
//! holding the remote's shared branch, looks checks up in the results the
//! server keeps on the remote, hands work in on the agent's own branch, and
//! reads the server's answer there. It keeps a bare git folder of its own,
//! the mirror, which is the only thing it fetches into and pushes from.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use landfall_core::{
    AgentFiles, AgentName, CheckName, CheckRun, CheckRunner, CommitId, Fault, Known, ResultStore,
};

use crate::helper::{
    beside, in_use, lock, read_given, read_taken, taken_at, write_given, write_taken,
};
use crate::remote::{
    AGAIN, ANSWER, ANSWERS, CLAIM, ClaimReport, HAND_IN, HandIn, QUEUED, RED, REDS, REDS_FILE,
    RELEASE, RESULTS, RESULTS_FILE, RedReport, ReleaseReport, Reported, TAKEN,
};
use crate::wire::{Ask, Back, CheckTold, Heard, Merge, RedTold, Said, Step, Told};

/// What check says where the folder cannot see what a check reads (ADR-0038).
const NO_CHECK_HERE: &str = "Landfall runs no check on this machine: run the tests your change can affect yourself, then landfall done";

/// How often the remote is asked for an answer or a landing.
const ASK_EVERY: Duration = Duration::from_secs(1);

/// How long a "wait for news" stays open when nothing lands.
const WAIT_LIMIT: Duration = Duration::from_secs(30);

/// How long "I am done" waits for a server's answer, unless the helper is told otherwise.
pub const ANSWER_WAIT: Duration = Duration::from_secs(120);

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
            None => default_shared(&url, None)?,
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

    /// The address of the repository's own remote, as the agent's clone names it.
    pub fn url(&self) -> &str {
        &self.url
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

    fn held(&self, name: &str) -> Result<CommitId, String> {
        text(git(&self.mirror, &["rev-parse", name]))
            .map(CommitId)
            .map_err(|e| format!("The helper could not read {name} in its git folder ({e}); start the helper again."))
    }

    /// Copies `name` into the mirror when the remote's id for it, `listed`, is not `known`, and gives that id.
    fn fetched(
        &self,
        name: &str,
        listed: Option<&str>,
        known: Option<&str>,
    ) -> Result<Option<String>, String> {
        let Some(listed) = listed else {
            return Ok(None);
        };
        if Some(listed) == known {
            return Ok(None);
        }
        self.fetch(name)?;
        // The server may have kept newer data since the remote was asked, so the id read is the one fetched.
        let id = self.held(name)?.0;
        if Some(id.as_str()) == known {
            return Ok(None);
        }
        Ok(Some(id))
    }

    /// The kept results file, when its id on the remote is not `known`: its id
    /// and its bytes. `None` when nothing changed or the remote keeps none.
    pub fn results(&self, known: Option<&str>) -> Result<Option<(String, Vec<u8>)>, String> {
        let listed = self.ids(&[RESULTS.to_string()])?.remove(RESULTS);
        let Some(id) = self.fetched(RESULTS, listed.as_deref(), known)? else {
            return Ok(None);
        };
        let bytes = git(&self.mirror, &["cat-file", "blob", &format!("{id}:{RESULTS_FILE}")])
            .map_err(|e| format!("The kept results on the remote could not be read ({e}); tell the person who runs Landfall."))?;
        Ok(Some((id, bytes)))
    }

    /// The open reds the remote lists at `listed`, when that id is not `known`: its id and the reds.
    pub fn reds(
        &self,
        listed: Option<&str>,
        known: Option<&str>,
    ) -> Result<Option<(String, Vec<RedTold>)>, String> {
        let Some(id) = self.fetched(REDS, listed, known)? else {
            return Ok(None);
        };
        let bytes = git(&self.mirror, &["cat-file", "blob", &format!("{id}:{REDS_FILE}")])
            .map_err(|e| format!("The open reds on the remote could not be read ({e}); tell the person who runs Landfall."))?;
        let reds: Vec<RedTold> = serde_json::from_slice(&bytes).map_err(|_| "The open reds on the remote came in a form this helper cannot read; check that the helper and the server are the same version of Landfall.".to_string())?;
        Ok(Some((id, reds)))
    }

    /// The shared commit the work in the folder at `folder`, whose head is `head`, started from: where its history meets the shared branch, or the shared tip when it meets it nowhere.
    pub fn started_from(&self, folder: &Path, head: &CommitId) -> Result<CommitId, String> {
        let could_not = |e: String| {
            format!(
                "The helper could not find where the work in your folder started ({e}); start work again."
            )
        };
        let tip = self.fetch_shared()?;
        git(
            &self.mirror,
            &[
                "fetch",
                "--quiet",
                "--no-tags",
                &folder.to_string_lossy(),
                "+HEAD:refs/landfall/work",
            ],
        )
        .map_err(could_not)?;
        // History that shares nothing with the shared branch started from none of it, so it is all open work, kept against the shared tip.
        Ok(text(git(&self.mirror, &["merge-base", &head.0, &tip.0]))
            .map(CommitId)
            .unwrap_or(tip))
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
        let kept = self.kept_on(work, "say done again")?;
        let hand_in = self
            .commit_on(work, kept, &format!("{HAND_IN}\n\n{body}\n"))
            .map_err(|e| could_not("make the hand-in commit", e))?;
        self.push_own(&hand_in).map_err(|e| {
            format!(
                "The helper could not push your work to branch {} of the remote ({e}); check that this machine may push that branch, then say done again.",
                self.branch
            )
        })?;
        Ok(hand_in)
    }

    /// Claims red `red` on the shared commit `on` as a commit on the agent's branch, which the server answers as it answers a report.
    pub fn claim(&self, on: &CommitId, red: u64) -> Result<CommitId, String> {
        let body = serde_json::to_string(&ClaimReport { red }).expect("plain values");
        let kept = self.kept_on(on, "claim the red again")?;
        let claim = self
            .commit_on(on, kept, &format!("{CLAIM}\n\n{body}\n"))
            .map_err(|e| format!("The helper could not make the claim ({e}); check that your folder is a git repository, then claim the red again."))?;
        self.push_own(&claim).map_err(|e| {
            format!(
                "The helper could not push the claim to branch {} of the remote ({e}); check that this machine may push that branch, then claim the red again.",
                self.branch
            )
        })?;
        Ok(claim)
    }

    /// Releases every red `holder` holds on the shared commit `on` as a commit on the agent's branch, which the server answers as it answers a claim.
    pub fn release(&self, on: &CommitId, holder: &str) -> Result<CommitId, String> {
        let body = serde_json::to_string(&ReleaseReport {
            holder: holder.to_string(),
        })
        .expect("plain values");
        let kept = self.kept_on(on, "release the claims again")?;
        let release = self
            .commit_on(on, kept, &format!("{RELEASE}\n\n{body}\n"))
            .map_err(|e| format!("The helper could not make the release ({e}); check that your folder is a git repository, then release the claims again."))?;
        self.push_own(&release).map_err(|e| {
            format!(
                "The helper could not push the release to branch {} of the remote ({e}); check that this machine may push that branch, then release the claims again.",
                self.branch
            )
        })?;
        Ok(release)
    }

    /// Reports `red` on the shared commit `on` as a commit on the agent's branch, which the server answers as it answers a hand-in.
    pub fn report(&self, on: &CommitId, red: &RedReport) -> Result<CommitId, String> {
        let body = serde_json::to_string(red).expect("plain values");
        let kept = self.kept_on(on, "report the red again")?;
        let report = self
            .commit_on(on, kept, &format!("{RED}\n\n{body}\n"))
            .map_err(|e| format!("The helper could not make the red report ({e}); check that your folder is a git repository, then report the red again."))?;
        self.push_own(&report).map_err(|e| {
            format!(
                "The helper could not push the red report to branch {} of the remote ({e}); check that this machine may push that branch, then report the red again.",
                self.branch
            )
        })?;
        Ok(report)
    }

    /// What a commit on `on` must keep of the agent's branch on the remote so that pushing it replaces nothing (LAND-107): `None` when
    /// the branch is not there or `on` already holds it, and its tip when that is a commit the helper made, such as a hand-in a merge
    /// agent still has. Commits Landfall did not make are never pushed over: the error says so, names them, and says how to keep them, then `again`.
    fn kept_on(&self, on: &CommitId, again: &str) -> Result<Option<String>, String> {
        let Some(held) = self.own_tip()? else {
            return Ok(None);
        };
        if git(&self.mirror, &["merge-base", "--is-ancestor", &held, &on.0]).is_ok() {
            return Ok(None);
        }
        let subject =
            text(git(&self.mirror, &["log", "-1", "--format=%s", &held])).map_err(|e| {
                format!(
                    "The helper could not read branch {} of the remote ({e}); try again.",
                    self.branch
                )
            })?;
        if subject.starts_with("landfall: ") {
            return Ok(Some(held));
        }
        Err(format!(
            "Branch {branch} on the remote holds commits Landfall did not make, up to {held}, and Landfall pushes to that branch, so it would push over them. Keep them first, in one of two ways: bring them into your work in your folder with git fetch origin {branch} and git merge FETCH_HEAD, and hand them in with landfall done; or push them to another branch you may push with git fetch origin {branch} and git push origin FETCH_HEAD:refs/heads/<another name>, and take them off this one with git push origin --delete {branch}. Then {again}.",
            branch = self.branch
        ))
    }

    /// Makes a commit with the files of `on`, `on` as its first parent, `kept` from `kept_on` as its second, and `message`, which goes on standard input since Linux refuses one argument over 128 KiB.
    /// The server reads only the first parent.
    fn commit_on(
        &self,
        on: &CommitId,
        kept: Option<String>,
        message: &str,
    ) -> Result<CommitId, String> {
        let mut parents = vec!["-p".to_string(), on.0.clone()];
        parents.extend(kept.into_iter().flat_map(|held| ["-p".to_string(), held]));
        let made = Command::new("git")
            .arg("-C")
            .arg(&self.mirror)
            .args(["commit-tree", "--no-gpg-sign"])
            .arg(format!("{}^{{tree}}", on.0))
            .args(&parents)
            .args(["-F", "-"])
            // The commit is never landed, so whose name it carries does not matter.
            .env("GIT_AUTHOR_NAME", "Landfall")
            .env("GIT_AUTHOR_EMAIL", "landfall@localhost")
            .env("GIT_COMMITTER_NAME", "Landfall")
            .env("GIT_COMMITTER_EMAIL", "landfall@localhost")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .and_then(|mut git| {
                let written = git
                    .stdin
                    .take()
                    .expect("piped")
                    .write_all(message.as_bytes());
                let output = git.wait_with_output()?;
                written.map(|()| output)
            });
        text(ran(made)).map(CommitId)
    }

    /// What the agent's branch on the remote holds, now in the mirror, or `None` when the remote has no such branch.
    fn own_tip(&self) -> Result<Option<String>, String> {
        let name = format!("refs/heads/{}", self.branch);
        let Some(id) = self.ids(std::slice::from_ref(&name))?.remove(&name) else {
            return Ok(None);
        };
        // Fetched, so the mirror can tell whether a commit holds it.
        self.fetch(&name)?;
        Ok(Some(id))
    }

    /// Pushes `commit`, made by `commit_on`, to the agent's own branch on the remote, which it holds whole, so the push replaces nothing.
    fn push_own(&self, commit: &CommitId) -> Result<(), String> {
        git(
            &self.mirror,
            &[
                "push",
                "--quiet",
                &self.url,
                &format!("{}:refs/heads/{}", commit.0, self.branch),
            ],
        )
        .map(drop)
    }

    /// The server's final answer to each of `hand_ins` that has one on the agent's answers, which keep the earlier answers as
    /// second parents. The newest word on a hand-in decides, so a taken commit above an answer means it is not answered yet (LAND-105).
    pub fn answers_below(&self, hand_ins: &[CommitId]) -> Result<HashMap<CommitId, Said>, String> {
        let mut found = HashMap::new();
        let name = self.answer_ref();
        if hand_ins.is_empty() || !self.ids(std::slice::from_ref(&name))?.contains_key(&name) {
            return Ok(found);
        }
        self.fetch(&name)?;
        let mut args = vec![
            "log".to_string(),
            "--format=%H%x00%P%x00%s".to_string(),
            name,
        ];
        // The shared branch holds none of the answers, so its history is left out of the walk.
        let shared = self.shared_ref();
        if git(&self.mirror, &["rev-parse", "-q", "--verify", &shared]).is_ok() {
            args.extend(["--not".to_string(), shared]);
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let unread = |e| format!("The answers on the remote could not be read ({e}); ask again.");
        let listed = text(git(&self.mirror, &args)).map_err(unread)?;
        let mut seen = HashSet::new();
        for line in listed.lines() {
            let mut parts = line.splitn(3, '\0');
            let (id, parents, subject) = (
                parts.next().unwrap_or_default(),
                parts.next().unwrap_or_default(),
                parts.next().unwrap_or_default(),
            );
            let hand_in = CommitId(parents.split(' ').next().unwrap_or_default().to_string());
            if (subject != ANSWER && subject != TAKEN)
                || !hand_ins.contains(&hand_in)
                || !seen.insert(hand_in.clone())
                || subject != ANSWER
            {
                continue;
            }
            let body =
                text(git(&self.mirror, &["log", "-1", "--format=%b", id])).map_err(unread)?;
            let said = serde_json::from_str(&body).map_err(|_| {
                "The server's answer came in a form this helper cannot read; check that the helper and the server are the same version of Landfall.".to_string()
            })?;
            found.insert(hand_in, said);
        }
        Ok(found)
    }

    /// The server's answer to `hand_in`, asked for until `wait` runs out, or
    /// `None` when none came. A taken commit for `hand_in` is answered at once
    /// as `Told::Combining`, since the server has the work and a merge agent is combining it.
    pub fn answer_to(&self, hand_in: &CommitId, wait: Duration) -> Result<Option<Said>, String> {
        let name = self.answer_ref();
        let deadline = Instant::now() + wait;
        let mut read = None;
        loop {
            if let Some(id) = self.ids(std::slice::from_ref(&name))?.remove(&name)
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
                // An answer to an earlier hand-in names that one as its first parent; the second is the answer before it.
                let parents = parents.split(' ').next().unwrap_or_default();
                if parents == hand_in.0 && subject == ANSWER {
                    return serde_json::from_str(body).map(Some).map_err(|_| {
                        "The server's answer came in a form this helper cannot read; check that the helper and the server are the same version of Landfall.".to_string()
                    });
                }
                // The server has the work and a merge agent is combining it, or the branch's earlier work, so nothing more is awaited;
                // work being landed again after someone else's push gets its answer soon, so that one is waited for.
                if parents == hand_in.0 && subject == TAKEN && body.trim() != AGAIN {
                    return Ok(Some(Said {
                        answer: if body.trim() == QUEUED {
                            Told::Queued
                        } else {
                            Told::Combining
                        },
                        news: vec![],
                    }));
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
            &[
                "diff",
                "--name-status",
                "--no-renames",
                "-z",
                &from.0,
                &to.0,
            ],
        ))
        .map_err(|e| {
            format!("The helper could not compare two shared commits ({e}); wait again.")
        })?;
        // With -z git writes each status and each path as it is, ended by a NUL, never quoted.
        let mut fields = listed.split('\0');
        let mut changed = vec![];
        while let (Some(status), Some(path)) = (fields.next(), fields.next()) {
            changed.push((path.to_string(), status != "M"));
        }
        Ok(changed)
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
        let e = crate::remote::plain(&e);
        format!(
            "The helper could not reach the remote at {} ({e}); check this machine's network and git sign-in, then try again.",
            crate::remote::plain(&self.url)
        )
    }
}

/// The remote's `landing` branch when it has one, or else its default branch;
/// the server picks the shared branch the same way, signing in through `ssh`
/// when it has a key of its own. The error is one sentence.
pub fn default_shared(url: &str, ssh: Option<&str>) -> Result<String, String> {
    picked(url, ssh)?.ok_or_else(|| {
        let shown = crate::remote::plain(url);
        format!("The remote at {shown} names no default branch; name the shared branch with --branch, then start it again.")
    })
}

/// The branch `default_shared` picks, or None when the remote answered and names none.
pub fn picked(url: &str, ssh: Option<&str>) -> Result<Option<String>, String> {
    let mut asked = Command::new("git");
    asked
        .args(["ls-remote", "--symref", url, "HEAD", "refs/heads/landing"])
        .envs(ssh.map(|ssh| ("GIT_SSH_COMMAND", ssh)));
    // An https address can hold a token, so the address is named without its sign-in.
    let shown = crate::remote::plain(url);
    let listed = crate::remote::watched(asked, "ls-remote").0.map_err(|fault| fault.0)
    .map_err(|e| format!("Landfall could not reach the remote at {shown} ({}); check this machine's network and git sign-in, then start it again.", crate::remote::plain(&e)))?;
    if listed
        .lines()
        .any(|line| line.ends_with("\trefs/heads/landing"))
    {
        return Ok(Some("landing".to_string()));
    }
    Ok(listed
        .lines()
        .find_map(|line| line.strip_prefix("ref: refs/heads/")?.strip_suffix("\tHEAD"))
        .map(str::to_string))
}

/// The branch's name as a folder's name, which holds no slash.
fn folder_name(branch: &str) -> String {
    branch.replace('/', "-")
}

fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    // What reaches the remote has a time limit, so a remote that goes silent fails rather than holding the helper.
    if let Some(verb @ ("ls-remote" | "fetch" | "push")) = args.first().copied() {
        let mut git = Command::new("git");
        git.arg("-C").arg(dir).arg(verb);
        if verb != "ls-remote" {
            git.arg("--progress");
        }
        git.args(&args[1..]);
        let (said, _) = crate::remote::watched(git, verb);
        return said.map(String::into_bytes).map_err(|fault| fault.0);
    }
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
    /// Whether the folder can see what a check reads; where it cannot, the agent runs its own tests (ADR-0038).
    pub runs_checks: bool,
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
    /// Whether "I am done" is carrying a hand-in, so state can say so.
    handing_in: bool,
    /// The landing of the last work handed in, until work starts again, so a wait after it answers at once.
    landed: Option<CommitId>,
    /// The printed output of each check's last failing run here, by check name.
    failed: BTreeMap<String, String>,
    /// Each red's holder and fix, whether the agent could take it over, and how many reasons the fixer had given, as this helper last told them, by the red's number.
    told_reds: BTreeMap<u64, (Option<String>, Option<String>, bool, usize)>,
    /// The open reds as last read, with the id of the reds ref on the remote they were read at.
    reds: Option<(String, Vec<RedTold>)>,
    /// Whether the last hand-in was pushed and its answer is not read yet.
    awaiting: bool,
    /// What became of each hand-in a merge agent took, by the work it carried and the hand-in, and whether state told it; a told one
    /// goes at the next hand-in, and an untold one stays in the note on disk, so a helper started again reads it again.
    merge: Vec<(CommitId, CommitId, Merge, bool)>,
    /// The folder's head and the hand-in, for each hand-in the server took to land later, oldest first, until its final answer is read;
    /// kept apart from `handed`, since claim and red clear that, and noted on disk, since a helper started again must still read it (LAND-105).
    taken: Vec<(CommitId, CommitId)>,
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
    /// Where the agent's commands reach the helper, taken away when it stops.
    socket: Mutex<Option<PathBuf>>,
}

impl OnBranch {
    pub fn new(remote: Remote, local: Local) -> Self {
        let given = Mutex::new(read_given(&local.given_at));
        let work = Work {
            taken: read_taken(&taken_at(&local.given_at)),
            ..Work::default()
        };
        OnBranch {
            agent: remote.agent(),
            remote,
            local,
            given,
            work: Mutex::new(work),
            busy: Mutex::new(()),
            socket: Mutex::new(None),
        }
    }

    /// Answers the agent's requests made through `listener`, for good.
    pub fn serve(self, listener: UnixListener) -> Result<(), String> {
        *lock(&self.socket) = listener
            .local_addr()
            .ok()
            .and_then(|at| at.as_pathname().map(Path::to_path_buf));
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
        if matches!(
            back,
            Back::Reply(Said {
                answer: Told::Stopped,
                ..
            })
        ) {
            if let Some(socket) = lock(&self.socket).as_ref() {
                let _ = std::fs::remove_file(socket);
            }
            std::process::exit(0);
        }
    }

    fn carry(&self, ask: Ask, tell: &mut dyn FnMut(Step)) -> Back {
        let what = ask_name(&ask);
        let answered = match ask {
            Ask::StartWork => self.start(),
            Ask::RunCheck { check } => self.check(check),
            Ask::Done => {
                let done = self.done(tell);
                lock(&self.work).handing_in = false;
                done
            }
            Ask::State => self.state(),
            Ask::WaitForNews => self.wait(),
            Ask::Red { check } => self.red(check),
            Ask::Claim { red } => self.claim(red),
            Ask::Release { holder } => self.release(holder),
            Ask::Stop => self.stop(),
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
        // A remote out of reach leaves the work as it was, so this goes on with what the folder holds.
        let _ = self.settle();
        if let Some((folder, at)) = self.not_handed_in()? {
            return self.take_up(folder, at);
        }
        if let Some(problem) = in_use(&self.given) {
            return Err(problem);
        }
        if let Some(refused) = self.at_risk("start work again")? {
            return Ok(refused);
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
            work.failed.clear();
            work.landed = None;
        }
        let checks = self.listed().map_err(|problem| {
            format!(
                "{problem}\nYour new folder is {}, holding the newest shared branch.",
                folder.0
            )
        })?;
        Ok(Told::Started {
            folder: folder.0,
            checks: checks.into_iter().map(|check| check.0).collect(),
            kept: None,
        })
    }

    /// Makes the commits not handed in at `folder` the open work, started from
    /// shared commit `at`, since a helper that stopped may have left them there.
    fn take_up(&self, folder: PathBuf, at: CommitId) -> Result<Told, String> {
        {
            let mut work = lock(&self.work);
            work.started = Some(at.clone());
            work.seen.get_or_insert(at.clone());
            work.landed = None;
        }
        let checks = self.listed()?;
        Ok(Told::Started {
            folder: folder.to_string_lossy().into_owned(),
            checks: checks.into_iter().map(|check| check.0).collect(),
            kept: Some((at.0, self.remote.shared.clone())),
        })
    }

    fn check(&self, check: Option<String>) -> Result<Told, String> {
        let _busy = lock(&self.busy);
        if lock(&self.work).started.is_none() {
            return Ok(refused_without_work());
        }
        if !self.local.runs_checks {
            return Ok(Told::Refused {
                why: NO_CHECK_HERE.to_string(),
            });
        }
        let names = match check {
            Some(name) => vec![CheckName(name)],
            None => self.listed()?,
        };
        let begun = Instant::now();
        Ok(Told::Checks {
            checks: self.look_up_or_run(names)?,
            seconds: Some(begun.elapsed().as_secs()),
        })
    }

    /// Every check the repository lists in the agent's folder, or none where the agent runs its own tests.
    fn listed(&self) -> Result<Vec<CheckName>, String> {
        if !self.local.runs_checks {
            return Ok(vec![]);
        }
        self.local
            .runner
            .checks(&self.agent)
            .map_err(lists_no_checks)
    }

    /// Looks up each of `names` in the kept results and runs only those not
    /// passed with exactly the folder's files, keeping each run to report with
    /// the next hand-in: how each went.
    fn look_up_or_run(&self, names: Vec<CheckName>) -> Result<Vec<CheckTold>, String> {
        let store = self.fresh_results()?;
        let files = &self.local.files;
        let mut told = vec![];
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
            {
                let mut work = lock(&self.work);
                work.reads.insert(
                    name.0.clone(),
                    run.inputs.iter().map(|input| input.path.clone()).collect(),
                );
                if run.passed {
                    work.failed.remove(&name.0);
                } else {
                    work.failed.insert(name.0.clone(), run.printed_last.clone());
                }
            }
            told.push(CheckTold {
                check: name.0,
                passed: run.passed,
                already_known,
                printed: run.printed_last,
            });
        }
        Ok(told)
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
        let store = match &work.results {
            Some((_, store)) => store.clone(),
            None => {
                // A store an earlier helper left holds runs it never handed in, so this helper starts a fresh one.
                self.open_results()
                    .and_then(|left| left.take_away().map_err(|f| f.0))
                    .map_err(could_not)?;
                self.open_results().map_err(could_not)?
            }
        };
        let id = match fetched {
            // What the remote keeps is taken in beside this helper's own runs, which stay.
            Some((id, bytes)) => {
                store.take_in(&bytes).map_err(|f| could_not(f.0))?;
                id
            }
            None => known.unwrap_or_default(),
        };
        work.results = Some((id, store.clone()));
        Ok(store)
    }

    /// The results part's store at the helper's results path, which that part makes when it is not there.
    fn open_results(&self) -> Result<Arc<dyn ResultStore>, String> {
        let at = &self.local.results_at;
        if let Some(parent) = at.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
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
        let head = self.local.files.handed_in(&self.agent).map_err(|f| {
            format!("The helper could not read your folder: {f}; check that the folder is a git repository with your commits, then say done again.")
        })?;
        // Saying done again for work already handed in only reads its answer, so it hands nothing in that could leave files behind.
        let again = lock(&self.work)
            .handed
            .as_ref()
            .is_some_and(|(work, _)| *work == head);
        if !again && let Some(refused) = self.at_risk("say done again")? {
            return Ok(refused);
        }
        if self.remote.holds(&at, &head) {
            return Err("Your folder has no new commits, so there is nothing to hand in; commit your work in the folder, then say done again.".to_string());
        }
        let handed = {
            let mut work = lock(&self.work);
            work.handing_in = true;
            work.handed.clone()
        };
        let hand_in = match handed {
            // The same work was handed in already, so its answer is read and no second hand-in is sent.
            Some((work, hand_in)) if work == head => hand_in,
            _ => {
                // No check is run or looked up to land work, so only the runs the agent asked for go with it (ADR-0030).
                let results = lock(&self.work).unsent.clone();
                let hand_in = self.remote.hand_in(&folder, &head, results)?;
                {
                    let mut work = lock(&self.work);
                    work.unsent.clear();
                    work.handed = Some((head.clone(), hand_in.clone()));
                    work.awaiting = true;
                    // What state told of work a merge agent took goes, and what it has not told yet stays.
                    work.merge.retain(|(_, _, _, told)| !told);
                }
                tell(Step::HandedIn);
                hand_in
            }
        };
        let Some(said) = self.remote.answer_to(&hand_in, self.local.answer_wait)? else {
            return Err(format!(
                "No Landfall server answered within {} seconds. Your work is safe on branch {} of the remote, handed in, and a server lands it and answers there when it runs; say done again to read its answer.",
                self.local.answer_wait.as_secs(),
                self.remote.branch()
            ));
        };
        Ok(self.heard(&folder, head, hand_in, said))
    }

    /// Acts on the server's answer to `hand_in`, which carries the folder's `head`, the same whether done read it in time or a later ask read it late.
    fn heard(&self, folder: &Path, head: CommitId, hand_in: CommitId, said: Said) -> Told {
        // The server has the work and lands it later, so the agent's next start begins from the shared branch.
        if matches!(said.answer, Told::Combining | Told::Queued) {
            write_given(&self.local.given_at, folder, &head);
            if let Some((_, base)) = lock(&self.given).as_mut() {
                *base = head.clone();
            }
            let mut work = lock(&self.work);
            work.started = None;
            work.awaiting = false;
            if !work.taken.iter().any(|(_, taken)| *taken == hand_in) {
                work.taken.push((head, hand_in));
            }
            self.note_taken(&work);
            drop(work);
            self.put_away();
            return said.answer;
        }
        lock(&self.work).awaiting = false;
        if let Told::Landed { commit } = &said.answer {
            self.take_landing(folder, head, commit);
            self.put_away();
        }
        said.answer
    }

    /// Reads an answer to the last hand-in that came after done stopped waiting, so the folder is settled without done again (LAND-82).
    fn settle_late(&self) -> Result<(), String> {
        let late = {
            let work = lock(&self.work);
            // A done still waiting reads the answer itself.
            if work.awaiting && !work.handing_in {
                work.handed.clone()
            } else {
                None
            }
        };
        let Some((handed, hand_in)) = late else {
            return Ok(());
        };
        let Some(said) = self.remote.answer_to(&hand_in, Duration::ZERO)? else {
            return Ok(());
        };
        let Some((folder, _)) = lock(&self.given).clone() else {
            return Ok(());
        };
        // Only the first ask to read the answer acts on it.
        if !std::mem::replace(&mut lock(&self.work).awaiting, false) {
            return Ok(());
        }
        // Commits made since the hand-in are open work, so the folder stays as it is and the next done hands them all in.
        if self.local.files.handed_in(&self.agent).ok() != Some(handed.clone()) {
            return Ok(());
        }
        self.heard(&folder, handed, hand_in, said);
        Ok(())
    }

    /// Reads any answer that came after its wait ended, both to a hand-in a merge agent took and to a hand-in done stopped waiting for.
    fn settle(&self) -> Result<(), String> {
        self.settle_taken()?;
        self.settle_late()
    }

    /// Takes away the folder, the helper's copy of the repository and its notes, so the helper can end leaving nothing behind.
    fn stop(&self) -> Result<Told, String> {
        let _busy = lock(&self.busy);
        // A remote out of reach leaves the work as it was, so this goes on with what the folder holds.
        let _ = self.settle();
        if let Some((folder, _)) = self.not_handed_in()? {
            return Ok(Told::Refused {
                why: format!(
                    "your folder {} holds commits not handed in; hand them in with landfall done, then stop the helper",
                    folder.display()
                ),
            });
        }
        if in_use(&self.given).is_some() {
            return Ok(Told::Refused {
                why: "a program sits inside your folder, such as a shell; leave the folder, then stop the helper".to_string(),
            });
        }
        if let Some(refused) = self.at_risk("stop the helper again")? {
            return Ok(refused);
        }
        let gone = |what: &str, done: std::io::Result<()>| match done {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!(
                "The helper could not take away {what} ({e}); mend what it names, then stop it again."
            )),
            _ => Ok(()),
        };
        self.local
            .files
            .put_away(&self.agent)
            .map_err(|f| format!("The helper could not take away your folder: {f}; mend what it names, then stop it again."))?;
        gone(
            "its copy of the repository",
            std::fs::remove_dir_all(self.remote.mirror()),
        )?;
        gone(
            "its note of your folder",
            std::fs::remove_file(&self.local.given_at),
        )?;
        gone(
            "its note of work the server took",
            std::fs::remove_file(taken_at(&self.local.given_at)),
        )?;
        // A note a crash left half written beside its place goes too.
        for at in [self.local.given_at.clone(), taken_at(&self.local.given_at)] {
            gone("a note it was writing", std::fs::remove_file(beside(&at)))?;
        }
        // Only the results part takes its own files away (R3); a store left by an earlier helper is opened to be taken away.
        let open = lock(&self.work).results.take().map(|(_, store)| store);
        let store = match open {
            Some(store) => store,
            None => self.open_results().map_err(|f| {
                format!("The helper could not take away its kept results ({f}); mend what it names, then stop it again.")
            })?,
        };
        store.take_away().map_err(|f| {
            format!("The helper could not take away its kept results ({}); mend what it names, then stop it again.", f.0)
        })?;
        Ok(Told::Stopped)
    }

    /// Takes the folder away once the work is on the remote, unless a program sits in it (ADR-0018).
    fn put_away(&self) {
        // Only a Mac takes the folder away at landing (ADR-0038, Decision 7); the folder that sees what a check reads stays until stop or the next start.
        if self.local.runs_checks || in_use(&self.given).is_some() {
            return;
        }
        // Files not committed, or a folder that cannot say, keep the folder; the next start or stop says why.
        match self.local.files.unsaved(&self.agent) {
            Ok(None) => {}
            Ok(Some((_, paths))) if paths.is_empty() => {}
            _ => return,
        }
        // A folder that stays is replaced at the next start, so a failure here loses nothing.
        let _ = self.local.files.put_away(&self.agent);
    }

    /// Done and state both record a landing here, so the folder and the open work agree whichever is asked first.
    fn take_landing(&self, folder: &Path, head: CommitId, commit: &str) {
        let landed = CommitId(commit.to_string());
        // The landing is on the shared branch and holds the folder's commits, so later work starts from it; without it in the mirror, the folder's own commit stands in.
        let noted = match self.remote.fetch_shared() {
            Ok(_) => landed.clone(),
            Err(_) => head,
        };
        write_given(&self.local.given_at, folder, &noted);
        if let Some((_, at)) = lock(&self.given).as_mut() {
            *at = noted;
        }
        let mut work = lock(&self.work);
        work.started = None;
        work.seen = Some(landed.clone());
        work.landed = Some(landed);
    }

    /// Reports `check` as red on the shared commit the agent's folder came from, and gives the server's answer.
    fn red(&self, check: String) -> Result<Told, String> {
        let _busy = lock(&self.busy);
        self.settle()?;
        if lock(&self.work).started.is_none() {
            return Ok(refused_without_work());
        }
        let Some((_, at)) = lock(&self.given).clone() else {
            return Ok(refused_without_work());
        };
        if lock(&self.work).awaiting {
            return Err("Your last hand-in has no answer yet, and a report takes its place on your branch; say done to read the answer, then report the red again.".to_string());
        }
        // Where the agent runs its own tests, its word that one fails is the report (ADR-0038).
        let failed = if self.local.runs_checks {
            lock(&self.work).failed.get(&check).cloned()
        } else {
            Some(String::new())
        };
        let Some(printed) = failed else {
            return Err(format!(
                "Check {check} has not failed in your folder; run landfall check {check}, and report it only when it fails on the shared branch."
            ));
        };
        let report = RedReport {
            check,
            printed,
            landings: vec![at.0.clone()],
        };
        let reported = self.remote.report(&at, &report)?;
        // The branch holds the report now, not the hand-in, so a later done hands in again.
        lock(&self.work).handed = None;
        let Some(said) = self.remote.answer_to(&reported, self.local.answer_wait)? else {
            return Err(format!(
                "No Landfall server answered within {} seconds. Your report is on branch {} of the remote, and a server announces it when it runs; report the red again to read its answer.",
                self.local.answer_wait.as_secs(),
                self.remote.branch()
            ));
        };
        Ok(said.answer)
    }

    /// The open reds as the helper holds them, read again only when the reds ref's id on the remote is new.
    fn open_reds(&self, listed: Option<&str>) -> Result<Vec<RedTold>, String> {
        let known = lock(&self.work).reds.as_ref().map(|(id, _)| id.clone());
        if let Some(read) = self.remote.reds(listed, known.as_deref())? {
            lock(&self.work).reds = Some(read);
        }
        let mut reds = lock(&self.work)
            .reds
            .as_ref()
            .map(|(_, reds)| reds.clone())
            .unwrap_or_default();
        for red in &mut reds {
            red.can_take_over =
                red.fixer_on && red.broke_by.iter().any(|by| by == self.remote.branch());
        }
        Ok(reds)
    }

    /// The news of each open red as it has changed since this helper last told it,
    /// a red new to it, a claim, a fix, or a reason the fixer left it, and marks each as told in its new state.
    fn untold_reds(&self, listed: Option<&str>) -> Result<Vec<Heard>, String> {
        let open = self.open_reds(listed)?;
        let mut work = lock(&self.work);
        let mut news = vec![];
        for red in open {
            // A closed red is kept in the place of its fix, under a mark no commit id can be, so it is told once like a fix.
            let closed = red.closed_by.as_ref().map(|by| format!("closed by {by}"));
            let now = (
                red.claimed_by.clone(),
                red.fixed.clone().or(closed.clone()),
                red.can_take_over,
                red.why_left.len(),
            );
            match work.told_reds.insert(red.red, now) {
                // A red fixed or closed before this helper first saw it is not news.
                None if red.fixed.is_none() && closed.is_none() => news.push(Heard::Red(red)),
                None => {}
                Some((told_by, told_fixed, told_over, told_tries)) => {
                    let tried = red.why_left.len() > told_tries;
                    if let Some(by) = &red.closed_by {
                        if told_fixed != closed {
                            news.push(Heard::RedClosed {
                                red: red.red,
                                check: red.check,
                                by: by.clone(),
                                why: red.closed_why.clone().unwrap_or_default(),
                            });
                        }
                    } else if let Some(commit) = &red.fixed
                        && told_fixed.as_ref() != Some(commit)
                    {
                        news.push(Heard::RedFixed {
                            red: red.red,
                            check: red.check,
                            commit: commit.clone(),
                        });
                    } else if let Some(by) = &red.claimed_by
                        && (told_by.as_ref() != Some(by)
                            || red.can_take_over && !told_over
                            || tried)
                    {
                        news.push(Heard::RedClaimed {
                            red: red.red,
                            check: red.check,
                            by: by.clone(),
                            can_take_over: red.can_take_over,
                            why_left: if tried { red.why_left } else { vec![] },
                        });
                    } else if red.fixed.is_none()
                        && red.claimed_by.is_none()
                        && (told_by.is_some() || tried)
                    {
                        news.push(Heard::RedReleased {
                            red: red.red,
                            check: red.check,
                            why_left: red.why_left,
                        });
                    }
                }
            }
        }
        Ok(news)
    }

    /// Claims `red` on top of the shared branch without open work, since a claim is a commit of its own, and gives the server's answer.
    fn claim(&self, red: u64) -> Result<Told, String> {
        let _busy = lock(&self.busy);
        self.settle()?;
        if lock(&self.work).awaiting {
            return Err("Your last hand-in has no answer yet, and a claim takes its place on your branch; say done to read the answer, then claim the red again.".to_string());
        }
        let on = self.remote.fetch_shared()?;
        let claimed = self.remote.claim(&on, red)?;
        // The branch holds the claim now, not the hand-in, so a later done hands in again.
        lock(&self.work).handed = None;
        let Some(said) = self.remote.answer_to(&claimed, self.local.answer_wait)? else {
            return Err(format!(
                "No Landfall server answered within {} seconds. Your claim is on branch {} of the remote, and a server answers it when it runs; claim the red again to read its answer.",
                self.local.answer_wait.as_secs(),
                self.remote.branch()
            ));
        };
        Ok(said.answer)
    }

    /// Releases the claims `holder` holds on top of the shared branch without open work, since a release is a commit of its own, and gives the server's answer.
    fn release(&self, holder: String) -> Result<Told, String> {
        let _busy = lock(&self.busy);
        self.settle()?;
        if lock(&self.work).awaiting {
            return Err("Your last hand-in has no answer yet, and a release takes its place on your branch; say done to read the answer, then release the claims again.".to_string());
        }
        let on = self.remote.fetch_shared()?;
        let released = self.remote.release(&on, &holder)?;
        // The branch holds the release now, not the hand-in, so a later done hands in again.
        lock(&self.work).handed = None;
        let Some(said) = self.remote.answer_to(&released, self.local.answer_wait)? else {
            return Err(format!(
                "No Landfall server answered within {} seconds. Your release is on branch {} of the remote, and a server answers it when it runs; release the claims again to read its answer.",
                self.local.answer_wait.as_secs(),
                self.remote.branch()
            ));
        };
        Ok(said.answer)
    }

    /// Reads the final answer to each hand-in the server took to land later, so the work and its merge lines say how it ended.
    fn settle_taken(&self) -> Result<(), String> {
        let taken = lock(&self.work).taken.clone();
        let hand_ins: Vec<CommitId> = taken.iter().map(|(_, hand_in)| hand_in.clone()).collect();
        let mut answers = self.remote.answers_below(&hand_ins)?;
        for (head, hand_in) in taken {
            let Some(said) = answers.remove(&hand_in) else {
                continue;
            };
            let merge = match said.answer {
                Told::Landed { commit } => {
                    // Work started since the hand-in is the agent's open work now, so the folder and its start stay as they are.
                    let idle = lock(&self.work).started.is_none();
                    if idle {
                        let given = lock(&self.given).clone();
                        if let Some((folder, _)) = given {
                            self.take_landing(&folder, head.clone(), &commit);
                        }
                    }
                    Merge::Landed { commit }
                }
                Told::Refused { why } => Merge::NotLanded { why },
                Told::Clash { files, .. } => Merge::NotLanded {
                    why: format!("it clashed in {}", files.join(", ")),
                },
                _ => continue,
            };
            let mut work = lock(&self.work);
            work.taken.retain(|(_, taken)| *taken != hand_in);
            work.merge.push((head, hand_in, merge, false));
            self.note_taken(&work);
        }
        Ok(())
    }

    /// Notes on disk every hand-in the server took whose end the agent has not been told, so a helper started again reads it again.
    fn note_taken(&self, work: &Work) {
        let mut kept = work.taken.clone();
        kept.extend(
            work.merge
                .iter()
                .filter(|(_, _, _, told)| !told)
                .map(|(head, hand_in, _, _)| (head.clone(), hand_in.clone())),
        );
        write_taken(&taken_at(&self.local.given_at), &kept);
    }

    fn state(&self) -> Result<Told, String> {
        let shared = self.remote.fetch_shared()?;
        let listed = self.remote.ids(&[REDS.to_string()])?;
        let reds = self.open_reds(listed.get(REDS).map(String::as_str))?;
        self.settle()?;
        let (started, handing_in, merge, landed) = {
            let mut work = lock(&self.work);
            // Each hand-in the server took is told: how it ended, or that it waits, oldest first.
            let mut merge: Vec<(String, Merge)> = work
                .merge
                .iter()
                .map(|(head, _, merge, _)| (head.0.clone(), merge.clone()))
                .collect();
            merge.extend(
                work.taken
                    .iter()
                    .map(|(head, _)| (head.0.clone(), Merge::Combining)),
            );
            for (_, _, _, told) in &mut work.merge {
                *told = true;
            }
            self.note_taken(&work);
            // A hand-in whose answer is not read yet is still in flight, whether or not done still waits.
            (
                work.started.clone(),
                work.handing_in || work.awaiting,
                merge,
                work.landed.as_ref().map(|commit| commit.0.clone()),
            )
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
            handing_in,
            reds,
            merge,
            landed,
        })
    }

    /// Asks the remote until the shared branch moves with a change to a path
    /// one of this agent's checks read, or a red is open that this helper has
    /// not told yet, or the wait reaches its limit.
    fn wait(&self) -> Result<Told, String> {
        self.settle()?;
        let deadline = Instant::now() + WAIT_LIMIT;
        let shared_ref = self.remote.shared_ref();
        loop {
            let (seen, open, landed) = {
                let work = lock(&self.work);
                (
                    work.seen.clone(),
                    work.started.is_some(),
                    work.landed.clone(),
                )
            };
            // One ask of the remote covers both the shared branch and the reds ref.
            let listed = self.remote.ids(&[shared_ref.clone(), REDS.to_string()])?;
            let mut news = vec![];
            if !open {
                // The landing of the last work is news at once, since no check of it is left to wait on.
                if let Some(commit) = landed {
                    news.push(Heard::Landed { commit: commit.0 });
                }
            } else if let Some(tip) = listed.get(&shared_ref).map(|id| CommitId(id.clone()))
                && seen.as_ref() != Some(&tip)
            {
                self.remote.fetch_shared()?;
                if let Some(seen) = &seen {
                    news = self.news_between(seen, &tip)?;
                }
                lock(&self.work).seen = Some(tip);
            }
            news.extend(self.untold_reds(listed.get(REDS).map(String::as_str))?);
            if !news.is_empty() || Instant::now() >= deadline {
                return Ok(Told::News { news });
            }
            std::thread::sleep(ASK_EVERY);
        }
    }

    /// One piece of news naming every check that read a path the landings from `seen` to `tip` changed, or none.
    fn news_between(&self, seen: &CommitId, tip: &CommitId) -> Result<Vec<Heard>, String> {
        let changed = self.remote.changed(seen, tip)?;
        let reads = lock(&self.work).reads.clone();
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
            }]
        })
    }

    /// A refusal naming the files in the agent's folder that are not committed, which taking the folder away would delete, with `then` as the step after saving them; `None` when there are none (LAND-104).
    fn at_risk(&self, then: &str) -> Result<Option<Told>, String> {
        let unsaved = self.local.files.unsaved(&self.agent).map_err(|f| {
            format!("The helper could not see what in your folder is not committed: {f}; mend what it names, then try again.")
        })?;
        let Some((folder, paths)) = unsaved else {
            return Ok(None);
        };
        if paths.is_empty() {
            return Ok(None);
        }
        const SHOWN: usize = 20;
        let mut named = paths
            .iter()
            .take(SHOWN)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        if paths.len() > SHOWN {
            named.push_str(&format!(" and {} more", paths.len() - SHOWN));
        }
        Ok(Some(Told::Refused {
            why: format!(
                "the folder {} holds changes that are not committed: {named}. They are at risk: Landfall takes this folder away when work starts again, when the helper stops and, on a Mac, when work lands, and changes not committed would be deleted with it. To keep them, commit them in that folder with git add and git commit; if they are not wanted, delete them or undo them with git restore. Then {then}",
                folder.0
            ),
        }))
    }

    /// The folder the helper last gave and the shared commit it started from,
    /// when the folder holds commits not handed in, which a new start must keep.
    fn not_handed_in(&self) -> Result<Option<(PathBuf, CommitId)>, String> {
        let given = lock(&self.given).clone();
        let Some((folder, at)) = given.map_or_else(|| self.found(), |given| Ok(Some(given)))?
        else {
            return Ok(None);
        };
        let head = match self.local.files.handed_in(&self.agent) {
            Ok(head) => head,
            // Only a folder that is gone holds nothing to lose; one that cannot be read may hold commits (LAND-136).
            Err(f) => match self.local.files.unsaved(&self.agent) {
                Ok(None) => return Ok(None),
                _ => {
                    return Err(format!(
                        "The helper could not read your folder {}: {f}; mend what it names, then try again.",
                        folder.display()
                    ));
                }
            },
        };
        Ok((!self.remote.holds(&at, &head)).then_some((folder, at)))
    }
}

impl OnBranch {
    /// The agent's folder and the shared commit its work started from, found without the note of them, which a crash can cut short (LAND-136); none when there is no folder.
    fn found(&self) -> Result<Option<(PathBuf, CommitId)>, String> {
        let could_not = |f: Fault| {
            format!(
                "The helper could not read your folder: {f}; mend what it names, then try again."
            )
        };
        let Some((folder, _)) = self.local.files.unsaved(&self.agent).map_err(could_not)? else {
            return Ok(None);
        };
        let folder = PathBuf::from(folder.0);
        let head = self.local.files.handed_in(&self.agent).map_err(could_not)?;
        // Work the server took to land later is handed in, so it starts no open work.
        let taken = lock(&self.work).taken.iter().any(|(held, _)| *held == head);
        let at = if taken {
            head
        } else {
            self.remote.started_from(&folder, &head)?
        };
        write_given(&self.local.given_at, &folder, &at);
        *lock(&self.given) = Some((folder.clone(), at.clone()));
        Ok(Some((folder, at)))
    }
}

fn ask_name(ask: &Ask) -> &'static str {
    match ask {
        Ask::StartWork => "start work",
        Ask::RunCheck { .. } => "run checks",
        Ask::Done => "hand in its work",
        Ask::State => "see the state",
        Ask::WaitForNews => "wait for news",
        Ask::Red { .. } => "report a red",
        Ask::Claim { .. } => "claim a red",
        Ask::Release { .. } => "release claims",
        Ask::Stop => "stop the helper",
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
