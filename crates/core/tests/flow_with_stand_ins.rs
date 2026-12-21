// The whole flow runs with every part a stand-in, and with one point filled by a
// type from outside the core (LAND-1, scenarios 2 and 3).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use landfall_core::stand_in::{StandInFrontDoor, StandIns};
use landfall_core::{
    AgentName, Answer, CommitId, Fault, Flow, FrontDoor, GitWork, KeptRed, LandingCheck, Parts, Red,
    Request,
};

/// A landing check the core has never seen: it only counts the landings it is given.
#[derive(Default)]
struct CountingChecks(AtomicUsize);

impl LandingCheck for CountingChecks {
    fn check(
        &self,
        _agent: &AgentName,
        _onto: &CommitId,
        _work: &CommitId,
        _landed: &CommitId,
        _report: &dyn Fn(Red) -> Result<KeptRed, Fault>,
    ) -> Result<(), Fault> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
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

#[test]
fn two_agents_work_is_taken_in_merged_and_landed() {
    let stand_ins = StandIns::new(&[("src/lib.rs", "one"), ("README.md", "hello")]);
    let checks = Arc::new(CountingChecks::default());
    let flow = Flow::new(Parts {
        checker: checks.clone(),
        ..stand_ins.parts.clone()
    })
    .unwrap();
    let (ada, bob) = (AgentName("ada".to_string()), AgentName("bob".to_string()));
    let first = stand_ins.git.tip().unwrap();
    for who in [&ada, &bob] {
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

    // Bob started before Ada landed, so his work is merged onto hers.
    let (bob_work, bob_landed) = land(&bob, "README.md", "hi");
    assert_eq!(
        stand_ins.git.parents(&bob_landed).unwrap(),
        vec![ada_landed, bob_work]
    );
    assert_eq!(
        stand_ins.git.content(&bob_landed, "src/new.rs").unwrap(),
        Some("file:two".to_string())
    );
    assert_eq!(stand_ins.git.tip().unwrap(), bob_landed);

    // Each landing is handed to the check on a thread of its own, so its count may come a moment later.
    let started = std::time::Instant::now();
    while checks.0.load(Ordering::SeqCst) < 2 {
        assert!(started.elapsed().as_secs() < 10, "a landing was not checked");
        std::thread::yield_now();
    }
}
