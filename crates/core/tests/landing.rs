// Work lands by a merge and a lookup, with no line (LAND-6). The agent's
// folder and the check runner are stand-ins until LAND-2 and LAND-5 land.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use landfall_core::stand_in::{StandInGit, StandIns};
use landfall_core::{
    AgentName, Answer, CheckName, Checks, CommitId, Fault, Flow, GitWork, Merge, Move, News, Parts,
    Request,
};

/// What a held landing waits for.
type Until = Box<dyn Fn() -> bool + Send>;

/// The stand-in git part, except that it notes every merge, and an agent's
/// landing can be stopped just after its merge, where its checks would be
/// looked up or run, until something else has happened.
struct HeldGit {
    inner: Arc<StandInGit>,
    holds: Mutex<Vec<(CommitId, Until)>>,
    merges: Arc<Mutex<Vec<(CommitId, CommitId)>>>,
}

impl HeldGit {
    /// Holds the first merge of `work` until `until` is true, and fails the test after ten seconds.
    fn hold(&self, work: &CommitId, until: impl Fn() -> bool + Send + 'static) {
        self.holds
            .lock()
            .unwrap()
            .push((work.clone(), Box::new(until)));
    }

    /// The commits each merge of `work` was made onto, in order.
    fn merged_onto(&self, work: &CommitId) -> Vec<CommitId> {
        merged_onto(&self.merges, work)
    }
}

fn merged_onto(merges: &Mutex<Vec<(CommitId, CommitId)>>, work: &CommitId) -> Vec<CommitId> {
    merges
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, merged)| merged == work)
        .map(|(onto, _)| onto.clone())
        .collect()
}

impl GitWork for HeldGit {
    fn tip(&self) -> Result<CommitId, Fault> {
        self.inner.tip()
    }

