//! The flow: take work in, merge it, land it or tell the agent. No check is
//! looked up or run to land work; checks belong to the agent's own folder.
//! It knows each part only by the point it fills.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::points::{
    AgentName, Board, CheckName, CommitId, Event, Fault, Folder, GitWork, Input, JobKind, KeptRed,
    Landing, Merge, Move, NewsDesk, OpenWork, Parts, Red, Reds, Shown, Whose, counted,
};

/// What the front door asks of the flow for an agent. An agent's checks, its
/// view of the state and its wait for news are answered beside the agent, by
/// the helper, and never come here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    StartWork,
    /// I am done: the agent's new commits come with it as a git pack.
    Done(Vec<u8>),
}

/// The flow's answer to one request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The agent's folder.
    Started { folder: Folder },
    /// The work is on the shared branch as `commit`.
    Landed { commit: CommitId },
    /// The work changed the same lines as the agents in `with`, in these files,
    /// and the merge step could not combine them.
    Clash {
        files: Vec<String>,
        with: Vec<AgentName>,
    },
    /// The request cannot be done as asked; the words say what to do instead.
    Refused(String),
}

/// The answer to one request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub answer: Answer,
}

/// A landing on the shared branch: whose work it was, the shared commit it
/// was merged onto, that work, the commit it landed as, and whether a merge
/// agent combined it.
struct Landed {
    agent: AgentName,
    onto: CommitId,
    work: CommitId,
    landed: CommitId,
    by_agent: bool,
    /// When its work was taken in, and how much of the time since a merge spent on it.
    began: Instant,
    combined: Option<Duration>,
    /// Its place on the board, which it keeps until it is told of or taken back.
    _shown: Shown,
}

/// The name the fixer holds reds and lands under. No branch can have it, since a branch name holds no space.
pub const FIXER: &str = "Landfall's supervising agent";

/// Where the fixer is. Only one fix is made at a time.
enum Fixing {
    Idle,
    /// It is at work. `again` says a check ended meanwhile, so the reds are looked at once more after it, and `taken` holds each red an agent took over from it meanwhile.
    Working {
        again: bool,
        taken: Vec<(u64, AgentName)>,
    },
    /// Its fix is on the shared branch, and the check of that landing has not ended.
    Landed(Unsure),
}

/// The reds only the check of the fixer's landing can tell of, since the fixer did not say it left them.
#[derive(Default)]
struct Unsure {
    reds: Vec<u64>,
    /// Why the try was cut short, when it was.
    cut_short: Option<String>,
}

impl Fixing {
    /// The fixer sets out, and nothing has happened meanwhile.
    fn working() -> Self {
        Fixing::Working {
            again: false,
            taken: vec![],
        }
    }
}

/// The core. It holds the parts and which agents have work open. A copy of it is the same flow.
#[derive(Clone)]
pub struct Flow {
    parts: Parts,
    open: Arc<Mutex<BTreeMap<AgentName, OpenWork>>>,
    /// The landings not yet told of, kept until the front door says where they are published, or `None` when each is told of as it lands.
    held: Option<Arc<Mutex<Vec<Landed>>>>,
    fixing: Arc<Mutex<Fixing>>,
}

impl Flow {
    /// A flow over `parts`, with every agent's open work as it was last kept.
    pub fn new(parts: Parts) -> Result<Self, Fault> {
        let open = parts.work.open_work()?;
        Ok(Flow {
            parts,
            open: Arc::new(Mutex::new(open)),
            held: None,
            fixing: Arc::new(Mutex::new(Fixing::Idle)),
        })
    }

    /// The same flow, which takes no landing as a fix, starts no check and tells no
    /// one of a landing until `published` says the published shared branch holds it.
    pub fn held_until_published(self) -> Self {
        Flow {
            held: Some(Arc::default()),
            ..self
        }
    }

