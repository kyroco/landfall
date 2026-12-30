//! The remote door: the server takes work in through the remote the repository
//! already has, and writes each answer back there (ADR-0024). As often as
//! its owner set, it asks the remote for its refs with git, fetches the branches when one
//! changed, and lands each branch whose newest commit is a hand-in. It also
//! takes each red report and each claim of a red on a branch, and writes every
//! open red to `refs/landfall/reds` (ADR-0031, ADR-0033). It keeps a bare git folder of its own and
//! is the only thing that touches it; the server's repository is reached only
//! through `GitWork`, by git packs.
//!
//! On the server, `HandIns` fills `AgentFiles` with the work each agent handed
//! in. The door runs no command and no code of the repository (only the merge part's
//! agent does, ADR-0032), and looks up no check to land work: the results an
//! agent reports are kept for other agents' own checks (ADR-0029).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use landfall_core::{
    AgentFiles, AgentName, Answer, CheckName, CheckRun, CommitId, FIXER, Fault, Flow, Folder,
    FrontDoor, GitWork, KeptRed, Red, Request, ResultStore,
};
use serde::{Deserialize, Serialize};

use crate::wire::{Ran, RedTold, Said, Told, claim_told, close_told};

/// The subject of the commit on top of an agent's work that hands it in.
pub const HAND_IN: &str = "landfall: hand in";
/// The subject of an answer commit.
pub const ANSWER: &str = "landfall: answer";
/// The subject of the commit that tells an agent the server has its hand-in and is still landing it, which the final answer replaces on the same ref.
pub const TAKEN: &str = "landfall: taken";
/// The body of a taken commit for a hand-in that waits for its branch's earlier one, which a merge agent is landing.
pub const QUEUED: &str = "queued";
/// The body of a taken commit for a hand-in whose landing made way for someone else's push and is landed again (ADR-0054).
pub const AGAIN: &str = "again";
/// Where the answer to the hand-in on branch `<branch>` is: `ANSWERS` then the branch.
pub const ANSWERS: &str = "refs/landfall/answers/";
/// Where the kept results are, as one file in one commit.
pub const RESULTS: &str = "refs/landfall/results";
/// The name of that file.
pub const RESULTS_FILE: &str = "results.sqlite";
/// The subject of the commit on top of a branch that reports a red on the shared branch.
pub const RED: &str = "landfall: red";
/// Where every open red is, as one file in one commit.
pub const REDS: &str = "refs/landfall/reds";
/// The name of that file.
pub const REDS_FILE: &str = "reds.json";
/// The subject of the commit on top of a branch that claims a red on the shared branch.
pub const CLAIM: &str = "landfall: claim";
/// The subject of the commit on top of a branch that lets go of every red its holder holds on the shared branch.
pub const RELEASE: &str = "landfall: release";
/// The subject of the commit on top of a branch that closes a red as false, with the reason in its body.
pub const CLOSE: &str = "landfall: close";
/// Where the notes are: one record per landing commit, written only by the server, so the door may force-push it.
pub const NOTES: &str = "refs/notes/landfall";
/// Where the door keeps the remote's answers as it last fetched them, so a server that is new to the remote
/// knows what another server already answered there.
const THEIRS: &str = "refs/landfall/theirs/";
/// Where the door keeps the remote's notes as it last fetched them, until the server has taken them in.
const THEIR_NOTES: &str = "refs/landfall/their-notes";
/// Where a fetch puts the remote's reds file, until the flow has taken it in.
const THEIR_REDS: &str = "refs/landfall/their-reds";
/// Where a fetch puts the remote's kept results, until they are taken in.
const THEIR_RESULTS: &str = "refs/landfall/their-results";
/// The remote's reds file as the door last saw it there: taken in, or pushed.
const SEEN_REDS: &str = "refs/landfall/seen-reds";
/// The remote's kept results as the door last saw them there: taken in, or pushed.
const SEEN_RESULTS: &str = "refs/landfall/seen-results";
/// How long the server waits between two looks at the remote's refs, unless its owner says otherwise.
pub const EVERY: Duration = Duration::from_secs(10);
/// How long a hand-in's work may run before the agent is told it is taken: a clean landing takes about a second, so only a merge agent's work outlasts this.
const TAKEN_AFTER: Duration = Duration::from_secs(5);

/// How long a look at the remote's refs may take before it is ended and tried again next round: a healthy look takes under a second (LAND-81).
const LOOK_LIMIT: Duration = Duration::from_secs(10);
/// How long a fetch or a push may go with no news of its progress before it is ended and tried again: one that moves sends news every second (LAND-81, Robert: "2 minutes is fine").
const QUIET_LIMIT: Duration = Duration::from_secs(120);
/// How long git is given to clean up after it is asked to stop.
const GRACE: Duration = Duration::from_secs(2);

/// Where the door keeps the remote's branches in its own folder.
const IN: &str = "refs/landfall/in/";

/// How the log's line starts when the remote cannot be reached.
pub const UNREACHED: &str = "Landfall could not reach the remote";

/// Writes `line` to the server's log, standard error, after the local time.
pub fn say(line: &str) {
    let now = jiff::ZonedDateTime::now().strftime("%Y-%m-%d %-I:%M:%S %p");
    eprintln!("{now}  {line}");
}

/// The `GIT_SSH_COMMAND` that makes git sign in with the SSH key file at
/// `key` and nothing else, so the remote's host can tell the server from the
/// owner's own agents (ADR-0041).
pub fn ssh_command(key: &Path) -> String {
    let quoted = key.display().to_string().replace('\'', "'\\''");
    format!("ssh -i '{quoted}' -o IdentitiesOnly=yes -o BatchMode=yes")
}

