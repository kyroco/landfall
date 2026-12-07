// The whole flow runs with every part a stand-in, and with one point filled by a
// type from outside the core (LAND-1, scenarios 2 and 3).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use landfall_core::stand_in::{StandInFrontDoor, StandInResults, StandIns};
use landfall_core::{
    AgentName, Answer, CheckName, CheckRun, Checks, CopyState, Fault, Flow, FrontDoor, GitWork,
    Known, News, Parts, Request, ResultStore,
};

/// A results part the core has never seen: it counts lookups and hands the rest to the stand-in.
struct CountingResults {
    kept: StandInResults,
    lookups: AtomicUsize,
}

impl ResultStore for CountingResults {
    fn lookup(
        &self,
        check: &CheckName,
        read: &mut dyn FnMut(&str) -> Result<Option<String>, Fault>,
    ) -> Result<Known, Fault> {
        self.lookups.fetch_add(1, Ordering::SeqCst);
        self.kept.lookup(check, read)
    }

    fn keep(&self, check: &CheckName, run: &CheckRun) -> Result<(), Fault> {
        self.kept.keep(check, run)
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
    door.answers()
}

#[test]
fn two_agents_work_is_taken_in_merged_looked_up_and_landed() {
    let stand_ins = StandIns::new(&[("src/lib.rs", "one"), ("README.md", "hello")], &["unit"]);
    let results = Arc::new(CountingResults {
        kept: StandInResults::default(),
        lookups: AtomicUsize::new(0),
    });
    let flow = Flow::new(Parts {
        results: results.clone(),
        ..stand_ins.parts.clone()
    });
    let (ada, bob) = (AgentName("ada".to_string()), AgentName("bob".to_string()));
    let unit = CheckName("unit".to_string());
    let first = stand_ins.git.tip().unwrap();

    assert!(matches!(
        ask(&flow, &ada, vec![Request::StartWork])[0],
        Answer::Started { .. }
    ));
    assert!(matches!(
        ask(&flow, &bob, vec![Request::StartWork])[0],
        Answer::Started { .. }
    ));

    // Ada adds a file, runs the check, and lands: at landing the result is looked up, not run.
    let ada_work = stand_ins
        .files
        .edit_and_commit(&ada, "src/new.rs", "two")
        .unwrap();
    let answers = ask(
        &flow,
        &ada,
        vec![
            Request::RunCheck(Checks::One(unit.clone())),
            Request::Done(vec![]),
            Request::WaitForNews,
        ],
    );
    assert!(matches!(&answers[0], Answer::Checks(ran) if ran.len() == 1 && ran[0].passed));
    let Answer::Landed { commit: ada_landed } = answers[1].clone() else {
        panic!("ada's work did not land: {:?}", answers[1]);
    };
    assert_eq!(
        answers[2],
        Answer::News(Some(News::Landed(ada_landed.clone())))
    );
    assert_eq!(
        stand_ins.git.parents(&ada_landed).unwrap(),
        vec![first, ada_work]
    );
    assert_eq!(
        (
            stand_ins.runner.runs().len(),
            results.lookups.load(Ordering::SeqCst)
        ),
        (1, 2)
    );

    // Bob's check ran before Ada's new file existed, so his landing must run it again on the merged files.
    let bob_work = stand_ins
        .files
        .edit_and_commit(&bob, "README.md", "hi")
        .unwrap();
    let answers = ask(
        &flow,
        &bob,
        vec![
            Request::RunCheck(Checks::One(unit.clone())),
            Request::Done(vec![]),
            Request::State,
        ],
    );
    assert!(matches!(&answers[0], Answer::Checks(ran) if ran.len() == 1 && ran[0].passed));
    let Answer::Landed { commit: bob_landed } = answers[1].clone() else {
        panic!("bob's work did not land: {:?}", answers[1]);
    };
    assert_eq!(
        answers[2],
        Answer::State {
            shared: bob_landed.clone(),
            open_work: None,
            copy: CopyState::UpToDate,
        }
    );
    assert_eq!(
        stand_ins.git.parents(&bob_landed).unwrap(),
        vec![ada_landed.clone(), bob_work]
    );
    assert_eq!(
        stand_ins.git.content(&bob_landed, "src/new.rs").unwrap(),
        Some("two".to_string())
    );
    assert_eq!(stand_ins.runner.runs().len(), 3);
    assert_eq!(stand_ins.runner.runs()[2], (unit, bob_landed.clone()));
    assert_eq!(results.lookups.load(Ordering::SeqCst), 4);
    assert_eq!(stand_ins.copy_out.copied(), vec![ada_landed, bob_landed]);
}
