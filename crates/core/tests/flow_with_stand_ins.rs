// The whole flow runs with every part a stand-in, and with one point filled by a
// type from outside the core (LAND-1, scenarios 2 and 3).

use std::sync::{Arc, Mutex};
use std::time::Instant;

use landfall_core::stand_in::{StandInFixer, StandInFrontDoor, StandIns};
use landfall_core::{
    AgentName, Answer, CheckName, CommitId, Fault, Flow, FrontDoor, GitWork, LandingCheck,
    NewsDesk, Parts, Red, Reds, Request,
};
use pluck_rust::unlabeled;

/// A landing check the core has never seen: a landing by Bob opens a red, Ada's say that red's test passes, once it is open, and any other runs nothing.
#[derive(Default)]
struct OneRed {
    opened: Mutex<Option<u64>>,
    ended: Mutex<Vec<(CommitId, bool)>>,
}

impl LandingCheck for OneRed {
    fn check(
        &self,
        agent: &AgentName,
        onto: &CommitId,
        _work: &CommitId,
        landed: &CommitId,
        reds: &dyn Reds,
    ) -> Result<(), Fault> {
        if agent.0 == "bob" {
            let kept = reds.report(Red {
                check: CheckName("sh test.sh".to_string()),
                printed: "broke".to_string(),
                landings: vec![onto.clone(), landed.clone()],
                broke: vec![],
            })?;
            *self.opened.lock().unwrap() = Some(kept.number);
            return Ok(());
        }
        if agent.0 != "ada" {
            return Ok(());
        }
        let number = soon("the red was opened", || *self.opened.lock().unwrap());
        let ended = reds.passed(number, landed)?;
        self.ended.lock().unwrap().push((landed.clone(), ended));
        Ok(())
    }
}

/// Waits for `look` to find something, since each landing is checked on a thread of its own.
fn soon<T>(what: &str, look: impl Fn() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(found) = look() {
            return found;
        }
        assert!(started.elapsed().as_secs() < 10, "never seen: {what}");
        std::thread::yield_now();
    }
}

fn ask(flow: &Flow, agent: &AgentName, requests: Vec<Request>) -> Vec<Answer> {
    let door = StandInFrontDoor::new(
        requests
            .into_iter()
            .map(|request| (agent.clone(), request))
            .collect(),
    );
    door.serve(flow).unwrap();
    door.replies()
        .into_iter()
        .map(|reply| reply.answer)
        .collect()
}

#[unlabeled("Flow::bring_in decides this, and is private, so a test in tests/ cannot name it")]
#[test]
fn two_agents_work_is_taken_in_merged_and_landed() {
    let stand_ins = StandIns::new(&[("src/lib.rs", "one"), ("README.md", "hello")]);
    let checks = Arc::new(OneRed::default());
    let flow = Flow::new(Parts {
        checker: checks.clone(),
        fixer: Arc::new(StandInFixer),
        ..stand_ins.parts.clone()
    })
    .unwrap();
    let [ada, bob, eve] = ["ada", "bob", "eve"].map(|name| AgentName(name.to_string()));
    let first = stand_ins.git.tip().unwrap();
    for who in [&ada, &bob, &eve] {
        assert!(matches!(
            ask(&flow, who, vec![Request::StartWork])[0],
            Answer::Started { .. }
        ));
    }
    let land = |who: &AgentName, path: &str, content: &str| {
        let work = stand_ins.files.edit_and_commit(who, path, content).unwrap();
        match &ask(&flow, who, vec![Request::Done(vec![])])[0] {
            Answer::Landed { commit } => (work, commit.clone()),
            other => panic!("the work of {} did not land: {other:?}", who.0),
        }
    };

    let (ada_work, ada_landed) = land(&ada, "src/new.rs", "two");
    assert_eq!(
        stand_ins.git.parents(&ada_landed).unwrap(),
        vec![first, ada_work]
    );

    let (_, eve_landed) = land(&eve, "src/eve.rs", "eve");

    // Bob started before Ada and Eve landed, so his work is merged onto theirs.
    let (bob_work, bob_landed) = land(&bob, "README.md", "hi");
    assert_eq!(
        stand_ins.git.parents(&bob_landed).unwrap(),
        vec![eve_landed, bob_work]
    );
    assert_eq!(
        stand_ins.git.content(&bob_landed, "src/new.rs").unwrap(),
        Some("file:two".to_string())
    );
    assert_eq!(stand_ins.git.tip().unwrap(), bob_landed);

    // LAND-94: the check of Ada's landing ends after Bob's opened a red, and its pass says nothing of a break that came later; a landing on top of Bob's ends the red.
    let ended = |count: usize| {
        soon("a landing was checked", || {
            let ended = checks.ended.lock().unwrap();
            (ended.len() == count).then(|| ended.clone())
        })
    };
    assert_eq!(ended(1), vec![(ada_landed.clone(), false)]);
    ask(&flow, &ada, vec![Request::StartWork]);
    let (_, mended) = land(&ada, "src/lib.rs", "mended");
    assert_eq!(ended(2), vec![(ada_landed, false), (mended.clone(), true)]);
    assert_eq!(stand_ins.news.reds().unwrap()[0].fixed, Some(mended));
}