    /// Says the published shared branch is at `published`. Each held landing it
    /// holds is told of now, in the order they landed; each the shared branch no
    /// longer holds was taken back, so it is told of never and other open works
    /// stop counting it; the rest wait for a later call. Hands back each one
    /// taken back, with whose it was, for the front door knows why.
    pub fn published(&self, published: &CommitId) -> Result<Vec<(AgentName, CommitId)>, Fault> {
        let Some(held) = &self.held else {
            return Ok(vec![]);
        };
        let mut taken_back: Vec<(AgentName, CommitId)> = vec![];
        let mut fix_lost = false;
        {
            let mut ready = vec![];
            let mut held = held.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            // The tip is read under the lock a landing takes to be held, so a landing made meanwhile is not taken for one taken back.
            let tip = self.parts.git.tip()?;
            for landing in std::mem::take(&mut *held) {
                match (
                    self.parts.git.holds(published, &landing.landed),
                    self.parts.git.holds(&tip, &landing.landed),
                ) {
                    (Ok(true), _) => ready.push(landing),
                    (Ok(false), Ok(false)) => {
                        fix_lost |= landing.agent.0 == FIXER;
                        taken_back.push((landing.agent, landing.landed));
                    }
                    // A landing whose place cannot be read now is kept, so it is not lost.
                    _ => held.push(landing),
                }
            }
            // The published landings are told of under the lock, before a release can look again, and before the work book, so a write that fails loses none of them.
            for landing in ready {
                self.tell_landed(landing);
            }
        }
        if fix_lost {
            // Nobody waits for the answer of a lost fix, so what it was for is looked at again on the branch as it is now.
            self.set_fixing(Fixing::Idle);
            let flow = self.clone();
            std::thread::spawn(move || flow.fix_what_is_left());
        }
        if !taken_back.is_empty() {
            let mut open = self.open_work();
            for work in open.values_mut() {
                work.landed_since
                    .retain(|landing| !taken_back.iter().any(|(_, lost)| *lost == landing.after));
            }
            self.parts.work.keep(&open)?;
        }
        Ok(taken_back)
    }

    /// Answers one request from `agent`.
    pub fn handle(&self, agent: &AgentName, request: Request) -> Result<Reply, Fault> {
        let answer = match request {
            Request::StartWork => self.start_work(agent)?,
            Request::Done(pack) => self.done(agent, &pack)?,
        };
        Ok(Reply { answer })
    }

    /// Keeps a red reported on the shared branch, by Landfall's own check agent
    /// inside the server or through the remote, and hands it back with its number.
    pub fn report_red(&self, red: Red) -> Result<KeptRed, Fault> {
        keep_red(&*self.parts.news, &*self.parts.board, red)
    }

    /// Closes red `number` as false for `by`, with the reason `why`, and hands the red back as it is after, so the asker sees whether it was open.
    pub fn close_red(&self, by: &AgentName, number: u64, why: &str) -> Result<KeptRed, Fault> {
        let was_open = self
            .reds()
            .unwrap_or_default()
            .iter()
            .any(|kept| kept.number == number && is_open(kept));
        let kept = self
            .parts
            .news
            .close_red(number, by, why)?
            .ok_or_else(|| Fault(format!("there is no red {number}")))?;
        if was_open && kept.closed.is_some() {
            self.parts.board.happened(Event::Closed {
                number,
                check: kept.red.check.clone(),
            });
        }
        Ok(kept)
    }

    /// Gives red `number` to `agent` when nobody holds it and it is not fixed, and hands the red back as it is after, so the asker sees whether it won.
    /// An agent whose landing broke the red wins it from the fixer too, until the fixer has a fix (ADR-0076).
    pub fn claim_red(&self, agent: &AgentName, number: u64) -> Result<KeptRed, Fault> {
        let fixer = AgentName(FIXER.to_string());
        // Held through the claim, so a fix is in hand either before it or after it, and one of the two wins.
        let mut fixing = self.fixing();
        let mut taken = match &mut *fixing {
            Fixing::Working { taken, .. } => self
                .reds()?
                .iter()
                .any(|kept| {
                    kept.number == number
                        && kept.claimed.as_ref() == Some(&fixer)
                        && kept.red.broke.contains(agent)
                })
                .then_some(taken),
            Fixing::Idle | Fixing::Landed(_) => None,
        };
        let kept = self
            .parts
            .news
            .claim_red(number, agent, taken.as_ref().map(|_| &fixer))?
            .ok_or_else(|| Fault(format!("there is no red {number}")))?;
        if let Some(taken) = &mut taken
            && kept.claimed.as_ref() == Some(agent)
        {
            taken.push((number, agent.clone()));
        }
        Ok(kept)
    }

    /// Whether the fixer is at work and has no fix yet, so an agent whose landing broke what it is on can take that over.
    pub fn fixer_at_work(&self) -> bool {
        matches!(*self.fixing(), Fixing::Working { .. })
    }