/// What git printed when it failed, on one line, with any user name and
/// password taken out of addresses, since an https address can hold a token.
pub fn plain(printed: &str) -> String {
    let mut out = String::new();
    let mut rest = printed;
    while let Some(at) = rest.find("://") {
        out.push_str(&rest[..at + 3]);
        rest = &rest[at + 3..];
        let host_end = rest
            .find(|c: char| c.is_whitespace() || c == '/')
            .unwrap_or(rest.len());
        if let Some(sign_in) = rest[..host_end].rfind('@') {
            rest = &rest[sign_in + 1..];
        }
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What git printed on its standard error, with its progress lines taken out,
/// so the log keeps only why it failed.
fn without_progress(printed: &str) -> String {
    printed
        .split(['\r', '\n'])
        .filter(|line| {
            let line = line.trim();
            let line = line.strip_prefix("remote: ").unwrap_or(line);
            let counted = line.split_once(':').is_some_and(|(what, rest)| {
                what.chars().all(|c| c.is_ascii_alphabetic() || c == ' ')
                    && rest.trim_start().starts_with(|c: char| c.is_ascii_digit())
            });
            !counted && !line.starts_with("Total ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Whether the log last said the remote could not be reached, or pushed to,
/// and why, so the same reason is written once and not every round.
pub struct Reach {
    failed: &'static str,
    again: &'static str,
    why: Option<String>,
}

impl Default for Reach {
    fn default() -> Self {
        Reach {
            failed: UNREACHED,
            again: "Landfall reached the remote again.",
            why: None,
        }
    }
}

impl Reach {
    fn pushing() -> Self {
        Reach {
            failed: "Landfall could not push to the remote",
            again: "Landfall pushed to the remote again.",
            why: None,
        }
    }

    pub fn failed(&mut self, why: &str) {
        if self.why.as_deref() != Some(why) {
            say(&format!("{}: {why}", self.failed));
            self.why = Some(why.to_string());
        }
    }

    pub fn reached(&mut self) {
        if self.why.take().is_some() {
            say(self.again);
        }
    }
}

/// The body of a hand-in commit: the results of the checks the agent ran.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct HandIn {
    #[serde(default)]
    pub results: Vec<Reported>,
}

/// One check the agent ran, and how it went.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Reported {
    pub check: String,
    #[serde(flatten)]
    pub ran: Ran,
}

/// The body of a red report commit: the failing check, what it printed, and
/// the shared commits it was found on.
#[derive(Debug, Serialize, Deserialize)]
pub struct RedReport {
    pub check: String,
    pub printed: String,
    pub landings: Vec<String>,
}

/// The body of a claim commit: the number of the red the agent claims.
#[derive(Debug, Serialize, Deserialize)]
pub struct ClaimReport {
    pub red: u64,
}

/// The body of a close commit: the number of the red to close as false, and why it is false.
#[derive(Debug, Serialize, Deserialize)]
pub struct CloseReport {
    pub red: u64,
    pub why: String,
}

/// The body of a release commit: the branch whose claims the agent lets go of.
#[derive(Debug, Serialize, Deserialize)]
pub struct ReleaseReport {
    pub holder: String,
}

/// The door's own git folder and what it knows of the remote.
pub struct Remote {
    folder: PathBuf,
    url: String,
    shared: String,
    git: Arc<dyn GitWork>,
    /// How git signs in to the remote when the owner gave the server a key of its own.
    ssh: Option<String>,
    /// The work each agent handed in, as the first parent of its hand-in commit.
    handed: Mutex<HashMap<AgentName, CommitId>>,
    /// Held while pushing, so two pushes never race each other, with what the log last said of a push.
    pushing: Mutex<Reach>,
    /// The newest commit the remote's shared branch and the server's were both known to hold.
    level: Mutex<Option<CommitId>>,
    /// The commits of every landing that made way for someone else's push, whose work is landed again.
    displaced: Mutex<HashSet<String>>,
    /// The hand-ins whose landings made way, as the branch and the hand-in commit, until a round lands them again.
    /// Kept here because the agent's branch may hold something else by then.
    again: Mutex<Vec<(String, String)>>,
    /// Held while an answer is written, so two threads answering the same branch never drop each other's answer from its chain.
    answering: Mutex<()>,
}

/// Opens the door's own folder under `data` for the remote at `url`, whose
/// branch `shared` is the shared branch, making it when it is not there yet.
/// Git reaches the remote through `ssh` when it is given, as `ssh_command` makes it.
pub fn open(
    data: &Path,
    url: &str,
    shared: &str,
    git: Arc<dyn GitWork>,
    ssh: Option<String>,
) -> Result<Arc<Remote>, Fault> {
    let remote = Remote {
        folder: data.join("remote.git"),
        url: url.to_string(),
        shared: shared.to_string(),
        git,
        ssh,
        handed: Mutex::default(),
        pushing: Mutex::new(Reach::pushing()),
        level: Mutex::default(),
        displaced: Mutex::default(),
        again: Mutex::default(),
        answering: Mutex::default(),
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
    // The remote's branch as it was last seen, so a push made while the server was down is known to have only added commits.
    if let Ok(seen) = remote.remote_shared()
        && remote.git.holds(&remote.git.tip()?, &seen)?
    {
        *lock(&remote.level) = Some(seen);
    }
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

    /// Runs git in the door's folder to reach the remote, and on failure
    /// hands back git's own words, for the server's log only.
    fn reach(&self, args: &[&str]) -> Result<String, Fault> {
        self.reach_printed(args).0
    }

    /// The same, also handing back what git printed on its standard output when it failed.
    fn reach_printed(&self, args: &[&str]) -> (Result<String, Fault>, String) {
        let look = args[0] == "ls-remote";
        let mut git = Command::new("git");
        git.arg("--git-dir").arg(&self.folder);
        if !look {
            // A fetch kept as one pack reports its bytes as they arrive, where one unpacked object by object says nothing until each object is whole.
            git.args(["-c", "fetch.unpackLimit=1"]);
        }
        git.arg(args[0]);
        if !look {
            // Git's progress is how a fetch or push that is still moving shows it, and a quiet one never shows its own side's.
            git.arg("--progress");
        }
        git.args(&args[1..])
            .envs(self.ssh.iter().map(|ssh| ("GIT_SSH_COMMAND", ssh)));
        watched(git, args[0])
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

    /// A hand-in commit inside `work` that the shared branch lacks, left there when an agent kept committing on top of one it made itself.
    fn old_hand_in(&self, work: &CommitId) -> Result<Option<String>, Fault> {
        let shared = format!("^{}", self.remote_shared()?.0);
        let listed = self.text(&["log", "--format=%H%x00%s", &work.0, &shared])?;
        Ok(listed.lines().find_map(|line| {
            let (commit, subject) = line.split_once('\0')?;
            (subject == HAND_IN).then(|| commit.to_string())
        }))
    }

    /// Takes a move of the shared branch that someone else made on the remote into the server's own branch,
    /// so the server neither pushes an older copy nor lands work on one.
    fn follow(&self) -> Result<(), Fault> {
        let (theirs, ours) = (self.remote_shared()?, self.git.tip()?);
        if theirs != ours {
            self.bring(&ours)?;
            if self.within(&ours, &theirs) {
                self.take_in(&ours, &theirs)?;
                self.git.move_shared(&ours, &theirs)?;
            } else if !self.within(&theirs, &ours) {
                // Each holds a commit the other lacks, which the next push settles.
                return Ok(());
            }
        }
        *lock(&self.level) = Some(theirs);
        Ok(())
    }

    /// Whether `newer` holds `older`, both in the door's folder.
    fn within(&self, older: &CommitId, newer: &CommitId) -> bool {
        self.run(&["merge-base", "--is-ancestor", &older.0, &newer.0], None)
            .is_ok()
    }

    /// Gives the server's repository every commit of `theirs` that `ours` lacks.
    fn take_in(&self, ours: &CommitId, theirs: &CommitId) -> Result<(), Fault> {
        let wanted = format!("{}\n^{}\n", theirs.0, ours.0);
        let pack = self.run(
            &["pack-objects", "--revs", "--stdout", "-q"],
            Some(wanted.as_bytes()),
        )?;
        self.git.take_in(&pack)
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

    /// Brings in only the notes the door's folder lacks, so each push sends new notes and not the whole history.
    fn bring_notes(&self, notes: &CommitId) -> Result<(), Fault> {
        let wanted = format!("{}^{{commit}}", notes.0);
        if self.run(&["cat-file", "-e", &wanted], None).is_ok() {
            return Ok(());
        }
        let held = self
            .text(&["rev-parse", "--verify", "-q", NOTES])
            .ok()
            .map(CommitId);
        let pack = self.git.pack(notes, held.as_ref())?;
        self.run(&["index-pack", "--stdin", "--fix-thin"], Some(&pack))?;
        Ok(())
    }

    /// Pushes the server's shared branch, every answer, the kept results and the notes to the remote.
    fn publish(&self) -> Result<(), Fault> {
        let mut pushing = lock(&self.pushing);
        self.push_all(&mut pushing)
    }

    /// What a push of the shared branch at `tip`, every answer, the kept
    /// results and the notes sends after the remote's address, and the notes it sends.
    /// Also hands back each seen ref with the commit of the results or reds it sends, for the door to note once they are there.
    fn sent(&self, tip: &CommitId) -> Result<Sent, Fault> {
        self.bring(tip)?;
        let mut specs = vec![format!("{}:refs/heads/{}", tip.0, self.shared)];
        if !self.refs(ANSWERS, "objectname")?.is_empty() {
            specs.push("+refs/landfall/answers/*:refs/landfall/answers/*".to_string());
        }
        // Each is sent by the commit read now, so the door notes as seen only what went out.
        let mut seen = vec![];
        for (own, noted) in [(RESULTS, SEEN_RESULTS), (REDS, SEEN_REDS)] {
            if let Ok(id) = self.text(&["rev-parse", "--verify", "-q", own]) {
                specs.push(format!("+{id}:{own}"));
                seen.push((noted, id));
            }
        }
        let notes = self.git.notes()?;
        if let Some(notes) = &notes {
            self.bring_notes(notes)?;
            specs.push(format!("+{}:{NOTES}", notes.0));
        }
        Ok((specs, notes, seen))
    }

    /// The push `publish` makes, while `pushing` is held. It is all or
    /// nothing, so an answer that says a landing landed goes out only with the
    /// landing. When the remote refuses the shared branch, as a host's rule
    /// does for a sign-in it does not allow, the server's branch goes back to
    /// the remote's, and every answer whose landing that took back becomes a
    /// refusal before the answers go out (ADR-0041).
    fn push_all(&self, pushing: &mut Reach) -> Result<(), Fault> {
        self.take_away_stale()?;
        let tip = self.git.tip()?;
        let (specs, notes, seen) = self.sent(&tip)?;
        let mut args = vec!["push", "--atomic", "--porcelain", self.url.as_str()];
        args.extend(specs.iter().map(String::as_str));
        let (pushed, printed) = self.reach_printed(&args);
        let Err(fault) = pushed else {
            pushing.reached();
            self.set_remote_shared(&tip);
            *lock(&self.level) = Some(tip);
            if let Some(notes) = &notes {
                // The door's own notes ref moves only once the remote has them, so the next pack holds only new notes.
                let _ = self.run(&["update-ref", NOTES, &notes.0], None);
            }
            // The remote now holds the reds and results this push sent, so only another server's later change is taken in.
            for (noted, id) in &seen {
                let _ = self.run(&["update-ref", noted, id], None);
            }
            return Ok(());
        };
        let Some(why) = self.refused_shared(&printed, "[remote rejected]") else {
            let moved = self.refused_shared(&printed, "[rejected]").is_some();
            if moved && self.overtaken(&tip).unwrap_or(false) {
                return self.push_all(pushing);
            }
            // Nothing went out, and the next round pushes it all again.
            pushing.failed(&fault.0);
            return Err(fault);
        };
        pushing.failed(&format!("{} {why}", fault.0));
        self.take_back(&tip)?;
        self.refuse_taken_back()?;
        // The shared branch is now where the remote has it, so this push sends only the answers.
        self.push_all(pushing)
    }

    /// Takes away on the remote, in a push of its own, every answer of a gone branch whose name clashes with one
    /// of the door's, since git takes no such name away and makes the other in one push.
    fn take_away_stale(&self) -> Result<(), Fault> {
        let ours = self.refs(ANSWERS, "objectname")?;
        let tips = self.refs(IN, "objectname")?;
        // The answer of a branch the remote still has is never taken away.
        let gone: Vec<String> = self
            .refs(THEIRS, "objectname")?
            .into_keys()
            .filter(|stale| !tips.contains_key(stale))
            .filter(|stale| ours.keys().any(|branch| clash(branch, stale)))
            .collect();
        if gone.is_empty() {
            return Ok(());
        }
        let specs: Vec<String> = gone
            .iter()
            .map(|stale| format!(":{ANSWERS}{stale}"))
            .collect();
        let mut args = vec!["push", "--atomic", "--porcelain", self.url.as_str()];
        args.extend(specs.iter().map(String::as_str));
        if let Err(fault) = self.reach(&args) {
            // The remote may have taken them away all the same, so the next try asks only for what it still holds.
            let answered = format!("+{ANSWERS}*:{THEIRS}*");
            let _ = self.reach(&["fetch", "--prune", self.url.as_str(), &answered]);
            return Err(fault);
        }
        for stale in gone {
            self.run(&["update-ref", "-d", &format!("{THEIRS}{stale}")], None)?;
        }
        Ok(())
    }

    /// Whether someone else moved the shared branch on the remote, so that the server's branch now holds
    /// that move and no longer stands at `tip`. Called while `pushing` is held.
    fn overtaken(&self, tip: &CommitId) -> Result<bool, Fault> {
        self.reach(&[
            "fetch",
            self.url.as_str(),
            &format!("+refs/heads/{0}:{IN}{0}", self.shared),
        ])?;
        self.follow()?;
        Ok(self.git.tip()? != *tip || self.make_way(tip)?)
    }

    /// Moves the server's branch from `tip` to the remote's when someone else added commits there before the
    /// landings on `tip` were pushed. The answer of each of those landings, which no agent has seen, is taken away,
    /// and the next round lands its work again on top of the new commits (ADR-0054). Says whether it did.
    fn make_way(&self, tip: &CommitId) -> Result<bool, Fault> {
        let theirs = self.remote_shared()?;
        // A branch rewritten on the remote may have dropped a landing on purpose, so nothing is landed again onto it.
        let added = lock(&self.level)
            .as_ref()
            .is_some_and(|level| self.within(level, &theirs));
        if !added || self.within(&theirs, tip) {
            return Ok(false);
        }
        self.take_in(tip, &theirs)?;
        let unpushed: HashSet<String> = self
            .text(&["rev-list", &tip.0, &format!("^{}", theirs.0)])?
            .lines()
            .map(str::to_string)
            .collect();
        // The answers change before the branch does, so none ever says landed for a landing the branch lost: a taken commit
        // on top says the hand-in is landed again, and a server started again finds it there (LAND-105).
        for (branch, hand_in, landed) in self.answered_landed()? {
            if unpushed.contains(&landed.0) {
                self.write_answer(&branch, &hand_in, &format!("{TAKEN}\n\n{AGAIN}\n"))?;
                self.land_again(&branch, &hand_in);
            }
        }
        lock(&self.displaced).extend(unpushed);
        if self.git.move_shared(tip, &theirs)? == landfall_core::Move::SomeoneMovedIt {
            return Err(Fault(
                "a landing was made while the remote's branch was taken in".to_string(),
            ));
        }
        *lock(&self.level) = Some(theirs);
        say(&format!(
            "Someone else pushed to {} first, so Landfall lands again what it had not pushed yet.",
            self.shared
        ));
        Ok(true)
    }

    /// Tells `flow` where the remote's shared branch is, and shows each landing the remote refused as not landed. One that made way for someone else's push is landed again, so it is not shown.
    fn tell_published(&self, flow: &Flow) {
        let taken_back = self
            .remote_shared()
            .and_then(|published| flow.published(&published))
            .unwrap_or_default();
        for (agent, lost) in taken_back {
            if !lock(&self.displaced).contains(&lost.0) {
                flow.not_landed(
                    &agent,
                    &format!("the remote refused the push to {}", self.shared),
                );
            }
        }
    }

    /// Has the next round land the hand-in commit `hand_in` of `branch` again.
    fn land_again(&self, branch: &str, hand_in: &str) {
        let mut again = lock(&self.again);
        let one = (branch.to_string(), hand_in.to_string());
        if !again.contains(&one) {
            again.push(one);
        }
    }

    /// Notes in the door's folder that the remote's shared branch is at `at`.
    fn set_remote_shared(&self, at: &CommitId) {
        let _ = self.run(
            &["update-ref", &format!("{IN}{}", self.shared), &at.0],
            None,
        );
    }

    /// Answers the hand-in commit `hand_in` on `branch` with `said`, which says
    /// its work landed as `landed`, and pushes it with the landing. Hands back
    /// the answer given, a refusal when the remote refused the landing, or a fault when the work is to be landed again.
    fn publish_landing(
        &self,
        branch: &str,
        hand_in: &str,
        said: &Said,
        landed: &CommitId,
    ) -> Result<Said, Fault> {
        let mut pushing = lock(&self.pushing);
        // A landing that another refused push took back is refused too, and its answer never says it landed.
        if self.git.holds(&self.git.tip()?, landed)? {
            self.answer(branch, hand_in, said)?;
            // A push that fails now is tried again next round, with this answer beside its landing.
            let _ = self.push_all(&mut pushing);
            if self.git.holds(&self.git.tip()?, landed)? {
                return Ok(said.clone());
            }
        }
        if lock(&self.displaced).contains(&landed.0) {
            self.land_again(branch, hand_in);
            return Err(Fault(
                "the work is landed again in the next round".to_string(),
            ));
        }
        let refused = self.refused_push();
        self.answer(branch, hand_in, &refused)?;
        let _ = self.push_all(&mut pushing);
        Ok(refused)
    }

    /// The answer to a hand-in whose landing the remote refused.
    fn refused_push(&self) -> Said {
        Said {
            answer: Told::Refused {
                why: format!(
                    "The remote refused Landfall's push to {}. Start the server with --ssh-key and a key that may push there",
                    self.shared
                ),
            },
            news: vec![],
        }
    }

    /// Moves the server's branch back from `tip` to the remote's, when the remote's is one `tip` holds.
    fn take_back(&self, tip: &CommitId) -> Result<(), Fault> {
        let listed = self.reach(&[
            "ls-remote",
            self.url.as_str(),
            &format!("refs/heads/{}", self.shared),
        ])?;
        let theirs = CommitId(listed.split('\t').next().unwrap_or_default().to_string());
        // A move someone else made on the remote is followed as before; only the server's own landings are taken back, and a branch already level has none.
        if theirs == *tip || !self.git.holds(tip, &theirs)? {
            return Err(Fault("the remote's branch moved on its own".to_string()));
        }
        // A landing made on top meanwhile is pushed, refused and taken back the same way.
        if self.git.move_shared(tip, &theirs)? == landfall_core::Move::SomeoneMovedIt {
            return Err(Fault(
                "a landing was made while the branch was taken back".to_string(),
            ));
        }
        self.set_remote_shared(&theirs);
        Ok(())
    }

    /// Makes every answer that says its work landed, on a landing the shared branch no longer holds, a refusal.
    fn refuse_taken_back(&self) -> Result<(), Fault> {
        let tip = self.git.tip()?;
        for (branch, hand_in, landed) in self.answered_landed()? {
            if !self.git.holds(&tip, &landed)? {
                self.answer(&branch, &hand_in, &self.refused_push())?;
            }
        }
        Ok(())
    }

    /// Every answer whose hand-in it is the newest word on, and that says its work landed, as the branch, its hand-in commit and
    /// the landing. An answer the remote already had is left out, and so is one below a newer word on the same hand-in (LAND-105).
    fn answered_landed(&self) -> Result<Vec<(String, String, CommitId)>, Fault> {
        let mut found = vec![];
        let theirs = self.refs(THEIRS, "objectname")?;
        let tip = self.git.tip()?;
        for branch in self.refs(ANSWERS, "objectname")?.into_keys() {
            let mut args = vec![
                "log".to_string(),
                "--format=%H%x00%P%x00%s".to_string(),
                format!("{ANSWERS}{branch}"),
                "--not".to_string(),
                tip.0.clone(),
            ];
            args.extend(theirs.get(&branch).cloned());
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let mut seen = HashSet::new();
            for line in self.text(&args)?.lines() {
                let mut parts = line.splitn(3, '\0');
                let (id, parents, subject) = (
                    parts.next().unwrap_or_default(),
                    parts.next().unwrap_or_default(),
                    parts.next().unwrap_or_default(),
                );
                if subject != ANSWER && subject != TAKEN {
                    continue;
                }
                let hand_in = first(parents).to_string();
                if !seen.insert(hand_in.clone()) || subject != ANSWER {
                    continue;
                }
                let body = self.text(&["log", "-1", "--format=%b", id])?;
                if let Ok(Said {
                    answer: Told::Landed { commit },
                    ..
                }) = serde_json::from_str(&body)
                {
                    found.push((branch.clone(), hand_in, CommitId(commit)));
                }
            }
        }
        Ok(found)
    }

    /// Why the shared branch was not pushed, from what `git push --porcelain` printed, when the reason starts with `with`:
    /// "[remote rejected]" when the remote itself refused it, "[rejected]" when git saw the remote's branch had moved.
    fn refused_shared(&self, printed: &str, with: &str) -> Option<String> {
        let shared = format!(":refs/heads/{}", self.shared);
        printed.lines().find_map(|line| {
            let mut parts = line.split('\t');
            let (flag, refs, summary) = (parts.next()?, parts.next()?, parts.next()?);
            (flag == "!" && refs.ends_with(&shared) && summary.starts_with(with))
                .then(|| summary.to_string())
        })
    }

    /// Takes in what another server wrote on the remote, as the last fetch brought it: its answer to each
    /// branch's newest hand-in that the door has not answered, and its notes, `notes`, merged into the server's,
    /// which already holds `held`, the notes the remote had before.
    fn catch_up(&self, notes: Option<&CommitId>, held: Option<&CommitId>) -> Result<(), Fault> {
        let tips = self.refs(IN, "objectname")?;
        // An answer of a gone branch whose name clashes with a branch the remote has is never read again, and the
        // remote may hold that branch's answer, which the door's would make every push fail.
        for stale in self.refs(ANSWERS, "objectname")?.into_keys() {
            if !tips.contains_key(&stale) && tips.keys().any(|branch| clash(branch, &stale)) {
                self.run(&["update-ref", "-d", &format!("{ANSWERS}{stale}")], None)?;
            }
        }
        let ours = self.refs(ANSWERS, "parent)%00%(subject")?;
        let answers = |line: &str, tip: &str| {
            line.split_once('\0')
                .is_some_and(|(parent, subject)| subject == ANSWER && first(parent) == tip)
        };
        for (branch, line) in self.refs(THEIRS, "objectname)%00%(parent)%00%(subject")? {
            let Some((answer, line)) = line.split_once('\0') else {
                continue;
            };
            let Some(tip) = tips.get(&branch) else {
                continue;
            };
            if answers(line, tip) && !ours.get(&branch).is_some_and(|own| answers(own, tip)) {
                self.run(&["update-ref", &format!("{ANSWERS}{branch}"), answer], None)?;
            }
        }
        let Some(notes) = notes else {
            return Ok(());
        };
        if self.git.notes()?.as_ref() != Some(notes) {
            // Only the notes the server lacks are packed.
            let wanted = match held {
                Some(held) => format!("{}\n^{}\n", notes.0, held.0),
                None => format!("{}\n", notes.0),
            };
            let pack = self.run(
                &["pack-objects", "--revs", "--stdout", "-q"],
                Some(wanted.as_bytes()),
            )?;
            self.git.take_in(&pack)?;
            self.git.take_notes(notes)?;
        }
        // Only now does the door count the remote's notes as seen, so a failure above fetches and merges them again.
        self.run(&["update-ref", NOTES, &notes.0], None)?;
        Ok(())
    }

    /// Writes `bytes` as the file `name` in a commit with no parent, under the
    /// subject `message`, and points `at` to that commit.
    fn keep_file(&self, at: &str, name: &str, message: &str, bytes: &[u8]) -> Result<(), Fault> {
        let blob =
            String::from_utf8_lossy(&self.run(&["hash-object", "-w", "--stdin"], Some(bytes))?)
                .trim()
                .to_string();
        let listing = format!("100644 blob {blob}\t{name}\n");
        let tree = String::from_utf8_lossy(&self.run(&["mktree"], Some(listing.as_bytes()))?)
            .trim()
            .to_string();
        let commit = self.text(&["commit-tree", "--no-gpg-sign", &tree, "-m", message])?;
        self.run(&["update-ref", at, &commit], None)?;
        Ok(())
    }

    /// Writes `said` as the answer to the hand-in commit `hand_in` on `branch`.
    fn answer(&self, branch: &str, hand_in: &str, said: &Said) -> Result<(), Fault> {
        let json = serde_json::to_string(said)
            .map_err(|e| Fault(format!("could not write the answer: {e}")))?;
        self.write_answer(branch, hand_in, &format!("{ANSWER}\n\n{json}\n"))
    }

    /// Writes the taken commit for the hand-in commit `hand_in` on `branch`, which says the work is being landed.
    fn taken(&self, branch: &str, hand_in: &str) -> Result<(), Fault> {
        self.write_answer(branch, hand_in, &format!("{TAKEN}\n\n"))
    }

    /// Writes the taken commit for the hand-in commit `hand_in` on `branch` that waits for the branch's earlier hand-in, which a merge agent
    /// is landing, so the agent is answered at once and the server lands this one next (LAND-105).
    fn queued(&self, branch: &str, hand_in: &str) -> Result<(), Fault> {
        self.write_answer(branch, hand_in, &format!("{TAKEN}\n\n{QUEUED}\n"))
    }

    /// Writes a commit with `hand_in`'s tree and `message` on top of it as the answer on `branch`. The answer the branch held before,
    /// the server's own or else the one the remote had, is its second parent, so no answer is lost to a later one: readers take the
    /// first parent, and the helper reads down the chain for work a merge agent took (LAND-105).
    fn write_answer(&self, branch: &str, hand_in: &str, message: &str) -> Result<(), Fault> {
        let _answering = lock(&self.answering);
        let tree = format!("{hand_in}^{{tree}}");
        let mut args = vec![
            "commit-tree".to_string(),
            "--no-gpg-sign".to_string(),
            tree,
            "-p".to_string(),
            hand_in.to_string(),
        ];
        let held = [ANSWERS, THEIRS].iter().find_map(|at| {
            self.text(&["rev-parse", "-q", "--verify", &format!("{at}{branch}")])
                .ok()
                .filter(|id| !id.is_empty())
        });
        // The chain starts at a taken commit, so a branch whose work no merge agent took keeps answers of one parent, which a helper
        // older than LAND-105 reads too.
        let chained = held.filter(|held| {
            self.text(&["log", "-1", "--format=%P%x00%s", held])
                .is_ok_and(|line| {
                    line.split_once('\0')
                        .is_some_and(|(parents, subject)| subject == TAKEN || parents.contains(' '))
                })
        });
        args.extend(
            chained
                .into_iter()
                .flat_map(|held| ["-p".to_string(), held]),
        );
        args.extend(["-F".to_string(), "-".to_string()]);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let commit = String::from_utf8_lossy(&self.run(&args, Some(message.as_bytes()))?)
            .trim()
            .to_string();
        // The branch hands in now, so an answer whose name clashes with it is of a gone branch, since git keeps no two such branches.
        for stale in self
            .refs(ANSWERS, "objectname")?
            .into_keys()
            .filter(|stale| clash(branch, stale))
        {
            self.run(&["update-ref", "-d", &format!("{ANSWERS}{stale}")], None)?;
        }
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

/// Lists red numbers for a log line, as "1, 2", or "none" when there are none.
/// Whether the branch names `one` and `other` clash, one inside the other, so git cannot keep refs of both.
fn clash(one: &str, other: &str) -> bool {
    let inside = |outer: &str, inner: &str| {
        inner
            .strip_prefix(outer)
            .is_some_and(|rest| rest.starts_with('/'))
    };
    inside(one, other) || inside(other, one)
}

/// What a push sends: its refspecs, the notes it sends, and each seen ref with the commit sent for it.
type Sent = (Vec<String>, Option<CommitId>, Vec<(&'static str, String)>);

/// The first of the parents `%(parent)` lists, which is the hand-in an answer answers.
fn first(parents: &str) -> &str {
    parents.split(' ').next().unwrap_or_default()
}

fn red_numbers(numbers: &[u64]) -> String {
    if numbers.is_empty() {
        return "none".to_string();
    }
    numbers
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Runs `git`, a git command that reaches a remote with `verb` (ls-remote, fetch or push), and hands back what it printed, or on failure git's own words in plain text and what it printed on its standard output.
/// A look still running after `LOOK_LIMIT`, or a fetch or push that sends no
/// news of its progress for `QUIET_LIMIT` (so it must be given --progress), is
/// asked to stop, which also stops the ssh or https helper it started, and fails.
pub fn watched(mut git: Command, verb: &str) -> (Result<String, Fault>, String) {
    let ran = |e: std::io::Error| Fault(format!("could not run git {verb}: {e}"));
    let look = verb == "ls-remote";
    // A sign-in git cannot make on its own must fail, not wait for a person.
    git.env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match git.spawn() {
        Ok(child) => child,
        Err(e) => return (Err(ran(e)), String::new()),
    };
    let pid = child.id();
    let (sent, heard) = mpsc::channel();
    let news = sent.clone();
    let stderr = child.stderr.take().map(|mut stderr| {
        std::thread::spawn(move || {
            let (mut all, mut chunk) = (vec![], [0; 4096]);
            while let Ok(read @ 1..) = stderr.read(&mut chunk) {
                all.extend_from_slice(&chunk[..read]);
                let _ = news.send(None);
            }
            all
        })
    });
    std::thread::spawn(move || {
        let _ = sent.send(Some(child.wait_with_output()));
    });
    let limit = if look { LOOK_LIMIT } else { QUIET_LIMIT };
    let mut until = Instant::now() + limit;
    let out = loop {
        match heard.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(Some(out)) => break out,
            // A look has 10 seconds in all, since it sends no news until it is done.
            Ok(None) if look => {}
            Ok(None) => until = Instant::now() + limit,
            Err(_) => {
                end(pid, &heard);
                let fault = Fault(if look {
                    format!(
                        "git {} did not finish within {} seconds, so Landfall ended it",
                        verb,
                        limit.as_secs()
                    )
                } else {
                    format!(
                        "git {} sent nothing for {} seconds, so Landfall ended it",
                        verb,
                        limit.as_secs()
                    )
                });
                return (Err(fault), String::new());
            }
        }
    };
    let out = match out {
        Ok(out) => out,
        Err(e) => return (Err(ran(e)), String::new()),
    };
    let printed = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() {
        return (Ok(printed), String::new());
    }
    let said = stderr
        .and_then(|reading| reading.join().ok())
        .unwrap_or_default();
    let words = plain(&without_progress(&String::from_utf8_lossy(&said)));
    let fault = Fault(if words.is_empty() {
        format!("git {} failed ({})", verb, out.status)
    } else {
        words
    });
    (Err(fault), printed)
}

/// Asks git at `pid` and every program under it to stop, so git takes away its
/// lock and part-written files, and ends any still running after `GRACE`.
/// Returns once git has ended and `ended` has heard it.
fn end<T>(pid: u32, ended: &mpsc::Receiver<Option<T>>) {
    // Not every git stops the ssh or https helper it started, so each is asked by name.
    let mut programs = under(pid);
    programs.push(pid.to_string());
    let signal = |name: &str, programs: &[String]| {
        let _ = Command::new("kill")
            .arg(name)
            .args(programs)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    };
    signal("-TERM", &programs);
    let since = Instant::now();
    loop {
        match ended.recv_timeout(GRACE.saturating_sub(since.elapsed())) {
            Ok(Some(_)) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
            // News that came while git stopped is not its end.
            Ok(None) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => break,
        }
    }
    signal("-KILL", &programs);
    while let Ok(None) = ended.recv() {}
}

/// Every program running under the program `pid`, however deep, by process id.
fn under(pid: u32) -> Vec<String> {
    let listed = Command::new("pgrep")
        .args(["-P", &pid.to_string()])
        .stderr(Stdio::null())
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_default();
    let mut found = vec![];
    for child in listed.split_whitespace() {
        if let Ok(child_pid) = child.parse::<u32>() {
            found.extend(under(child_pid));
            found.push(child.to_string());
        }
    }
    found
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
    opening: String,
    /// The red report, claim and release commits already answered, by branch, so a later answer on the same ref, such as a merge agent's, does not make one look unanswered; two agents' claims can be the same commit.
    told: Mutex<HashSet<(String, String)>>,
    /// The remote's reds and results files that failed once to be taken in, so a second failure passes them over.
    failed: Mutex<HashSet<String>>,
    /// Whether a round has taken up the hand-ins taken commits name below each branch's newest, which this server does once.
    walked: Mutex<bool>,
}

impl RemoteDoor {
    /// The door over `remote`, which it asks for work again `every` so long,
    /// keeping the results agents report in `results`, and which says `opening`
    /// once it has first reached the remote.
    pub fn new(
        remote: Arc<Remote>,
        results: Arc<dyn ResultStore>,
        every: Duration,
        opening: String,
    ) -> Self {
        RemoteDoor {
            remote,
            results,
            every,
            opening,
            told: Mutex::default(),
            failed: Mutex::default(),
            walked: Mutex::default(),
        }
    }

    /// Whether the remote's file `id`, which failed to be taken in, is passed over: a failure that passes, such as a
    /// full disk, is tried again in the next round, and only a file that fails again is passed over.
    fn pass_over(&self, id: &str, fault: Fault) -> Result<(), Fault> {
        if lock(&self.failed).insert(id.to_string()) {
            return Err(fault);
        }
        Ok(())
    }
}

impl FrontDoor for RemoteDoor {
    fn serve(&self, flow: &Flow) -> Result<(), Fault> {
        let landing: Mutex<HashSet<String>> = Mutex::default();
        let mut seen = String::new();
        let mut reach = Reach::default();
        let mut opened = false;
        std::thread::scope(|threads| {
            loop {
                match self.round(flow, &mut seen, &landing) {
                    Ok(handed_in) => {
                        flow.looked();
                        if opened {
                            reach.reached();
                        } else {
                            reach = Reach::default();
                            say(&self.opening);
                            opened = true;
                            // Once the remote's reds and notes are taken in: a check the server stopped before it finished is found by its landing's note and run again, and the fixer takes on only reds that are open on the remote.
                            flow.check_unfinished();
                        }
                        for (branch, hand_in) in handed_in {
                            let landing = &landing;
                            threads.spawn(move || {
                                self.land(flow, &branch, &hand_in);
                                lock(landing).remove(&branch);
                            });
                        }
                    }
                    // The remote may be out of reach for a while; the next round tries again.
                    Err(fault) => reach.failed(&fault.0),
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
        let listed = remote.reach(&[
            "ls-remote",
            &remote.url,
            "refs/heads/*",
            "refs/landfall/*",
            NOTES,
        ])?;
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
            let branches = format!("+refs/heads/*:{IN}*");
            let answered = format!("+{ANSWERS}*:{THEIRS}*");
            let notes = format!("+{NOTES}:{THEIR_NOTES}");
            let mut fetch = vec![
                "fetch",
                "--prune",
                remote.url.as_str(),
                &branches,
                &answered,
            ];
            // The remote's notes are fetched only when they are not the ones the door last saw there.
            let held = remote
                .text(&["rev-parse", "--verify", "-q", NOTES])
                .ok()
                .map(CommitId);
            let their_notes = theirs
                .get(NOTES)
                .map(|id| CommitId(id.to_string()))
                .filter(|id| held.as_ref() != Some(id));
            if their_notes.is_some() {
                fetch.push(&notes);
            }
            // The reds file and the kept results are fetched only when the remote's are not the ones the door last saw there.
            let changed = |name: &str, seen: &str| {
                theirs.get(name).is_some_and(|id| {
                    remote
                        .text(&["rev-parse", "--verify", "-q", seen])
                        .ok()
                        .as_deref()
                        != Some(*id)
                })
            };
            let reds_changed = changed(REDS, SEEN_REDS);
            let results_changed = changed(RESULTS, SEEN_RESULTS);
            let reds = format!("+{REDS}:{THEIR_REDS}");
            let results = format!("+{RESULTS}:{THEIR_RESULTS}");
            if reds_changed {
                fetch.push(&reds);
            }
            if results_changed {
                fetch.push(&results);
            }
            remote.reach(&fetch)?;
            // What another server wrote on the remote is taken in before anything is pushed over it.
            remote.catch_up(their_notes.as_ref(), held.as_ref())?;
            self.take_theirs(flow, reds_changed, results_changed)?;
            *seen = heads;
        }
        // A reds file that fails to write is tried again next round, since the ref still differs.
        let _ = self.announce(flow);
        let answers = remote.refs(ANSWERS, "objectname")?;
        let results = remote.refs(RESULTS, "objectname")?;
        let reds = remote.refs(REDS, "objectname")?;
        // A failure leaves the branch as it was, and the next round tries again.
        let _ = remote.follow();
        let shared = theirs.get(format!("refs/heads/{}", remote.shared).as_str());
        let behind = shared != Some(&remote.git.tip()?.0.as_str())
            || answers.iter().any(|(branch, id)| {
                theirs.get(format!("{ANSWERS}{branch}").as_str()) != Some(&id.as_str())
            })
            || results
                .values()
                .any(|id| theirs.get(RESULTS) != Some(&id.as_str()))
            || reds
                .values()
                .any(|id| theirs.get(REDS) != Some(&id.as_str()))
            || remote
                .git
                .notes()?
                .is_some_and(|notes| theirs.get(NOTES) != Some(&notes.0.as_str()));
        if behind {
            // A push that fails is tried again next round, since the remote still differs.
            let _ = remote.publish();
        }
        // A taken commit does not answer its hand-in, so a server restarted during a merge takes the hand-in up again.
        let newest = remote.refs(ANSWERS, "parent)%00%(subject")?;
        let newest_is = |kind: &str| -> BTreeMap<String, String> {
            newest
                .iter()
                .filter_map(|(branch, line)| {
                    let (parent, subject) = line.split_once('\0')?;
                    (subject == kind).then(|| (branch.clone(), first(parent).to_string()))
                })
                .collect()
        };
        let answered = newest_is(ANSWER);
        let taken = newest_is(TAKEN);
        // A hand-in with no answer yet, or one being landed, may be the fix for a red, so its holder's claims stay with it.
        let listed_in = remote.refs(IN, "objectname)%00%(subject")?;
        let walked = *lock(&self.walked);
        if !walked && self.take_up_taken(&listed_in).is_ok() {
            *lock(&self.walked) = true;
        }
        let mut waiting: HashSet<String> = lock(landing).iter().cloned().collect();
        waiting.extend(listed_in.iter().filter_map(|(branch, line)| {
            let (tip, subject) = line.split_once('\0')?;
            (subject == HAND_IN && answered.get(branch).map(String::as_str) != Some(tip))
                .then(|| branch.clone())
        }));
        waiting.extend(lock(&remote.again).iter().map(|(branch, _)| branch.clone()));
        let mut new = vec![];
        // A landing that made way is taken up from its own commit, whatever its branch holds now.
        lock(&remote.again).retain(|(branch, hand_in)| {
            let free = lock(landing).insert(branch.clone());
            if free {
                new.push((branch.clone(), hand_in.clone()));
            }
            !free
        });
        let mut reported = false;
        for (branch, line) in listed_in {
            let Some((tip, subject)) = line.split_once('\0') else {
                continue;
            };
            if branch == remote.shared || answered.get(&branch).map(String::as_str) == Some(tip) {
                continue;
            }
            // A red report is answered here in the round, since it needs no thread to land.
            if subject == RED {
                let answered = (branch.clone(), tip.to_string());
                if lock(&self.told).contains(&answered) {
                    continue;
                }
                self.take_red(flow, &branch, tip);
                lock(&self.told).insert(answered);
                reported = true;
                continue;
            }
            // A claim is answered here too, in the same round as a red report.
            if subject == CLAIM {
                let answered = (branch.clone(), tip.to_string());
                if lock(&self.told).contains(&answered) {
                    continue;
                }
                self.take_claim(flow, &branch, tip);
                lock(&self.told).insert(answered);
                reported = true;
                continue;
            }
            // A close is answered in the same round too, so the reds file goes out with it.
            if subject == CLOSE {
                let answered = (branch.clone(), tip.to_string());
                if lock(&self.told).contains(&answered) {
                    continue;
                }
                self.take_close(flow, &branch, tip);
                lock(&self.told).insert(answered);
                reported = true;
                continue;
            }
            // A release is answered in the same round too, so the reds file goes out with it.
            if subject == RELEASE {
                let answered = (branch.clone(), tip.to_string());
                if lock(&self.told).contains(&answered) {
                    continue;
                }
                self.take_release(flow, &branch, tip, &waiting);
                lock(&self.told).insert(answered);
                reported = true;
                continue;
            }
            if subject != HAND_IN {
                continue;
            }
            if !lock(landing).insert(branch.clone()) {
                // The branch's earlier hand-in is with a merge agent, so this one is answered now as waiting for it, and is
                // landed after it from its own commit, whatever the branch holds by then.
                let one = (branch.clone(), tip.to_string());
                if taken.get(&branch).is_some_and(|earlier| earlier != tip)
                    && !lock(&remote.again).contains(&one)
                    && remote.queued(&branch, tip).is_ok()
                {
                    remote.land_again(&branch, tip);
                    reported = true;
                }
                continue;
            }
            lock(&remote.again)
                .retain(|(other, hand_in)| (other, hand_in.as_str()) != (&branch, tip));
            say(&format!("A hand-in arrived from {branch} ({tip})."));
            new.push((branch, tip.to_string()));
        }
        if reported {
            // The answers and the reds file go out in one push.
            let _ = self.announce(flow);
            let _ = remote.publish();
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
                    // A landing the remote never had goes out with its answer, as a new landing does.
                    if let Some(said) = answer_and_push(remote, &branch, &hand_in, said) {
                        told(&branch, &said);
                    }
                    lock(landing).remove(&branch);
                }
            }
        }
        // A landing whose push failed before is told of once a later push gets it to the remote.
        remote.tell_published(flow);
        Ok(to_land)
    }

    /// Takes in the remote's reds file when `reds`, and its kept results when `results`, as the last fetch brought
    /// them: another server's reds stand in for the flow's, and its results join the ones kept here.
    fn take_theirs(&self, flow: &Flow, reds: bool, results: bool) -> Result<(), Fault> {
        let remote = &self.remote;
        if reds {
            let id = remote.text(&["rev-parse", "--verify", THEIR_REDS])?;
            let taken = remote
                .run(&["cat-file", "blob", &format!("{id}:{REDS_FILE}")], None)
                .and_then(|file| {
                    serde_json::from_slice::<Vec<RedTold>>(&file).map_err(|_| {
                        Fault("the reds file is not written as ADR-0031 says".to_string())
                    })
                })
                .and_then(|told| {
                    let kept: Vec<KeptRed> = told.into_iter().map(KeptRed::from).collect();
                    flow.take_reds(&kept)
                });
            // A reds file that cannot be taken in twice, such as one that gives two reds one number, is passed over, and the flow's own reds go out in its place.
            match taken {
                Ok(()) => remote.run(&["update-ref", REDS, &id], None).map(|_| ())?,
                Err(fault) => self.pass_over(&id, fault)?,
            }
            remote.run(&["update-ref", SEEN_REDS, &id], None)?;
        }
        if results {
            let id = remote.text(&["rev-parse", "--verify", THEIR_RESULTS])?;
            // Results are what agents look up to skip a run, so a file that cannot be taken in twice costs only runs.
            if let Err(fault) = remote
                .run(&["cat-file", "blob", &format!("{id}:{RESULTS_FILE}")], None)
                .and_then(|file| self.results.take_in(&file))
            {
                self.pass_over(&id, fault)?;
            }
            // The remote's file stays as it is, since the results kept here now hold it, until the next results are kept.
            remote.run(&["update-ref", RESULTS, &id], None)?;
            remote.run(&["update-ref", SEEN_RESULTS, &id], None)?;
        }
        Ok(())
    }

    /// Has the next rounds land every hand-in a taken commit names on a branch's answers and no answer there answers, other than the
    /// branch's newest hand-in, which a round takes up anyway: a server started during a merge, or in a new clone, so lands work a
    /// merge agent took though later work went in on top of it (LAND-105). `listed_in` is each branch's tip and its subject.
    fn take_up_taken(&self, listed_in: &BTreeMap<String, String>) -> Result<(), Fault> {
        let remote = &self.remote;
        let shared = remote.git.tip()?;
        let ours = remote.refs(ANSWERS, "objectname")?;
        let theirs = remote.refs(THEIRS, "objectname")?;
        for (branch, line) in listed_in {
            let tip = line.split_once('\0').map_or(line.as_str(), |(tip, _)| tip);
            let Some(chain) = ours.get(branch).or_else(|| theirs.get(branch)) else {
                continue;
            };
            // The answers come newest first, and a hand-in's answer is always newer than its taken commit.
            let listed = remote.text(&["log", "--format=%P%x00%s", chain, "--not", &shared.0])?;
            let mut answered = HashSet::new();
            let mut open: Vec<String> = vec![];
            for line in listed.lines() {
                let Some((parents, subject)) = line.split_once('\0') else {
                    continue;
                };
                let hand_in = first(parents).to_string();
                if subject == ANSWER {
                    answered.insert(hand_in);
                } else if subject == TAKEN
                    && hand_in != tip
                    && !answered.contains(&hand_in)
                    && !open.contains(&hand_in)
                {
                    open.push(hand_in);
                }
            }
            for hand_in in open.iter().rev() {
                say(&format!(
                    "{branch} has a hand-in a merge agent took that was never answered ({hand_in}), so it is landed again."
                ));
                remote.land_again(branch, hand_in);
            }
        }
        Ok(())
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
                remote.keep_file(RESULTS, RESULTS_FILE, "landfall: results", &bytes)?;
            }
        }
        let work = CommitId(remote.text(&["rev-parse", "--verify", &format!("{hand_in}^1")])?);
        if let Some(old) = remote.old_hand_in(&work)? {
            return Err(Fault(format!(
                "your work has an old hand-in commit inside it, {old}, which must not land; run `git rebase --onto {old}^ {old}` where your commits are to drop it, then hand in again"
            )));
        }
        let agent = AgentName(branch.to_string());
        remote.handed().insert(agent.clone(), work);
        flow.handle(&agent, Request::StartWork)?;
        Ok(())
    }

    /// Writes every open red as the reds file when it differs from the one the
    /// door's reds ref holds, so a listener sees each new red once.
    fn announce(&self, flow: &Flow) -> Result<(), Fault> {
        let remote = &self.remote;
        let at_work = flow.fixer_at_work();
        let reds: Vec<RedTold> = flow
            .reds()?
            .into_iter()
            .map(|kept| RedTold {
                // A red the fixer fixed keeps the fixer's claim.
                fixer_on: at_work
                    && kept.fixed.is_none()
                    && kept.claimed.as_ref().is_some_and(|by| by.0 == FIXER),
                ..RedTold::from(kept)
            })
            .collect();
        let held = remote
            .run(&["cat-file", "blob", &format!("{REDS}:{REDS_FILE}")], None)
            .ok();
        let bytes = serde_json::to_vec(&reds)
            .map_err(|e| Fault(format!("could not write the reds: {e}")))?;
        // With no reds and no reds ref yet, there is nothing to announce.
        let same = match &held {
            Some(held) => *held == bytes,
            None => reds.is_empty(),
        };
        if !same {
            remote.keep_file(REDS, REDS_FILE, "landfall: reds", &bytes)?;
        }
        Ok(())
    }

    /// Takes the red report commit `report` on `branch` into the flow, and answers it on that branch.
    fn take_red(&self, flow: &Flow, branch: &str, report: &str) {
        let said = match self.red_said(flow, branch, report) {
            Ok(said) => said,
            Err(fault) => refused(&fault),
        };
        told(branch, &said);
        let _ = self.remote.answer(branch, report, &said);
    }

    /// Takes the claim commit `claim` on `branch` into the flow, and answers it on that branch.
    fn take_claim(&self, flow: &Flow, branch: &str, claim: &str) {
        let said = match self.claim_said(flow, branch, claim) {
            Ok(said) => said,
            Err(fault) => Said {
                answer: Told::Refused {
                    why: format!("the server could not take the claim: {fault}"),
                },
                news: vec![],
            },
        };
        told(branch, &said);
        let _ = self.remote.answer(branch, claim, &said);
    }

    /// Reads the claim in the commit `claim`, gives the red to `branch` through the flow,
    /// and says whether it won.
    fn claim_said(&self, flow: &Flow, branch: &str, claim: &str) -> Result<Said, Fault> {
        let remote = &self.remote;
        let body = remote.text(&["log", "-1", "--format=%b", claim])?;
        let asked: ClaimReport = serde_json::from_str(&body)
            .map_err(|_| Fault("the claim is not written as ADR-0033 says".to_string()))?;
        let kept = flow.claim_red(&AgentName(branch.to_string()), asked.red)?;
        let number = kept.number;
        let answer = claim_told(kept, branch);
        let line = match &answer {
            Told::Claimed { .. } => format!("{branch} won red {number}."),
            _ => format!("{branch} did not win red {number}."),
        };
        say(&line);
        Ok(Said {
            answer,
            news: vec![],
        })
    }

    /// Takes the close commit `close` on `branch` into the flow, and answers it on that branch.
    fn take_close(&self, flow: &Flow, branch: &str, close: &str) {
        let said = match self.close_said(flow, branch, close) {
            Ok(said) => said,
            Err(fault) => Said {
                answer: Told::Refused {
                    why: format!("the server could not close the red: {fault}"),
                },
                news: vec![],
            },
        };
        told(branch, &said);
        let _ = self.remote.answer(branch, close, &said);
    }

    /// Reads the close in the commit `close`, closes the red as false for `branch` through the flow, and says what became of it.
    fn close_said(&self, flow: &Flow, branch: &str, close: &str) -> Result<Said, Fault> {
        let body = self.remote.text(&["log", "-1", "--format=%b", close])?;
        let asked: CloseReport = serde_json::from_str(&body)
            .map_err(|_| Fault("the close is not written as ADR-0049 says".to_string()))?;
        let why = asked.why.trim();
        if why.is_empty() {
            return Err(Fault(
                "a close must say in one sentence why the red is false".to_string(),
            ));
        }
        let kept = flow.close_red(&AgentName(branch.to_string()), asked.red, why)?;
        let number = kept.number;
        let answer = close_told(kept);
        if matches!(answer, Told::Closed { .. }) {
            say(&format!("{branch} closed red {number} as false: {why}"));
        }
        Ok(Said {
            answer,
            news: vec![],
        })
    }

    /// Takes the release commit `release` on `branch` into the flow, and answers it on that branch.
    fn take_release(&self, flow: &Flow, branch: &str, release: &str, waiting: &HashSet<String>) {
        let said = match self.release_said(flow, branch, release, waiting) {
            Ok(said) => said,
            Err(fault) => Said {
                answer: Told::Refused {
                    why: format!("the server could not release the claims: {fault}"),
                },
                news: vec![],
            },
        };
        told(branch, &said);
        let _ = self.remote.answer(branch, release, &said);
    }

    /// Reads the release in the commit `release`, lets go of the reds its holder holds
    /// through the flow, and says which reds were released, or which stay with the fix its holder handed in.
    fn release_said(
        &self,
        flow: &Flow,
        branch: &str,
        release: &str,
        waiting: &HashSet<String>,
    ) -> Result<Said, Fault> {
        let remote = &self.remote;
        let body = remote.text(&["log", "-1", "--format=%b", release])?;
        let asked: ReleaseReport = serde_json::from_str(&body)
            .map_err(|_| Fault("the release is not written as ADR-0033 says".to_string()))?;
        let holder = &asked.holder;
        // A hand-in with no answer yet may be the fix, so its holder's claims stay with that fix.
        if waiting.contains(holder) {
            let holder_name = AgentName(holder.clone());
            let with_fix: Vec<u64> = flow
                .reds()?
                .into_iter()
                .filter(|red| red.claimed.as_ref() == Some(&holder_name) && red.fixed.is_none())
                .map(|red| red.number)
                .collect();
            say(&format!(
                "{branch} asked to release the claims of {holder}: reds {} stay with the fix {holder} handed in, which has no answer yet.",
                red_numbers(&with_fix)
            ));
            return Ok(Said {
                answer: Told::Released {
                    holder: holder.clone(),
                    reds: vec![],
                    with_fix,
                },
                news: vec![],
            });
        }
        let holder_name = AgentName(asked.holder.clone());
        let reds = flow.release_reds(&holder_name)?;
        let numbers: Vec<u64> = reds.iter().map(|red| red.number).collect();
        // A red the flow kept claimed stays with a fix that landed but is not yet on the remote, or whose test has not run yet.
        let with_fix: Vec<u64> = flow
            .reds()?
            .into_iter()
            .filter(|red| red.claimed.as_ref() == Some(&holder_name) && red.fixed.is_none())
            .map(|red| red.number)
            .collect();
        let listed = red_numbers(&numbers);
        say(&format!(
            "{branch} released the claims of {}: reds {listed}.",
            asked.holder
        ));
        Ok(Said {
            answer: Told::Released {
                holder: asked.holder,
                reds: numbers,
                with_fix,
            },
            news: vec![],
        })
    }

    /// Reads the red report in the commit `report`, keeps it through the flow,
    /// and says which red it became.
    fn red_said(&self, flow: &Flow, branch: &str, report: &str) -> Result<Said, Fault> {
        let remote = &self.remote;
        let body = remote.text(&["log", "-1", "--format=%b", report])?;
        let red: RedReport = serde_json::from_str(&body)
            .map_err(|_| Fault("the red report is not written as ADR-0031 says".to_string()))?;
        // Every listener is told where the red was found, so a report that names no landing has nothing to announce.
        if red.landings.is_empty() {
            return Err(Fault(
                "the red report names no landing; list the shared commits the check failed on"
                    .to_string(),
            ));
        }
        let check = red.check.clone();
        let kept = flow.report_red(Red {
            check: CheckName(red.check),
            printed: red.printed,
            landings: red.landings.into_iter().map(CommitId).collect(),
            // A report says where a check fails, and not whose landing broke it.
            broke: vec![],
        })?;
        say(&format!(
            "{branch} reported check {check} red on the shared branch, as red {}.",
            kept.number
        ));
        Ok(Said {
            answer: Told::Reported {
                red: kept.number,
                check,
            },
            news: vec![],
        })
    }

    /// Hands the work in, writes the answer and pushes it with the shared branch. Work still running after `TAKEN_AFTER` is first told as taken.
    fn land(&self, flow: &Flow, branch: &str, hand_in: &str) {
        let remote = &self.remote;
        let agent = AgentName(branch.to_string());
        let (sent, heard) = mpsc::channel();
        let said = std::thread::scope(|threads| {
            threads.spawn(move || {
                let said = self
                    .hand_in(flow, &agent)
                    .unwrap_or_else(|fault| refused(&fault));
                let _ = sent.send(said);
            });
            match heard.recv_timeout(TAKEN_AFTER) {
                Ok(said) => said,
                Err(_) => {
                    // The final answer replaces this taken commit on the same ref.
                    let _ = remote.taken(branch, hand_in);
                    let _ = remote.publish();
                    heard.recv().unwrap_or_else(|_| {
                        refused(&Fault(
                            "the hand-in stopped before it was answered".to_string(),
                        ))
                    })
                }
            }
        });
        if let Some(said) = answer_and_push(remote, branch, hand_in, said) {
            told(branch, &said);
        }
        // The landing is told of only once the remote has it and before its branch stops landing, so a release meanwhile keeps the claims it fixes.
        remote.tell_published(flow);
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

/// Writes `said` as the answer to the hand-in commit `hand_in` on `branch` and pushes it, a landing in one push with its answer, and hands back the answer the agent was given, or `None` when it is not answered yet and the next round tries again.
fn answer_and_push(remote: &Remote, branch: &str, hand_in: &str, said: Said) -> Option<Said> {
    if let Told::Landed { commit } = &said.answer {
        let landed = CommitId(commit.clone());
        return remote.publish_landing(branch, hand_in, &said, &landed).ok();
    }
    if remote.answer(branch, hand_in, &said).is_ok() {
        // A push that fails now is tried again next round.
        let _ = remote.publish();
    }
    Some(said)
}

/// Writes to the log what a hand-in on `branch` was answered, by branch names and commit ids only.
fn told(branch: &str, said: &Said) {
    let line = match &said.answer {
        Told::Landed { commit } => format!("{branch} landed as {commit}."),
        Told::Clash { with, .. } if with.is_empty() => {
            format!("{branch} clashed with work already on the shared branch.")
        }
        Told::Clash { with, .. } => format!("{branch} clashed with {}.", with.join(", ")),
        Told::Refused { why } => format!("{branch} was refused: {why}."),
        _ => return,
    };
    say(&line);
}

fn refused(fault: &Fault) -> Said {
    Said {
        answer: Told::Refused {
            why: format!("the server could not land this hand-in: {fault}"),
        },
        news: vec![],
    }
}

/// On the server, the files of each hand-in: an agent's folder is on its own
/// machine, so only the work it handed in is known here.
pub struct HandIns(pub Arc<Remote>);

impl AgentFiles for HandIns {
    fn give(&self, agent: &AgentName, _at: &CommitId) -> Result<Folder, Fault> {
        // The agent made its own folder from the remote.
        Ok(Folder(agent.0.clone()))
    }

    fn handed_in(&self, agent: &AgentName) -> Result<CommitId, Fault> {
        self.0
            .handed()
            .get(agent)
            .cloned()
            .ok_or_else(|| Fault(format!("{} has handed nothing in", agent.0)))
    }

    fn content(&self, agent: &AgentName, _path: &str) -> Result<Option<String>, Fault> {
        Err(Fault(format!(
            "{}'s files are not seen from the server",
            agent.0
        )))
    }
}