    fn merge(&self, onto: &CommitId, work: &CommitId) -> Result<Merge, Fault> {
        let merged = self.inner.merge(onto, work)?;
        self.merges
            .lock()
            .unwrap()
            .push((onto.clone(), work.clone()));
        let held = {
            let mut holds = self.holds.lock().unwrap();
            let at = holds.iter().position(|(held, _)| held == work);
            at.map(|at| holds.remove(at))
        };
        if let Some((_, until)) = held {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !until() {
                assert!(Instant::now() < deadline, "the other landings waited");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        Ok(merged)
    }

    fn content(&self, at: &CommitId, path: &str) -> Result<Option<String>, Fault> {
        self.inner.content(at, path)
    }

    fn read(&self, at: &CommitId, path: &str) -> Result<Option<Vec<u8>>, Fault> {
        self.inner.read(at, path)
    }

    fn move_shared(&self, from: &CommitId, to: &CommitId) -> Result<Move, Fault> {
        self.inner.move_shared(from, to)
    }

    fn take_in(&self, pack: &[u8]) -> Result<(), Fault> {
        self.inner.take_in(pack)
    }

    fn pack(&self, work: &CommitId, since: Option<&CommitId>) -> Result<Vec<u8>, Fault> {
        self.inner.pack(work, since)
    }

    fn landings_between(&self, older: &CommitId, newer: &CommitId) -> Result<Option<usize>, Fault> {
        self.inner.landings_between(older, newer)
    }

    fn copy_mark(&self) -> Result<Option<CommitId>, Fault> {
        self.inner.copy_mark()
    }

    fn set_copy_mark(&self, at: &CommitId) -> Result<(), Fault> {
        self.inner.set_copy_mark(at)
    }
}

struct Setup {
    stand_ins: StandIns,
    git: Arc<HeldGit>,
    flow: Flow,
}

/// Files `a.txt`, `b.txt`, `c.txt` and `x.txt`, and the checks `a`, `b` and `c`,
/// each reading its own file, and `both`, reading `a.txt` and `b.txt`.
fn setup() -> Setup {
    let stand_ins = StandIns::new(
        &[
            ("a.txt", "a"),
            ("b.txt", "b"),
            ("c.txt", "c"),
            ("x.txt", "x"),
        ],
        &["a", "b", "c", "both"],
    );
    for check in ["a", "b", "c"] {
        stand_ins.runner.reads(check, &[&format!("{check}.txt")]);
    }
    stand_ins.runner.reads("both", &["a.txt", "b.txt"]);
    let git = Arc::new(HeldGit {
        inner: stand_ins.git.clone(),
        holds: Mutex::default(),
        merges: Arc::default(),
    });
    // A wait for news with nothing kept ends at once, so a test reads what is kept without waiting.
    let flow = Flow::new(Parts {
        git: git.clone(),
        ..stand_ins.parts.clone()
    })
    .unwrap()
    .with_wait_limit(Duration::ZERO);
    Setup {
        stand_ins,
        git,
        flow,
    }
}

fn agent(name: &str) -> AgentName {
    AgentName(name.to_string())
}

fn check(name: &str) -> CheckName {
    CheckName(name.to_string())
}

impl Setup {
    fn ask(&self, agent: &AgentName, request: Request) -> Answer {
        self.flow.handle(agent, request).unwrap().answer
    }

    /// Starts work for `agent`, writes `content` at `path` and commits it.
    fn work(&self, agent: &AgentName, path: &str, content: &str) -> CommitId {
        assert!(matches!(
            self.ask(agent, Request::StartWork),
            Answer::Started { .. }
        ));
        self.stand_ins
            .files
            .edit_and_commit(agent, path, content)
            .unwrap()
    }

    /// Runs every check the way the agent would before it says it is done.
    fn run_checks(&self, agent: &AgentName, checks: &[&str]) {
        for name in checks {
            let answer = self.ask(agent, Request::RunCheck(Checks::One(check(name))));
            assert!(
                matches!(&answer, Answer::Checks(ran) if ran.len() == 1 && ran[0].passed),
                "{answer:?}"
            );
        }
    }

    fn runs(&self) -> usize {
        self.stand_ins.runner.runs().len()
    }

    fn tip(&self) -> CommitId {
        self.stand_ins.git.tip().unwrap()
    }

    fn landed(&self, answer: Answer) -> CommitId {
        match answer {
            Answer::Landed { commit, .. } => commit,
            other => panic!("the work did not land: {other:?}"),
        }
    }

    /// Every piece of news kept for `agent`, oldest first.
    fn news(&self, agent: &AgentName) -> Vec<News> {
        match self.ask(agent, Request::WaitForNews) {
            Answer::News(news) => news,
            other => panic!("a wait for news was answered with {other:?}"),
        }
    }
}

fn done() -> Request {
    Request::Done(vec![])
}

#[test]
fn scenario_1_work_that_meets_nothing_lands_at_once_with_no_check_and_no_wait() {
    let s = setup();
    let (ada, bob, cy) = (agent("ada"), agent("bob"), agent("cy"));
    let ada_work = s.work(&ada, "a.txt", "a2");
    s.work(&bob, "c.txt", "c2");
    s.work(&cy, "x.txt", "x2");
    for who in [&ada, &bob, &cy] {
        s.run_checks(who, &["a", "b", "c", "both"]);
    }
    let runs = s.runs();

    // Ada's landing stops after her merge until Bob and Cy have landed, so neither waited for her.
    let copy_out = s.stand_ins.copy_out.clone();
    s.git.hold(&ada_work, move || copy_out.copied().len() == 2);
    let answers: Vec<Answer> = std::thread::scope(|scope| {
        let threads: Vec<_> = [&ada, &bob, &cy]
            .into_iter()
            .map(|who| scope.spawn(|| s.ask(who, done())))
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });

    for answer in answers {
        s.landed(answer);
    }
    assert_eq!(s.runs(), runs, "no check runs at landing");
    let files = s.stand_ins.git.files(&s.tip()).unwrap();
    assert_eq!(
        (
            &files["a.txt"][..],
            &files["c.txt"][..],
            &files["x.txt"][..]
        ),
        ("a2", "c2", "x2")
    );
    assert_eq!(s.stand_ins.copy_out.copied().len(), 3);
}

#[test]
fn scenario_2_work_that_meets_landed_work_runs_only_the_check_both_reach() {
    let s = setup();
    let (ada, bob) = (agent("ada"), agent("bob"));
    s.work(&ada, "a.txt", "a2");
    s.work(&bob, "b.txt", "b2");
    s.run_checks(&ada, &["a", "b", "c", "both"]);
    s.run_checks(&bob, &["a", "b", "c", "both"]);
    s.landed(s.ask(&ada, done()));
    let runs = s.runs();

    let landed = s.landed(s.ask(&bob, done()));

    assert_eq!(s.runs(), runs + 1);
    assert_eq!(s.stand_ins.runner.runs()[runs], (check("both"), landed));
}

#[test]
fn scenarios_3_and_7_a_check_that_fails_together_stops_both_and_the_fix_lands() {
    let s = setup();
    let (ada, bob) = (agent("ada"), agent("bob"));
    s.work(&ada, "a.txt", "a2");
    s.work(&bob, "b.txt", "b2");
    s.run_checks(&ada, &["a", "b", "c", "both"]);
    s.run_checks(&bob, &["a", "b", "c", "both"]);
    let ada_landed = s.landed(s.ask(&ada, done()));

    // Each change passed alone; together they fail.
    s.stand_ins.runner.fail("both");
    let answer = s.ask(&bob, done());

    assert_eq!(
        answer,
        Answer::CheckFailed {
            check: check("both"),
            printed: "both failed".to_string(),
            with: vec![ada.clone()],
        }
    );
    assert_eq!(s.tip(), ada_landed);
    assert_eq!(
        s.news(&ada),
        vec![News::CheckFailed {
            check: check("both"),
            printed: "both failed".to_string(),
            with: vec![bob.clone()],
        }]
    );
    assert_eq!(s.news(&bob), vec![], "bob was told in his answer");

    // Scenario 7: Bob fixes his file, says done again, and lands by the same rules.
    s.stand_ins
        .files
        .edit_and_commit(&bob, "b.txt", "b3")
        .unwrap();
    s.stand_ins.runner.pass("both");
    let runs = s.runs();
    let landed = s.landed(s.ask(&bob, done()));
    assert_eq!(s.runs(), runs + 2, "b and both read the fixed file");
    assert_eq!(s.tip(), landed);
}

#[test]
fn scenarios_4_and_7_a_clash_stops_both_and_the_fix_lands() {
    let s = setup();
    let (ada, bob) = (agent("ada"), agent("bob"));
    s.work(&ada, "x.txt", "ada's x");
    s.work(&bob, "x.txt", "bob's x");
    let ada_landed = s.landed(s.ask(&ada, done()));

    let answer = s.ask(&bob, done());

    assert_eq!(
        answer,
        Answer::Clash {
            files: vec!["x.txt".to_string()],
            with: vec![ada.clone()],
        }
    );
    assert_eq!(s.tip(), ada_landed);
    assert_eq!(
        s.news(&ada),
        vec![News::Clash {
            files: vec!["x.txt".to_string()],
            with: vec![bob.clone()],
        }]
    );

    // Scenario 7: Bob merges the shared branch into his folder, settles x.txt, and lands.
    s.stand_ins.files.merge_shared(&bob, "both x").unwrap();
    let landed = s.landed(s.ask(&bob, done()));
    assert_eq!(s.stand_ins.git.files(&landed).unwrap()["x.txt"], "both x");
}

#[test]
fn scenario_5_a_check_nobody_ran_runs_before_the_work_lands() {
    let s = setup();
    let ada = agent("ada");
    s.work(&ada, "a.txt", "a2");
    s.run_checks(&ada, &["b", "c", "both"]);
    let runs = s.runs();

    let landed = s.landed(s.ask(&ada, done()));

    assert_eq!(s.runs(), runs + 1);
    assert_eq!(s.stand_ins.runner.runs()[runs], (check("a"), landed));

    // And a check that fails when it runs at landing keeps the work off the shared branch.
    let bob = agent("bob");
    s.work(&bob, "c.txt", "c2");
    s.stand_ins.runner.fail("c");
    let tip = s.tip();
    assert_eq!(
        s.ask(&bob, done()),
        Answer::CheckFailed {
            check: check("c"),
            printed: "c failed".to_string(),
            with: vec![],
        }
    );
    assert_eq!(s.tip(), tip);
}

#[test]
fn scenario_6_work_merged_on_a_branch_that_moved_is_merged_again_by_landfall() {
    let s = setup();
    let (ada, bob) = (agent("ada"), agent("bob"));
    let ada_work = s.work(&ada, "a.txt", "a2");
    let bob_work = s.work(&bob, "b.txt", "b2");
    s.run_checks(&ada, &["a", "b", "c", "both"]);
    s.run_checks(&bob, &["a", "b", "c", "both"]);
    let start = s.tip();
    let runs = s.runs();

    // Bob waits until Ada has merged, so both merges are made on the same
    // shared commit, and Ada waits until Bob has landed.
    let merges = s.git.merges.clone();
    let ada_merged = ada_work.clone();
    s.git.hold(&bob_work, move || {
        !merged_onto(&merges, &ada_merged).is_empty()
    });
    let copy_out = s.stand_ins.copy_out.clone();
    s.git.hold(&ada_work, move || copy_out.copied().len() == 1);
    let (ada_answer, bob_answer) = std::thread::scope(|scope| {
        let ada_says = scope.spawn(|| s.ask(&ada, done()));
        let bob_says = scope.spawn(|| s.ask(&bob, done()));
        (ada_says.join().unwrap(), bob_says.join().unwrap())
    });

    let bob_landed = s.landed(bob_answer);
    let ada_landed = s.landed(ada_answer);
    assert_eq!(s.git.merged_onto(&bob_work), vec![start.clone()]);
    assert_eq!(
        s.git.merged_onto(&ada_work),
        vec![start, bob_landed.clone()]
    );
    assert_eq!(
        s.stand_ins.git.parents(&ada_landed).unwrap(),
        vec![bob_landed, ada_work]
    );
    assert_eq!(s.tip(), ada_landed);
    // Every check was looked up again on the new merge, and only `both`, which
    // reads both changes, needed a run: the one thing asked of Ada's machine.
    assert_eq!(s.runs(), runs + 1);
    assert_eq!(s.stand_ins.runner.runs()[runs], (check("both"), ada_landed));
}

#[test]
fn a_failure_names_only_agents_whose_landed_work_was_in_the_merge() {
    let s = setup();
    let (bob, cy) = (agent("bob"), agent("cy"));
    let bob_work = s.work(&bob, "a.txt", "a2");
    let cy_work = s.work(&cy, "b.txt", "b2");
    s.run_checks(&cy, &["a", "b", "c", "both"]);
    s.stand_ins.runner.fail("both");

    // Cy waits until Bob has merged, then lands while Bob's merge, made before
    // Cy's landing, is being checked.
    let merges = s.git.merges.clone();
    let bob_merged = bob_work.clone();
    s.git.hold(&cy_work, move || {
        !merged_onto(&merges, &bob_merged).is_empty()
    });
    let copy_out = s.stand_ins.copy_out.clone();
    s.git.hold(&bob_work, move || copy_out.copied().len() == 1);
    let (bob_answer, cy_answer) = std::thread::scope(|scope| {
        let bob_says = scope.spawn(|| s.ask(&bob, done()));
        let cy_says = scope.spawn(|| s.ask(&cy, done()));
        (bob_says.join().unwrap(), cy_says.join().unwrap())
    });

    s.landed(cy_answer);
    assert_eq!(
        bob_answer,
        Answer::CheckFailed {
            check: check("both"),
            printed: "both failed".to_string(),
            with: vec![],
        }
    );
    assert_eq!(s.news(&cy), vec![], "cy hears nothing of bob's failure");
}

#[test]
fn a_failure_names_only_agents_who_changed_what_the_failing_run_read() {
    let s = setup();
    let (bob, cy) = (agent("bob"), agent("cy"));
    // Check `c` once read `b.txt` too, and no longer does.
    s.stand_ins.runner.reads("c", &["b.txt", "c.txt"]);
    s.work(&bob, "c.txt", "c2");
    s.run_checks(&bob, &["c"]);
    s.stand_ins.runner.reads("c", &["c.txt"]);
    s.work(&cy, "b.txt", "b2");
    s.landed(s.ask(&cy, done()));
    s.stand_ins.runner.fail("c");

    // Cy changed only a file that the failing run of `c` did not read, whether
    // the failure is found by a run or, the second time, in the kept results.
    for _ in 0..2 {
        assert_eq!(
            s.ask(&bob, done()),
            Answer::CheckFailed {
                check: check("c"),
                printed: "c failed".to_string(),
                with: vec![],
            }
        );
    }
    assert_eq!(s.news(&cy), vec![], "cy hears nothing of bob's failure");
}