    /// Lets go of every red `holder` holds that is not fixed and has no landed fix waiting for its test, for whatever started that worker once it ends, so the next claim wins; no timer does this.
    pub fn release_reds(&self, holder: &AgentName) -> Result<Vec<KeptRed>, Fault> {
        let Some(held) = &self.held else {
            return self.parts.news.release_reds(holder);
        };
        // The release is made under the lock a held landing is told of under, so a fix is never told of between the look and the release.
        let held = held.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        // A landing not yet published may be the fix, so its agent's claims stay with it until it is told of.
        if held.iter().any(|landing| landing.agent == *holder) {
            return Ok(vec![]);
        }
        self.parts.news.release_reds(holder)
    }

    /// Every red, open and fixed, oldest first.
    pub fn reds(&self) -> Result<Vec<KeptRed>, Fault> {
        self.parts.news.reds()
    }

    /// Keeps `reds`, as another server left them, in place of every red kept now.
    pub fn take_reds(&self, reds: &[KeptRed]) -> Result<(), Fault> {
        self.parts.news.take_reds(reds)
    }

    /// Notes on the board that the front door has just looked for new work, for the front door to call each time it reached where work comes from.
    pub fn looked(&self) {
        self.parts.board.looked();
    }

    /// Shows on the board that `agent`'s work did not land, and why, for the front door to call when a landing it had made is refused where it is published.
    pub fn not_landed(&self, agent: &AgentName, why: &str) {
        self.parts.board.happened(Event::NotLanded {
            agent: agent.clone(),
            why: why.to_string(),
        });
    }

    fn start_work(&self, agent: &AgentName) -> Result<Answer, Fault> {
        // The tip is read under the lock a landing holds while it moves, so no landing is missed or counted twice.
        let tip = {
            let mut open = self.open_work();
            let tip = self.parts.git.tip()?;
            open.insert(
                agent.clone(),
                OpenWork {
                    started: tip.clone(),
                    landed_since: vec![],
                },
            );
            self.parts.work.keep(&open)?;
            tip
        };
        let folder = self.parts.files.give(agent, &tip)?;
        Ok(Answer::Started { folder })
    }

    fn done(&self, agent: &AgentName, pack: &[u8]) -> Result<Answer, Fault> {
        if !self.open_work().contains_key(agent) {
            return Ok(refused_without_work());
        }
        self.parts.git.take_in(pack)?;
        let work = self.parts.files.handed_in(agent)?;
        self.bring_in(agent, work)
    }

    /// Lands `work` as `land_or_tell` does, and shows on the board when it could not land.
    fn bring_in(&self, agent: &AgentName, work: CommitId) -> Result<Answer, Fault> {
        let answer = self.land_or_tell(agent, work);
        if let Some(why) = not_landed_since(&answer) {
            self.not_landed(agent, &why);
        }
        answer
    }

    /// Lands `work`, which the git part holds, on the shared branch as `agent`'s, or says with whose work it clashes.
    fn land_or_tell(&self, agent: &AgentName, mut work: CommitId) -> Result<Answer, Fault> {
        let began = Instant::now();
        let mut combined_in: Option<Duration> = None;
        let show = || Shown::new(&self.parts.board, JobKind::Landing, &agent.0, &[]);
        let mut shown = show();
        let mut by_agent = false;
        let (landed, tip) = loop {
            let tip = self.parts.git.tip()?;
            // Another thread already landed this combined work, so this agent's open work only closes.
            if by_agent && self.parts.git.holds(&tip, &work)? {
                let mut open = self.open_work();
                self.close(&mut open, agent, None)?;
                break (tip.clone(), tip);
            }
            let whose = if by_agent {
                Whose::Combined
            } else {
                Whose::Agent(agent.clone())
            };
            let merged = match self.parts.git.merge(&tip, &work, &whose)? {
                Merge::Merged(merged) => merged,
                // Only work git cannot merge as text goes to the merge step, so clean work never waits on it.
                Merge::Clash(files) => {
                    // The merge step shows the work while it has it.
                    drop(shown);
                    let since = Instant::now();
                    let merge = self
                        .parts
                        .merger
                        .combine(agent, &tip, &work, &whose, &files)?;
                    shown = show();
                    *combined_in.get_or_insert_default() += since.elapsed();
                    match merge {
                        Merge::Merged(combined) => {
                            // A retry must merge the combined commit, or a landing made meanwhile sends the same clash to another merge agent.
                            work = combined.clone();
                            by_agent = true;
                            // A combined commit that misses the newest tip must merge onto it again, so it does not land as it is.
                            if !self.parts.git.holds(&combined, &tip)? {
                                continue;
                            }
                            combined
                        }
                        Merge::Clash(files) => return self.tell_clash(agent, &tip, files),
                    }
                }
            };
            if self.land(agent, &tip, &merged)? == Move::Moved {
                break (merged, tip);
            }
            // Someone landed between our merge and our move, so merge onto their work and land again.
        };
        let landing = Landed {
            agent: agent.clone(),
            onto: tip,
            work,
            landed: landed.clone(),
            by_agent,
            began,
            combined: combined_in,
            _shown: shown,
        };
        match &self.held {
            Some(held) => held
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(landing),
            None => self.tell_landed(landing),
        }
        Ok(Answer::Landed { commit: landed })
    }

