// What a landing broke and nobody took on is handed to the fixer, one fix at a
// time, and only a passing check says it is fixed (LAND-100, ADR-0056), on the
// stand-in parts. An agent whose landing broke a red takes it over from the fixer (LAND-161, ADR-0076).
// Whoever lands a fix, only its test ends the red (LAND-164, ADR-0033).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use landfall_core::stand_in::{StandInGit, StandIns};
use landfall_core::{
    AgentName, Answer, CheckName, CommitId, FIXER, Fault, Fix, Fixer, Flow, GitWork, KeptRed,
    LandingCheck, Move, Parts, Red, Reds, Request,
};
use pluck_rust::{checks, unlabeled};

/// A check for each file, such as `a` for `a.txt`, that fails while the file says bad and passes once it does not, as the runners do with a test.
struct LooksForBad {
    git: Arc<StandInGit>,
    /// The landings whose check a stopped server left unfinished.
    unfinished: Mutex<Vec<(AgentName, CommitId, CommitId, CommitId)>>,
    /// More agents whose work each landing is taken to hold, beside the one that handed it in.
    also: Mutex<Vec<AgentName>>,
    /// The agents whose landings' checks wait.
    hold: Mutex<Vec<AgentName>>,
    ended: Mutex<Vec<AgentName>>,
}

impl LandingCheck for LooksForBad {
    fn check(
        &self,
        agent: &AgentName,
        onto: &CommitId,
        _work: &CommitId,
        landed: &CommitId,
        reds: &dyn Reds,
    ) -> Result<(), Fault> {
        while self.hold.lock().unwrap().contains(agent) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let before = self.git.files(onto)?;
        for (path, content) in self.git.files(landed)? {
            let check = CheckName(path.trim_end_matches(".txt").to_string());
            if content.contains("bad") {
                let mut broke = vec![];
                if !before[&path].contains("bad") {
                    broke.push(agent.clone());
                    broke.extend(self.also.lock().unwrap().clone());
                }
                reds.report(Red {
                    printed: format!("{} is bad", check.0),
                    check,
                    landings: vec![onto.clone(), landed.clone()],
                    broke,
                })?;
            } else {
                for kept in reds.kept()? {
                    if kept.red.check == check {
                        reds.passed(kept.number, landed)?;
                    }
                }
            }
        }
        self.ended.lock().unwrap().push(agent.clone());
        Ok(())
    }

    fn unfinished(&self) -> Vec<(AgentName, CommitId, CommitId, CommitId)> {
        std::mem::take(&mut *self.unfinished.lock().unwrap())
    }
}

/// The reds of a fix that counts as no try, and who took which over.
type LetOff = (Vec<u64>, Vec<(u64, AgentName)>);

/// A fixer that takes on every red it is offered while it has something left to write in their files; with `None` it is cut short, and with nothing to write it says it fixed them and saves no commit. It hands its fix back even once a red was taken over, as one that ended in the same moment does.
struct Writes {
    git: Arc<StandInGit>,
    next: Mutex<VecDeque<Option<&'static str>>>,
    /// How many open, unclaimed reds each look offered.
    offered: Mutex<Vec<usize>>,
    /// The numbers of the reds of each fix.
    fixes: Mutex<Vec<Vec<u64>>>,
    /// While true, a fix goes on until one of its reds is taken over.
    hold: AtomicBool,
    /// While true, what it hands back was cut short.
    late: AtomicBool,
    /// The check whose red it leaves, and why.
    leaves: Mutex<Option<(&'static str, &'static str)>>,
    let_off: Mutex<Vec<LetOff>>,
    /// The number of each red it was told a reason was kept for.
    reasons: Mutex<Vec<u64>>,
}

/// Why a try of `Writes` was cut short.
const CUT_SHORT: &str = "It ran out of time after 10 minutes.";

impl Fixer for Writes {
    fn takes(&self, open: &[KeptRed], _onto: &CommitId) -> Vec<u64> {
        self.offered.lock().unwrap().push(open.len());
        if self.next.lock().unwrap().is_empty() {
            return vec![];
        }
        open.iter().map(|kept| kept.number).collect()
    }

