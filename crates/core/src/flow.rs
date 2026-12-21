//! The flow: take work in, merge it, land it or tell the agent. No check is
//! looked up or run to land work; checks belong to the agent's own folder.
//! It knows each part only by the point it fills.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::points::{
    AgentName, CommitId, Fault, Folder, GitWork, Input, KeptRed, Landing, Merge, Move, News,
    NewsDesk, OpenWork, Parts, Red, Reds, counted,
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

/// The answer to one request, and the news kept for the agent until then, so
/// news reaches an agent with whatever it asks next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub answer: Answer,
    pub news: Vec<News>,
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
}

/// The core. It holds the parts and which agents have work open.
pub struct Flow {
    parts: Parts,
    open: Mutex<BTreeMap<AgentName, OpenWork>>,
    /// The landings not yet told of, kept until the front door says where they are published, or `None` when each is told of as it lands.
    held: Option<Mutex<Vec<Landed>>>,
}

impl Flow {
    /// A flow over `parts`, with every agent's open work as it was last kept.
    pub fn new(parts: Parts) -> Result<Self, Fault> {
        let open = parts.work.open_work()?;
        Ok(Flow {
            parts,
            open: Mutex::new(open),
            held: None,
        })
    }

    /// The same flow, which marks no red fixed, starts no check and tells no
    /// one of a landing until `published` says the published shared branch holds it.
    pub fn held_until_published(self) -> Self {
        Flow {
            held: Some(Mutex::default()),
            ..self
        }
    }

