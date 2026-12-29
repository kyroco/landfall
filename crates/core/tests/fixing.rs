// What a landing broke and nobody took on is handed to the fixer, one fix at a
// time, and only a passing check says it is fixed (LAND-100, ADR-0056), on the
// stand-in parts.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use landfall_core::stand_in::{StandInGit, StandIns};
use landfall_core::{
    AgentName, Answer, CheckName, CommitId, FIXER, Fault, Fixer, Flow, GitWork, KeptRed,
    LandingCheck, Move, Parts, Red, Reds, Request,
};
use pluck_rust::{checks, unlabeled};

/// A check that fails while `a.txt` says bad and passes once it does not, as the runners do with a test.
struct LooksAtA {
    git: Arc<StandInGit>,
    /// The landings whose check a stopped server left unfinished.
    unfinished: Mutex<Vec<(AgentName, CommitId, CommitId, CommitId)>>,
    /// While true, the check of the fixer's own landing waits.
    hold_fixer: AtomicBool,
    ended: Mutex<Vec<AgentName>>,
}

impl LandingCheck for LooksAtA {
    fn check(
        &self,
        agent: &AgentName,
        onto: &CommitId,
        _work: &CommitId,
        landed: &CommitId,
        reds: &dyn Reds,
    ) -> Result<(), Fault> {
        while agent.0 == FIXER && self.hold_fixer.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        if self.git.files(landed)?["a.txt"].contains("bad") {
            reds.report(Red {
                check: CheckName("a".to_string()),
                printed: "a is bad".to_string(),
                landings: vec![onto.clone(), landed.clone()],
            })?;
        } else {
            for kept in reds.kept()? {
                reds.passed(kept.number, landed)?;
            }
        }
        self.ended.lock().unwrap().push(agent.clone());
        Ok(())
    }

    fn unfinished(&self) -> Vec<(AgentName, CommitId, CommitId, CommitId)> {
        std::mem::take(&mut *self.unfinished.lock().unwrap())
    }
}

/// A fixer that takes on every red it is offered while it has something left to write in `a.txt`; with `None` it fails.
struct Writes {
    git: Arc<StandInGit>,
    next: Mutex<VecDeque<Option<&'static str>>>,
    /// How many open, unclaimed reds each look offered.
    offered: Mutex<Vec<usize>>,
    /// The numbers of the reds of each fix.
    fixes: Mutex<Vec<Vec<u64>>>,
}

impl Fixer for Writes {
    fn takes(&self, open: &[KeptRed], _onto: &CommitId) -> Vec<u64> {
        self.offered.lock().unwrap().push(open.len());
        if self.next.lock().unwrap().is_empty() {
            return vec![];
        }
        open.iter().map(|kept| kept.number).collect()
    }

    fn fix(&self, reds: &[KeptRed], onto: &CommitId) -> Result<Option<CommitId>, Fault> {
        let numbers = reds.iter().map(|kept| kept.number).collect();
        self.fixes.lock().unwrap().push(numbers);
        match self.next.lock().unwrap().pop_front().flatten() {
            Some(text) => self.git.commit(onto, "a.txt", text).map(Some),
            None => Err(Fault("the agent failed".to_string())),
        }
    }
}

struct Setup {
    stand_ins: StandIns,
    check: Arc<LooksAtA>,
    fixer: Arc<Writes>,
    flow: Flow,
}