    fn fix(
        &self,
        reds: &[KeptRed],
        onto: &CommitId,
        taken: &dyn Fn() -> Vec<(u64, AgentName)>,
    ) -> Fix {
        self.fixes.lock().unwrap().push(numbers(reds));
        while self.hold.load(Ordering::SeqCst) && taken().is_empty() {
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut fix = Fix::default();
        let next = self.next.lock().unwrap().pop_front().flatten();
        if next.is_none() || self.late.load(Ordering::SeqCst) {
            fix.cut_short = Some(CUT_SHORT.to_string());
        }
        for kept in reds {
            let check = &kept.red.check.0;
            match (*self.leaves.lock().unwrap(), next) {
                (Some((left, why)), _) if left == check => {
                    fix.left.push((kept.number, why.to_string()));
                }
                (_, Some(text)) if !text.is_empty() => {
                    let onto = fix.made.as_ref().unwrap_or(onto);
                    let made = self.git.commit(onto, &format!("{check}.txt"), text);
                    fix.made = Some(made.unwrap());
                }
                _ => {}
            }
        }
        fix
    }

    fn reason_kept(&self, number: u64) {
        self.reasons.lock().unwrap().push(number);
    }

    fn let_off(&self, reds: &[KeptRed], taken: &[(u64, AgentName)]) {
        self.let_off
            .lock()
            .unwrap()
            .push((numbers(reds), taken.to_vec()));
    }
}

fn numbers(reds: &[KeptRed]) -> Vec<u64> {
    reds.iter().map(|kept| kept.number).collect()
}

fn agent(name: &str) -> AgentName {
    AgentName(name.to_string())
}

struct Setup {
    stand_ins: StandIns,
    check: Arc<LooksForBad>,
    fixer: Arc<Writes>,
    flow: Flow,
}

/// Every file says good, and the fixer writes each of `next` in turn.
fn setup(next: &[Option<&'static str>]) -> Setup {
    let stand_ins = StandIns::new(&[
        ("a.txt", "good"),
        ("b.txt", "b"),
        ("c.txt", "c"),
        ("odd\u{1b}\n.txt", "good"),
    ]);
    let check = Arc::new(LooksForBad {
        git: stand_ins.git.clone(),
        unfinished: Mutex::default(),
        also: Mutex::default(),
        hold: Mutex::default(),
        ended: Mutex::default(),
    });
    let fixer = Arc::new(Writes {
        git: stand_ins.git.clone(),
        next: Mutex::new(next.iter().copied().collect()),
        offered: Mutex::default(),
        fixes: Mutex::default(),
        hold: AtomicBool::new(false),
        late: AtomicBool::new(false),
        leaves: Mutex::default(),
        let_off: Mutex::default(),
        reasons: Mutex::default(),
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

    /// Makes the checks of the landings of `name` wait, or lets them go on.
    fn hold_check(&self, name: &str, wait: bool) {
        let mut hold = self.check.hold.lock().unwrap();
        hold.retain(|held| held.0 != name);
        if wait {
            hold.push(agent(name));
        }
    }

    fn reds(&self) -> Vec<KeptRed> {
        self.flow.reds().unwrap()
    }

    fn fixes(&self) -> Vec<Vec<u64>> {
        self.fixer.fixes.lock().unwrap().clone()
    }

    /// Lands ada's break of `a.txt`, which is red 1, and waits until the fixer is at work on it, where it stays.
    fn at_work_on_adas_break(&self) -> CommitId {
        self.fixer.hold.store(true, Ordering::SeqCst);
        let broke = self.land("ada", "a.txt", "bad");
        soon("the fixer started", || self.fixes().len() == 1);
        broke
    }

    /// Who holds red `number` after `name` claims it.
    fn claim(&self, name: &str, number: u64) -> Option<AgentName> {
        let kept = self.flow.claim_red(&agent(name), number).unwrap();
        assert_eq!(kept.fixed, None);
        kept.claimed
    }

    fn let_off(&self) -> Vec<LetOff> {
        self.fixer.let_off.lock().unwrap().clone()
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
    setup.hold_check(FIXER, true);
    setup.flow.check_unfinished();
    soon("the other check ended", || {
        setup.check.ended.lock().unwrap().contains(&bob)
    });
    // Long enough for a fix that did not wait to be seen.
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(setup.looks(), 0);
    setup.hold_check(FIXER, false);
    soon("the red was fixed", || {
        setup.reds().first().is_some_and(|red| red.fixed.is_some())
    });
    assert_eq!(setup.fixes(), vec![vec![1]]);
}

#[checks(landfall_core::Flow::claim_red)]
#[test]
fn land_161_s1_the_agent_whose_landing_broke_it_takes_it_from_the_fixer() {
    let setup = setup(&[Some("good")]);
    let broke = setup.at_work_on_adas_break();
    assert_eq!(setup.claim("ada", 1), Some(agent("ada")));
    // The fixer had a fix in the same moment, and it is dropped (scenario 7).
    soon("the fixer stopped and looked again", || setup.looks() == 2);
    assert_eq!(setup.let_off(), [(vec![1], vec![(1, agent("ada"))])]);
    assert_eq!(setup.stand_ins.git.tip().unwrap(), broke);
    assert_eq!(setup.reds()[0].claimed, Some(agent("ada")));
    assert_eq!(setup.reds()[0].fixed, None);
    // LAND-162 S9: it was stopped, and did not give up.
    assert!(setup.reds()[0].why_left.is_empty());
}

#[checks(landfall_core::Flow::claim_red)]
#[test]
fn land_161_s2_an_agent_whose_landing_did_not_break_it_is_refused() {
    let setup = setup(&[Some("good")]);
    setup.at_work_on_adas_break();
    assert_eq!(setup.claim("bob", 1), Some(agent(FIXER)));
    setup.fixer.hold.store(false, Ordering::SeqCst);
    soon("the fixer went on and fixed it", || {
        setup.reds()[0].fixed.is_some()
    });
    assert!(setup.let_off().is_empty());
}

#[checks(landfall_core::Flow::claim_red)]
#[test]
fn land_161_s4_a_worker_that_claimed_first_keeps_it() {
    let setup = setup(&[]);
    setup.land("ada", "a.txt", "bad");
    soon("the fixer left it", || setup.looks() == 1);
    assert_eq!(setup.claim("bo", 1), Some(agent("bo")));
    assert_eq!(setup.claim("ada", 1), Some(agent("bo")));
}

#[unlabeled("Flow::fix_once decides this, and is private, so a test in tests/ cannot name it")]
#[test]
fn land_161_s5_the_fixer_starts_again_on_what_was_not_taken_over() {
    let setup = setup(&[]);
    setup.land("ada", "a.txt", "bad");
    setup.land("bob", "b.txt", "bad");
    soon("both reds were left", || {
        setup.reds().len() == 2 && setup.looks() == 2
    });
    // The two checks run side by side, so either red can have the lower number.
    let number = |check: &str| {
        let reds = setup.reds();
        let red = reds.iter().find(|kept| kept.red.check.0 == check);
        red.unwrap().number
    };
    let (adas, bobs) = (number("a"), number("b"));
    setup.fixer.hold.store(true, Ordering::SeqCst);
    let fixes = [Some("dropped"), Some("good")];
    setup.fixer.next.lock().unwrap().extend(fixes);
    setup.land("eve", "c.txt", "eve");
    soon("the fixer started", || setup.fixes().len() == 1);
    assert_eq!(setup.claim("ada", adas), Some(agent("ada")));
    soon("the fixer started again", || setup.fixes().len() == 2);
    assert_eq!(setup.fixes(), [vec![1, 2], vec![bobs]]);
    assert_eq!(setup.let_off(), [(vec![1, 2], vec![(adas, agent("ada"))])]);
    setup.fixer.hold.store(false, Ordering::SeqCst);
    soon("the other red was fixed", || {
        setup.reds()[bobs as usize - 1].fixed.is_some()
    });
    let files = setup
        .stand_ins
        .git
        .files(&setup.stand_ins.git.tip().unwrap());
    let files = files.unwrap();
    assert_eq!((&files["a.txt"][..], &files["b.txt"][..]), ("bad", "good"));
    assert_eq!(setup.let_off().len(), 1);
    // LAND-162 S9: the run that was stopped did not give up, so neither red has a reason.
    assert!(setup.reds().iter().all(|kept| kept.why_left.is_empty()));
}

#[checks(landfall_core::Flow::claim_red, landfall_core::Flow::fixer_at_work)]
#[test]
fn land_161_s6_a_claim_stays_with_the_fixers_fix_until_its_check_ends() {
    let setup = setup(&[Some("still bad")]);
    setup.hold_check(FIXER, true);
    let broke = setup.at_work_on_adas_break();
    assert!(setup.flow.fixer_at_work());
    setup.fixer.hold.store(false, Ordering::SeqCst);
    soon("the fix landed", || {
        setup.stand_ins.git.tip().unwrap() != broke
    });
    assert!(!setup.flow.fixer_at_work());
    assert_eq!(setup.claim("ada", 1), Some(agent(FIXER)));
    // The fix does not work, so the red is open again.
    setup.hold_check(FIXER, false);
    setup.let_go_after(1);
    assert_eq!(setup.claim("ada", 1), Some(agent("ada")));
}

#[checks(landfall_core::Flow::claim_red)]
#[test]
fn land_161_s7_a_claim_and_a_fix_in_one_moment_never_both_win() {
    for _ in 0..200 {
        let setup = setup(&[Some("good")]);
        let broke = setup.at_work_on_adas_break();
        let won = std::thread::scope(|threads| {
            let claim = threads.spawn(|| setup.flow.claim_red(&agent("ada"), 1).unwrap().claimed);
            setup.fixer.hold.store(false, Ordering::SeqCst);
            claim.join().unwrap() == Some(agent("ada"))
        });
        if won {
            soon("the fix was dropped", || setup.looks() == 2);
            assert_eq!(setup.stand_ins.git.tip().unwrap(), broke);
            assert_eq!(setup.reds()[0].claimed, Some(agent("ada")));
        } else {
            soon("the fix landed and works", || {
                setup.reds()[0].fixed.is_some()
            });
            assert!(setup.let_off().is_empty());
        }
    }
}

#[checks(landfall_core::Flow::claim_red)]
#[test]
fn land_161_s8_the_first_of_several_whose_landings_broke_it_wins() {
    let setup = setup(&[Some("good")]);
    setup.check.also.lock().unwrap().push(agent("bob"));
    setup.at_work_on_adas_break();
    assert_eq!(setup.claim("bob", 1), Some(agent("bob")));
    assert_eq!(setup.claim("ada", 1), Some(agent("bob")));
}

#[checks(landfall_core::Flow::claim_red)]
#[test]
fn land_161_s10_nobody_takes_over_a_red_nobody_is_known_to_have_broken() {
    let setup = setup(&[Some("good")]);
    setup.fixer.hold.store(true, Ordering::SeqCst);
    let reported = Red {
        check: CheckName("a".to_string()),
        printed: String::new(),
        landings: vec![setup.stand_ins.git.tip().unwrap()],
        broke: vec![],
    };
    setup.flow.report_red(reported).unwrap();
    setup.flow.check_unfinished();
    soon("the fixer started", || setup.fixes().len() == 1);
    assert_eq!(setup.claim("ada", 1), Some(agent(FIXER)));
    // Nothing waits on a thread for this fix to end.
    setup.fixer.hold.store(false, Ordering::SeqCst);
}

#[checks(landfall_core::Flow::release_reds)]
#[test]
fn land_161_s11_the_fixer_takes_on_a_red_released_after_it_was_taken_over() {
    let setup = setup(&[Some("dropped"), Some("good")]);
    setup.at_work_on_adas_break();
    setup.claim("ada", 1);
    soon("the fixer stopped", || setup.looks() == 2);
    setup.fixer.hold.store(false, Ordering::SeqCst);
    let released = setup.flow.release_reds(&agent("ada")).unwrap();
    assert_eq!(released[0].claimed, None);
    setup.land("eve", "b.txt", "eve");
    soon("the red was fixed", || setup.reds()[0].fixed.is_some());
    assert_eq!(setup.fixes(), [vec![1], vec![1]]);
}

// LAND-162: why each try did not fix a red is kept with it, for whoever takes it on next.

#[unlabeled("Flow::fix_once decides this, and is private, so a test in tests/ cannot name it")]
#[test]
fn land_162_s4_s5_s6_each_try_that_failed_leaves_its_reason() {
    let setup = setup(&[Some(""), None, Some("still bad")]);
    setup.land("ada", "a.txt", "bad");
    setup.let_go_after(3);
    let fix = setup.stand_ins.git.tip().unwrap().0;
    let landed = format!("Its fix landed as commit {fix}, and the test still failed.");
    let saved_none = "It said it fixed this, but saved no commit.";
    assert_eq!(setup.reds()[0].why_left, [saved_none, CUT_SHORT, &landed]);
    assert_eq!(*setup.fixer.reasons.lock().unwrap(), [1, 1, 1]);
    // S3: whoever claims it is given them all.
    let claimed = setup.flow.claim_red(&agent("bob"), 1).unwrap();
    assert_eq!(claimed.why_left.len(), 3);
}

#[unlabeled("Flow::fix_once decides this, and is private, so a test in tests/ cannot name it")]
#[test]
fn land_162_s5_what_it_committed_before_it_ran_out_of_time_still_lands() {
    let setup = setup(&[Some("still bad")]);
    setup.fixer.late.store(true, Ordering::SeqCst);
    let broke = setup.land("ada", "a.txt", "bad");
    setup.let_go_after(1);
    let fix = setup.stand_ins.git.tip().unwrap();
    assert_ne!(fix, broke);
    let landed = format!(
        "Its fix landed as commit {}, and the test still failed.",
        fix.0
    );
    assert_eq!(setup.reds()[0].why_left, [format!("{CUT_SHORT} {landed}")]);
}

#[unlabeled("Flow::fix_once decides this, and is private, so a test in tests/ cannot name it")]
#[test]
fn land_162_s7_s10_only_the_red_it_left_keeps_a_reason_and_a_later_break_has_none() {
    let setup = setup(&[]);
    setup.land("ada", "a.txt", "bad");
    setup.land("bob", "b.txt", "bad");
    soon("both reds were left", || {
        setup.reds().len() == 2 && setup.looks() == 2
    });
    let of = |check: &str| {
        let reds = setup.reds();
        let last = reds.into_iter().rfind(|kept| kept.red.check.0 == check);
        last.unwrap()
    };
    let why = "The third caller needs a choice between two designs.";
    *setup.fixer.leaves.lock().unwrap() = Some(("b", why));
    setup.fixer.next.lock().unwrap().push_back(Some("good"));
    setup.land("eve", "c.txt", "eve");
    soon("one was fixed and the other let go", || {
        of("a").fixed.is_some() && of("b").claimed.is_none()
    });
    assert!(of("a").why_left.is_empty());
    assert_eq!(of("b").why_left, [why]);
    // The red is fixed, and the same test breaks again.
    let first = of("b").number;
    assert_eq!(setup.claim("bob", first), Some(agent("bob")));
    setup.land("bob", "b.txt", "good");
    soon("bob's fix passed", || of("b").fixed.is_some());
    setup.land("bob", "b.txt", "bad again");
    soon("the later break got a red", || of("b").number != first);
    assert!(of("b").why_left.is_empty());
}

#[unlabeled("Flow::fix_once decides this, and is private, so a test in tests/ cannot name it")]
#[test]
fn land_162_a_fix_that_cannot_land_leaves_why() {
    let setup = setup(&[Some("good")]);
    setup.fixer.hold.store(true, Ordering::SeqCst);
    // A file can have any name git takes, and the reason is shown in a terminal.
    let odd = "odd\u{1b}\n.txt";
    setup.land("ada", odd, "bad");
    soon("the fixer started", || setup.fixes().len() == 1);
    setup.land("eve", odd, "bad too");
    setup.fixer.hold.store(false, Ordering::SeqCst);
    setup.let_go_after(1);
    let why = "Its fix did not land: it clashes in odd .txt.";
    assert_eq!(setup.reds()[0].why_left, [why]);
}

#[checks(landfall_core::Flow::check_unfinished)]
#[test]
fn land_162_s6_a_server_that_starts_still_says_the_last_fix_did_not_work() {
    let setup = setup(&[]);
    let git = &setup.stand_ins.git;
    let first = git.tip().unwrap();
    let broke = git.commit(&first, "a.txt", "bad").unwrap();
    let broke = git.commit(&broke, "b.txt", "bad").unwrap();
    let fix = git.commit(&broke, "a.txt", "bad still").unwrap();
    git.move_shared(&first, &fix).unwrap();
    // The fixer had left the second red with a reason, and the check of the fix has no result for the third test.
    let why = "It needs a choice.";
    for check in ["a", "b", "gone"] {
        let red = Red {
            check: CheckName(check.to_string()),
            printed: String::new(),
            landings: vec![broke.clone()],
            broke: vec![],
        };
        let kept = setup.flow.report_red(red).unwrap();
        setup.claim(FIXER, kept.number);
    }
    setup.stand_ins.parts.news.leave_red(2, why).unwrap();
    *setup.check.unfinished.lock().unwrap() = vec![(agent(FIXER), broke, fix.clone(), fix.clone())];
    setup.flow.check_unfinished();
    soon("the check ended", || setup.looks() == 1);
    let landed = format!(
        "Its fix landed as commit {}, and the test still failed.",
        fix.0
    );
    let reds = setup.reds();
    assert_eq!(reds[0].why_left, [landed]);
    assert_eq!(reds[1].why_left, [why]);
    assert!(reds[2].why_left.is_empty());
}

// LAND-164: a landing by the agent that holds a red ends nothing until the red's test has run on it.

#[checks(landfall_core::Flow::claim_red, landfall_core::Flow::release_reds)]
#[test]
fn land_164_s1_s2_s4_s5_a_red_stays_with_its_landed_fix_until_the_test_passes() {
    let setup = setup(&[]);
    setup.land("bob", "a.txt", "bad");
    soon("the fixer left it", || setup.looks() == 1);
    assert_eq!(setup.claim("ada", 1), Some(agent("ada")));
    setup.hold_check("ada", true);
    let fix = setup.land("ada", "a.txt", "good");
    // S1 and S4: it is open and hers, whoever asks.
    assert_eq!(setup.claim("bob", 1), Some(agent("ada")));
    // S5: a release lets go only of what she holds with no landed fix.
    let tip = setup.stand_ins.git.tip().unwrap();
    let later = Red {
        check: CheckName("later".to_string()),
        printed: String::new(),
        landings: vec![tip],
        broke: vec![],
    };
    setup.flow.report_red(later).unwrap();
    assert_eq!(setup.claim("ada", 2), Some(agent("ada")));
    let released = setup.flow.release_reds(&agent("ada")).unwrap();
    assert_eq!(numbers(&released), [2]);
    assert_eq!(setup.claim("bob", 1), Some(agent("ada")));
    // S2: the test passes, and only that ends it.
    setup.hold_check("ada", false);
    soon("the red was fixed", || setup.reds()[0].fixed.is_some());
    assert_eq!(setup.reds()[0].fixed, Some(fix));
}

#[unlabeled("LandingReds::report decides this, and is private, so a test in tests/ cannot name it")]
#[test]
fn land_164_s3_a_fix_whose_test_still_fails_lets_the_claim_go() {
    let setup = setup(&[]);
    setup.land("bob", "a.txt", "bad");
    soon("the fixer left it", || setup.looks() == 1);
    assert_eq!(setup.claim("ada", 1), Some(agent("ada")));
    for name in ["ada", "eve"] {
        setup.hold_check(name, true);
    }
    setup.land("eve", "b.txt", "eve");
    let fix = setup.land("ada", "a.txt", "still bad");
    // Eve's landing has no fix in it, so a failure there says nothing of Ada's.
    setup.hold_check("eve", false);
    soon("eve's landing was checked", || setup.looks() == 2);
    assert_eq!(setup.reds()[0].claimed, Some(agent("ada")));
    setup.hold_check("ada", false);
    soon("ada's landing was checked", || setup.looks() == 3);
    let reds = setup.reds();
    assert_eq!(reds.len(), 1);
    assert_eq!((&reds[0].claimed, &reds[0].fixed), (&None, &None));
    assert_eq!(reds[0].red.landings.last(), Some(&fix));
    // The fixer is offered it with everyone else, and the next claim wins.
    assert_eq!(setup.fixer.offered.lock().unwrap().last(), Some(&1));
    assert_eq!(setup.claim("bob", 1), Some(agent("bob")));
}