    /// Keeps the landing as the fix of each red the agent holds, which only the red's test can say worked, and starts its check.
    fn tell_landed(&self, landing: Landed) {
        let Landed {
            agent,
            onto,
            work,
            landed,
            by_agent,
            began,
            combined,
            _shown,
        } = landing;
        self.parts.board.happened(Event::Landed {
            agent: agent.clone(),
            landed: landed.clone(),
            took: began.elapsed(),
            combined,
        });
        // The fixer lets go of its own reds once its fix is checked.
        if agent.0 != FIXER {
            // The landing stands even when the news desk cannot keep it as a fix.
            let _ = self.parts.news.fix_landed(&agent, &landed);
        }
        self.start_check(agent, onto, work, landed, by_agent);
    }

    /// Hands a landing to the landing check on a thread of its own, so no landing waits for it.
    fn start_check(
        &self,
        agent: AgentName,
        onto: CommitId,
        work: CommitId,
        landed: CommitId,
        by_agent: bool,
    ) {
        // A hand-in that joined another's merge is on the shared branch through that landing, which has its own note.
        if by_agent && onto == landed {
            if agent.0 == FIXER {
                self.set_fixing(Fixing::Idle);
            }
            return;
        }
        let checker = self.parts.checker.clone();
        let reds = LandingReds {
            news: self.parts.news.clone(),
            git: self.parts.git.clone(),
            board: self.parts.board.clone(),
        };
        let flow = self.clone();
        std::thread::spawn(move || {
            // The check part logs its own failures, since the core keeps no log.
            let _ = checker.check(&agent, &onto, &work, &landed, &reds);
            if agent.0 == FIXER {
                flow.fix_was_checked(&landed);
            }
            flow.fix_what_is_left();
        });
    }

    /// The check of the fixer's landing `landed` ended, so each red that is still open though the fixer did not say it left it gets its reason.
    fn fix_was_checked(&self, landed: &CommitId) {
        // Held until the reasons are kept, so whoever claims one of these reds next is given them.
        let mut fixing = self.fixing();
        if let Fixing::Landed(unsure) = &*fixing {
            for kept in self.reds().unwrap_or_default() {
                if !unsure.reds.contains(&kept.number) {
                    continue;
                }
                // The check may have had no result for this test, and only a failure seen on the fix says the fix did not work. The newest landing is asked first, since an old one takes git a walk through its history.
                let seen = |at: &CommitId| self.parts.git.holds(at, landed).unwrap_or(false);
                let failed = kept.red.landings.iter().rev().any(seen).then(|| {
                    let landed = &landed.0;
                    format!("Its fix landed as commit {landed}, and the test still failed.")
                });
                let why: Vec<String> = unsure.cut_short.iter().cloned().chain(failed).collect();
                if !why.is_empty() {
                    self.leave(kept.number, &why.join(" "));
                }
            }
        }
        *fixing = Fixing::Idle;
    }

    /// Keeps why the fixer did not fix red `number` with that red, unless something ended the red meanwhile.
    fn leave(&self, number: u64, why: &str) {
        if let Ok(true) = self
            .parts
            .news
            .leave_red(number, &crate::reason_to_keep(why))
        {
            self.parts.fixer.reason_kept(number);
        }
    }