    /// Says the published shared branch is at `published`. Each held landing it
    /// holds is told of now, in the order they landed; each the shared branch no
    /// longer holds was taken back, so it is told of never and other open works
    /// stop counting it; the rest wait for a later call.
    pub fn published(&self, published: &CommitId) -> Result<(), Fault> {
        let Some(held) = &self.held else {
            return Ok(());
        };
        let mut taken_back = vec![];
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
                    (Ok(false), Ok(false)) => taken_back.push(landing.landed),
                    // A landing whose place cannot be read now is kept, so it is not lost.
                    _ => held.push(landing),
                }
            }
            // The published landings are told of under the lock, before a release can look again, and before the work book, so a write that fails loses none of them.
            for landing in ready {
                self.tell_landed(landing);
            }
        }
        if !taken_back.is_empty() {
            let mut open = self.open_work();
            for work in open.values_mut() {
                work.landed_since
                    .retain(|landing| !taken_back.contains(&landing.after));
            }
            self.parts.work.keep(&open)?;
        }
        Ok(())
    }

    /// Answers one request from `agent`, with every piece of news kept for it.
    pub fn handle(&self, agent: &AgentName, request: Request) -> Result<Reply, Fault> {
        let answer = match request {
            Request::StartWork => self.start_work(agent)?,
            Request::Done(pack) => self.done(agent, &pack)?,
        };
        // The news is taken after the answer is made, so news this request made comes with it.
        let news = self.parts.news.take(agent)?;
        Ok(Reply { answer, news })
    }

    /// Keeps a red reported on the shared branch, by Landfall's own check agent
    /// inside the server or through the remote, and hands it back with its number.
    pub fn report_red(&self, red: Red) -> Result<KeptRed, Fault> {
        keep_red(&*self.parts.news, red)
    }

    /// Closes red `number` as false for `by`, with the reason `why`, and hands the red back as it is after, so the asker sees whether it was open.
    pub fn close_red(&self, by: &AgentName, number: u64, why: &str) -> Result<KeptRed, Fault> {
        self.parts
            .news
            .close_red(number, by, why)?
            .ok_or_else(|| Fault(format!("there is no red {number}")))
    }

    /// Gives red `number` to `agent` when nobody holds it and it is not fixed, and hands the red back as it is after, so the asker sees whether it won.
    pub fn claim_red(&self, agent: &AgentName, number: u64) -> Result<KeptRed, Fault> {
        self.parts
            .news
            .claim_red(number, agent)?
            .ok_or_else(|| Fault(format!("there is no red {number}")))
    }

    /// Lets go of every red `holder` holds that is not fixed, for whatever started that worker once it ends, so the next claim wins; no timer does this.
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
        let mut work = self.parts.files.handed_in(agent)?;
        let mut by_agent = false;
        let (landed, tip) = loop {
            let tip = self.parts.git.tip()?;
            // Another thread already landed this combined work, so this agent's open work only closes.
            if by_agent && self.parts.git.holds(&tip, &work)? {
                let mut open = self.open_work();
                self.close(&mut open, agent, None)?;
                break (tip.clone(), tip);
            }
            let merged = match self.parts.git.merge(&tip, &work)? {
                Merge::Merged(merged) => merged,
                // Only work git cannot merge as text goes to the merge step, so clean work never waits on it.
                Merge::Clash(files) => {
                    match self.parts.merger.combine(agent, &tip, &work, &files)? {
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

    /// Marks the agent's claimed reds fixed by the landing, and starts its check.
    fn tell_landed(&self, landing: Landed) {
        let Landed {
            agent,
            onto,
            work,
            landed,
            by_agent,
        } = landing;
        // The landing stands even when the news desk cannot mark the red it fixed.
        let _ = self.parts.news.fix_reds(&agent, &landed);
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
            return;
        }
        let checker = self.parts.checker.clone();
        let reds = LandingReds {
            news: self.parts.news.clone(),
            git: self.parts.git.clone(),
            landed: landed.clone(),
        };
        std::thread::spawn(move || {
            if by_agent {
                // A combined landing is not checked again, and its note says so.
                checker.combined(&agent, &onto, &work, &landed, &reds);
            } else {
                // The check part logs its own failures, since the core keeps no log.
                let _ = checker.check(&agent, &onto, &work, &landed, &reds);
            }
        });
    }

    /// Hands back to the landing check every landing whose check never finished, for the server to call once when it starts.
    pub fn check_unfinished(&self) {
        for (agent, onto, work, landed) in self.parts.checker.unfinished() {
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

    /// Answers the agent that said it was done with the clash, and keeps the
    /// same news, with that agent's name, for every agent whose landed work it met.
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
        for other in &with {
            let news = News::Clash {
                files: files.clone(),
                with: vec![agent.clone()],
            };
            self.parts.news.keep(other, news)?;
        }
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

fn refused_without_work() -> Answer {
    Answer::Refused("there is no open work to hand in; start work first".to_string())
}

/// The reds as the check of the landing `landed` reaches them.
struct LandingReds {
    news: Arc<dyn NewsDesk>,
    git: Arc<dyn GitWork>,
    landed: CommitId,
}

impl Reds for LandingReds {
    fn open(&self) -> Result<Vec<KeptRed>, Fault> {
        let mut reds = self.news.reds()?;
        // A red its holder's landing just marked fixed counts as open to that landing's check, which is what sees whether the fix works.
        reds.retain(|kept| {
            kept.closed.is_none()
                && kept
                    .fixed
                    .as_ref()
                    .is_none_or(|fixed| *fixed == self.landed)
        });
        Ok(reds)
    }

    fn report(&self, red: Red) -> Result<KeptRed, Fault> {
        keep_red(&*self.news, red)
    }

    fn passed(&self, number: u64, landed: &CommitId) -> Result<bool, Fault> {
        let open = self.open()?;
        let Some(kept) = open
            .iter()
            .find(|kept| kept.number == number && kept.fixed.is_none())
        else {
            return Ok(false);
        };
        for seen in &kept.red.landings {
            // A pass on an older landing says nothing of a failure that came after it, and a landing cannot mend what fails on it.
            if seen == landed || !self.git.holds(landed, seen)? {
                return Ok(false);
            }
        }
        self.news.fix_red(number, landed)?;
        Ok(true)
    }
}

/// This is the one way a red is kept, whether it came through the remote or from the check agent.
fn keep_red(news: &dyn NewsDesk, red: Red) -> Result<KeptRed, Fault> {
    // A clock set before 1970 counts as 0, so the red is still kept.
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    news.keep_red(red, since)
}