/// `a.txt` says good, and the fixer writes each of `next` in turn.
fn setup(next: &[Option<&'static str>]) -> Setup {
    let stand_ins = StandIns::new(&[("a.txt", "good"), ("b.txt", "b")]);
    let check = Arc::new(LooksAtA {
        git: stand_ins.git.clone(),
        unfinished: Mutex::default(),
        hold_fixer: AtomicBool::new(false),
        ended: Mutex::default(),
    });
    let fixer = Arc::new(Writes {
        git: stand_ins.git.clone(),
        next: Mutex::new(next.iter().copied().collect()),
        offered: Mutex::default(),
        fixes: Mutex::default(),
    });
    let flow = Flow::new(Parts {
        checker: check.clone(),
        fixer: fixer.clone(),
        ..stand_ins.parts.clone()
    })
    .unwrap();
    Setup {
        stand_ins,
        check,
        fixer,
        flow,
    }
}

impl Setup {
    fn land(&self, name: &str, path: &str, content: &str) -> CommitId {
        let agent = AgentName(name.to_string());
        self.flow.handle(&agent, Request::StartWork).unwrap();
        self.stand_ins
            .files
            .edit_and_commit(&agent, path, content)
            .unwrap();
        match self
            .flow
            .handle(&agent, Request::Done(vec![]))
            .unwrap()
            .answer
        {
            Answer::Landed { commit } => commit,
            other => panic!("the work of {name} did not land: {other:?}"),
        }
    }

    fn reds(&self) -> Vec<KeptRed> {
        self.flow.reds().unwrap()
    }

    fn fixes(&self) -> Vec<Vec<u64>> {
        self.fixer.fixes.lock().unwrap().clone()
    }

    fn looks(&self) -> usize {
        self.fixer.offered.lock().unwrap().len()
    }

    /// Waits until the only red there ever was is open, nobody holds it, and the fixer looked and took nothing more on.
    fn let_go_after(&self, fixes: usize) {
        soon("the red was let go", || {
            let reds = self.reds();
            self.fixes().len() == fixes
                && self.looks() > fixes
                && reds.len() == 1
                && reds[0].claimed.is_none()
                && reds[0].fixed.is_none()
        });
    }
}

fn soon(what: &str, mut look: impl FnMut() -> bool) {
    let started = Instant::now();
    while !look() {
        assert!(started.elapsed().as_secs() < 10, "never seen: {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[unlabeled(
    "Flow::tell_landed decides this, with Flow::fix_once, and is private, so a test in tests/ cannot name it"
)]
#[test]
fn a_fix_that_does_not_work_never_marks_the_red_fixed() {
    let setup = setup(&[Some("still bad"), Some("bad too"), Some("good")]);
    setup.land("bob", "a.txt", "bad");
    // The same red is given each time: one marked fixed by a landing alone would come back under a new number.
    soon("the red was fixed", || {
        setup.reds().first().is_some_and(|red| red.fixed.is_some())
    });
    assert_eq!(setup.fixes(), vec![vec![1], vec![1], vec![1]]);
    assert_eq!(setup.reds().len(), 1);
    assert_eq!(
        setup.reds()[0].fixed,
        Some(setup.stand_ins.git.tip().unwrap())
    );
}

#[unlabeled("Flow::fix_once decides this, and is private, so a test in tests/ cannot name it")]
#[test]
fn a_red_a_worker_holds_is_left_to_the_worker() {
    let setup = setup(&[None]);
    setup.land("bob", "a.txt", "bad");
    setup.let_go_after(1);
    let ada = AgentName("ada".to_string());
    assert_eq!(
        setup.flow.claim_red(&ada, 1).unwrap().claimed,
        Some(ada.clone())
    );
    // The fixer could go on now, and is offered nothing.
    setup.fixer.next.lock().unwrap().push_back(Some("good"));
    let looks = setup.looks();
    setup.land("eve", "b.txt", "eve");
    soon("the fixer looked again", || setup.looks() > looks);
    assert_eq!(setup.fixer.offered.lock().unwrap().last(), Some(&0));
    assert_eq!(setup.fixes().len(), 1);
    assert_eq!(setup.reds()[0].claimed, Some(ada));
}

#[checks(landfall_core::Flow::published)]
#[test]
fn a_fix_the_shared_branch_lost_is_made_again() {
    let Setup {
        stand_ins,
        check,
        fixer,
        flow,
    } = setup(&[Some("good"), Some("good")]);
    let setup = Setup {
        stand_ins,
        check,
        fixer,
        flow: flow.held_until_published(),
    };
    let git = &setup.stand_ins.git;
    let broke = setup.land("bob", "a.txt", "bad");
    setup.flow.published(&broke).unwrap();
    soon("the first fix landed", || git.tip().unwrap() != broke);
    // Someone else's push reached the remote first, so the landing of the fix is taken off the shared branch.
    let lost = git.tip().unwrap();
    let theirs = git.commit(&broke, "b.txt", "theirs").unwrap();
    assert_eq!(git.move_shared(&lost, &theirs).unwrap(), Move::Moved);
    // The server says where the published branch is every round, so a landing not yet noted is seen on the next.
    let mut taken_back = vec![];
    soon("the second fix landed", || {
        taken_back.extend(setup.flow.published(&theirs).unwrap());
        git.tip().unwrap() != theirs
    });
    // LAND-65: the front door hears whose landing was lost, so it can show the owner one that the remote refused.
    assert_eq!(taken_back, [(AgentName(FIXER.to_string()), lost)]);
    let landed = git.tip().unwrap();
    soon("the red was fixed", || {
        setup.flow.published(&landed).unwrap();
        setup.reds()[0].fixed.as_ref() == Some(&landed)
    });
    assert_eq!(setup.fixes(), vec![vec![1], vec![1]]);
}

#[checks(landfall_core::Flow::check_unfinished)]
#[test]
fn a_server_that_starts_waits_for_the_check_of_the_last_fix() {
    let setup = setup(&[Some("good")]);
    let git = &setup.stand_ins.git;
    let first = git.tip().unwrap();
    let broke = git.commit(&first, "a.txt", "bad").unwrap();
    let fix = git.commit(&broke, "a.txt", "bad still").unwrap();
    let other = git.commit(&fix, "b.txt", "other").unwrap();
    git.move_shared(&first, &other).unwrap();
    let fixer = AgentName(FIXER.to_string());
    let bob = AgentName("bob".to_string());
    *setup.check.unfinished.lock().unwrap() = vec![
        (fixer.clone(), broke.clone(), fix.clone(), fix.clone()),
        (bob.clone(), fix.clone(), other.clone(), other.clone()),
    ];
    setup.check.hold_fixer.store(true, Ordering::SeqCst);
    setup.flow.check_unfinished();
    soon("the other check ended", || {
        setup.check.ended.lock().unwrap().contains(&bob)
    });
    // Long enough for a fix that did not wait to be seen.
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(setup.looks(), 0);
    setup.check.hold_fixer.store(false, Ordering::SeqCst);
    soon("the red was fixed", || {
        setup.reds().first().is_some_and(|red| red.fixed.is_some())
    });
    assert_eq!(setup.fixes(), vec![vec![1]]);
}