    fn set_fixing(&self, now: Fixing) {
        *self.fixing() = now;
    }

    fn fixing(&self) -> MutexGuard<'_, Fixing> {
        self.fixing
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Has the fixer take on every open red nobody holds, unless it is at work or its last fix is still being checked, and goes on until a fix lands or it takes nothing more on.
    fn fix_what_is_left(&self) {
        {
            let mut fixing = self.fixing();
            match &mut *fixing {
                Fixing::Idle => *fixing = Fixing::working(),
                Fixing::Working { again, .. } => {
                    *again = true;
                    return;
                }
                Fixing::Landed(_) => return,
            }
        }
        loop {
            // The fixer logs its own failures, since the core keeps no log.
            match self.fix_once() {
                Ok(Some(true)) => return,
                Ok(Some(false)) => continue,
                Ok(None) | Err(_) => {}
            }
            let mut fixing = self.fixing();
            if !matches!(*fixing, Fixing::Working { again: true, .. }) {
                *fixing = Fixing::Idle;
                return;
            }
            *fixing = Fixing::working();
        }
    }

    /// The reds agents have taken over from the fixer in the fix it is on.
    fn taken_over(&self) -> Vec<(u64, AgentName)> {
        match &*self.fixing() {
            Fixing::Working { taken, .. } => taken.clone(),
            Fixing::Idle | Fixing::Landed(_) => vec![],
        }
    }

    /// One fix: claims the reds the fixer takes on, has it fix them, and lands what it made, unless an agent took one of them over. Says whether a fix landed, or `None` when there was nothing to take on.
    fn fix_once(&self) -> Result<Option<bool>, Fault> {
        let fixer = AgentName(FIXER.to_string());
        // What an earlier fix left broken is open to anyone again, the fixer included.
        self.release_reds(&fixer)?;
        let onto = self.parts.git.tip()?;
        let open: Vec<KeptRed> = self
            .reds()?
            .into_iter()
            .filter(|kept| kept.claimed.is_none() && is_open(kept))
            .collect();
        let mut mine = vec![];
        // Only what is taken over from here on is out of this fix.
        if let Fixing::Working { taken, .. } = &mut *self.fixing() {
            taken.clear();
        }
        for number in self.parts.fixer.takes(&open, &onto) {
            let kept = self.claim_red(&fixer, number)?;
            // Somebody else can have claimed it first, and the first claim wins.
            if kept.claimed.as_ref() == Some(&fixer) && kept.fixed.is_none() {
                mine.push(kept);
            }
        }
        if mine.is_empty() {
            return Ok(None);
        }
        let since = Instant::now();
        let fix = self.parts.fixer.fix(&mine, &onto, &|| self.taken_over());
        let unsure: Vec<u64> = mine
            .iter()
            .map(|kept| kept.number)
            .filter(|number| !fix.left.iter().any(|(left, _)| left == number))
            .collect();
        let work = {
            let mut fixing = self.fixing();
            let taken = match &mut *fixing {
                Fixing::Working { taken, .. } => std::mem::take(taken),
                Fixing::Idle | Fixing::Landed(_) => vec![],
            };
            let work = fix.made.filter(|_| taken.is_empty());
            if taken.is_empty() {
                // Kept before any of these reds can be claimed by another, so whoever claims one is given them.
                for (number, why) in &fix.left {
                    self.leave(*number, why);
                }
                if work.is_none() {
                    let why = fix.cut_short.as_deref();
                    let why = why.unwrap_or("It said it fixed this, but saved no commit.");
                    unsure.iter().for_each(|number| self.leave(*number, why));
                }
            } else {
                // It was stopped, and did not give up, so no red gets a reason.
                self.parts.fixer.let_off(&mine, &taken);
            }
            if work.is_some() {
                // Said before it lands, since its check can end before this call does.
                *fixing = Fixing::Landed(Unsure {
                    reds: unsure.clone(),
                    cut_short: fix.cut_short.clone(),
                });
            }
            work
        };
        self.parts.board.happened(Event::Fixing {
            reds: mine.iter().map(|kept| kept.number).collect(),
            made: work.is_some(),
            took: since.elapsed(),
        });
        if let Some(work) = work {
            let Some(why) = not_landed_since(&self.bring_in(&fixer, work)) else {
                return Ok(Some(true));
            };
            let mut fixing = self.fixing();
            let why = fix
                .cut_short
                .unwrap_or_else(|| format!("Its fix did not land: {why}."));
            unsure.iter().for_each(|number| self.leave(*number, &why));
            *fixing = Fixing::working();
        }
        self.release_reds(&fixer)?;
        Ok(Some(false))
    }

    /// Hands back to the landing check every landing whose check never finished, for the server to call once when it starts.
    pub fn check_unfinished(&self) {
        // A fixer the server stopped with is gone, so what it held is open again.
        let held = self.release_reds(&AgentName(FIXER.to_string()));
        let unfinished = self.parts.checker.unfinished();
        if unfinished.is_empty() {
            let flow = self.clone();
            std::thread::spawn(move || flow.fix_what_is_left());
        }
        // The check of the last fix says what is still broken, so no other fix starts before it ends.
        if unfinished.iter().any(|(agent, ..)| agent.0 == FIXER) {
            // What the fixer said of each red went with the server. One that has a reason may be one it left, so the check is asked only about those with none.
            self.set_fixing(Fixing::Landed(Unsure {
                reds: held
                    .iter()
                    .flatten()
                    .filter(|kept| kept.why_left.is_empty())
                    .map(|kept| kept.number)
                    .collect(),
                cut_short: None,
            }));
        }
        for (agent, onto, work, landed) in unfinished {
            self.start_check(agent, onto, work, landed, false);
        }
    }

    /// Moves the shared branch to `merged`, and on success closes the agent's
    /// work and notes the landing on every other open work.
    fn land(&self, agent: &AgentName, tip: &CommitId, merged: &CommitId) -> Result<Move, Fault> {
        let mut open = self.open_work();
        let moved = self.parts.git.move_shared(tip, merged)?;
        if moved == Move::Moved {
            let landing = Landing {
                agent: agent.clone(),
                before: tip.clone(),
                after: merged.clone(),
            };
            self.close(&mut open, agent, Some(&landing))?;
        }
        Ok(moved)
    }

    /// Closes the agent's work once it is on the shared branch, and tells the other open works of a landing only when this call moved the branch.
    fn close(
        &self,
        open: &mut BTreeMap<AgentName, OpenWork>,
        agent: &AgentName,
        landing: Option<&Landing>,
    ) -> Result<(), Fault> {
        open.remove(agent);
        if let Some(landing) = landing {
            for other in open.values_mut() {
                other.landed_since.push(landing.clone());
            }
        }
        self.parts.work.keep(open)
    }

    /// Answers the agent that said it was done with the clash and the agents whose landed work it met.
    /// Those agents are told nothing: their work has landed (ADR-0069).
    fn tell_clash(
        &self,
        agent: &AgentName,
        tip: &CommitId,
        files: Vec<String>,
    ) -> Result<Answer, Fault> {
        let read: Vec<Input> = files
            .iter()
            .map(|path| Input {
                path: path.clone(),
                content: None,
                looked: false,
            })
            .collect();
        let with = self.met(agent, tip, &read)?;
        Ok(Answer::Clash { files, with })
    }

    /// The agents who landed after `agent` started and up to `tip`, the shared
    /// commit its work was merged onto, and changed any of `read` in a way that counts.
    fn met(
        &self,
        agent: &AgentName,
        tip: &CommitId,
        read: &[Input],
    ) -> Result<Vec<AgentName>, Fault> {
        let mut landings = vec![];
        if let Some(open) = self.open_work().get(agent)
            && open.started != *tip
        {
            for landing in &open.landed_since {
                landings.push(landing.clone());
                if landing.after == *tip {
                    break;
                }
            }
        }
        let git = &self.parts.git;
        let mut with: Vec<AgentName> = vec![];
        for landing in landings {
            if with.contains(&landing.agent) {
                continue;
            }
            for input in read {
                let before = git.content(&landing.before, &input.path)?;
                let after = git.content(&landing.after, &input.path)?;
                if counted(before.as_deref(), input.looked)
                    != counted(after.as_deref(), input.looked)
                {
                    with.push(landing.agent.clone());
                    break;
                }
            }
        }
        Ok(with)
    }

    fn open_work(&self) -> MutexGuard<'_, BTreeMap<AgentName, OpenWork>> {
        // A panic while the lock was held leaves the map whole, so keep using it.
        self.open
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Why work did not land, from the answer to it, or `None` when it did.
fn not_landed_since(answer: &Result<Answer, Fault>) -> Option<String> {
    match answer {
        Ok(Answer::Clash { files, .. }) => Some(format!("it clashes in {}", files.join(", "))),
        Err(fault) => Some(fault.0.clone()),
        Ok(_) => None,
    }
}

fn refused_without_work() -> Answer {
    Answer::Refused("there is no open work to hand in; start work first".to_string())
}

/// The reds as the check of a landing reaches them.
struct LandingReds {
    news: Arc<dyn NewsDesk>,
    git: Arc<dyn GitWork>,
    board: Arc<dyn Board>,
}

impl LandingReds {
    /// Marks `kept` as fixed by the landing `fix`, and says so on the board.
    fn fixed(&self, kept: &KeptRed, fix: &CommitId) -> Result<(), Fault> {
        self.news.fix_red(kept.number, fix)?;
        self.board.happened(Event::Fixed {
            number: kept.number,
            check: kept.red.check.clone(),
        });
        Ok(())
    }
}

impl Reds for LandingReds {
    fn kept(&self) -> Result<Vec<KeptRed>, Fault> {
        self.news.reds()
    }

    fn report(&self, red: Red) -> Result<KeptRed, Fault> {
        let on = red.landings.last().cloned();
        let mut kept = keep_red(&*self.news, &*self.board, red)?;
        if let (Some(fix), Some(on)) = (&kept.fix_landed, on)
            && self.git.holds(&on, fix)?
        {
            self.news.let_go(kept.number, fix)?;
            kept.claimed = None;
            kept.fix_landed = None;
        }
        Ok(kept)
    }

    fn passed(&self, number: u64, landed: &CommitId) -> Result<bool, Fault> {
        let kept = self.kept()?;
        let Some(kept) = kept
            .iter()
            .find(|kept| kept.number == number && is_open(kept))
        else {
            return Ok(false);
        };
        for seen in &kept.red.landings {
            // A pass on an older landing says nothing of a failure that came after it, and a landing cannot mend what fails on it.
            if seen == landed || !self.git.holds(landed, seen)? {
                return Ok(false);
            }
        }
        // The holder's own landing is what fixed it, when that is in the landing the test passed on.
        let fix = match &kept.fix_landed {
            Some(fix) if self.git.holds(landed, fix)? => fix,
            _ => landed,
        };
        self.fixed(kept, fix)?;
        Ok(true)
    }

    fn fixed_untested(&self, landed: &CommitId, never: &dyn Fn(&CheckName) -> bool) {
        for kept in self.kept().unwrap_or_default() {
            if let Some(fix) = &kept.fix_landed
                && is_open(&kept)
                && never(&kept.red.check)
                && self.git.holds(landed, fix).unwrap_or(false)
            {
                // Somebody can have seen it still fail with the fix in, and reported that.
                let seen = |at: &CommitId| self.git.holds(at, fix).unwrap_or(false);
                // One that cannot be changed now stays with its holder, and the next run asks again.
                let _ = if kept.red.landings.iter().any(seen) {
                    self.news.let_go(kept.number, fix)
                } else {
                    self.fixed(&kept, fix)
                };
            }
        }
    }

    fn broke_before(&self, check: &CheckName) -> Vec<AgentName> {
        let reds = self.news.reds().unwrap_or_default();
        let last = reds.into_iter().rfind(|kept| kept.red.check == *check);
        last.map(|kept| kept.red.broke).unwrap_or_default()
    }
}

/// This is the one way a red is kept, whether it came through the remote or from the check agent.
fn keep_red(news: &dyn NewsDesk, board: &dyn Board, red: Red) -> Result<KeptRed, Fault> {
    // A clock set before 1970 counts as 0, so the red is still kept.
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    // A red already open for the same check takes this one in, so nothing new broke.
    let known = news
        .reds()
        .unwrap_or_default()
        .iter()
        .any(|kept| kept.red.check == red.check && is_open(kept));
    let on = red.landings.last().cloned();
    let kept = news.keep_red(red, since)?;
    if !known {
        board.happened(Event::Broke {
            number: kept.number,
            check: kept.red.check.clone(),
            on,
        });
    }
    Ok(kept)
}

/// Whether nothing has ended this red yet.
fn is_open(kept: &KeptRed) -> bool {
    kept.fixed.is_none() && kept.closed.is_none()
}
