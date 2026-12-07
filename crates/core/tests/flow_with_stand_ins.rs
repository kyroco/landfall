// The whole flow runs with every part replaced by a stand-in (LAND-1, scenario 2).

use landfall_core::stand_in::{StandInFrontDoor, StandIns};
use landfall_core::{AgentName, Answer, CheckName, Flow, FrontDoor, GitWork, News, Request};

#[test]
fn one_agents_work_is_taken_in_merged_looked_up_and_landed() {
    let stand_ins = StandIns::new(&[("src/lib.rs", "one"), ("README.md", "hello")], &["unit"]);
    let flow = Flow::new(stand_ins.parts.clone());
    let ada = AgentName("ada".to_string());
    let first = stand_ins.git.tip().unwrap();

    let start = StandInFrontDoor::new(vec![(ada.clone(), Request::StartWork)]);
    start.serve(&flow).unwrap();
    assert!(matches!(start.answers()[0], Answer::Started(_)));

    let work = stand_ins
        .files
        .edit_and_commit(&ada, "src/lib.rs", "two")
        .unwrap();

    let finish = StandInFrontDoor::new(vec![
        (
            ada.clone(),
            Request::RunCheck(CheckName("unit".to_string())),
        ),
        (ada.clone(), Request::Done),
        (ada.clone(), Request::WaitForNews),
        (ada.clone(), Request::State),
    ]);
    finish.serve(&flow).unwrap();
    let answers = finish.answers();

    assert_eq!(answers[0], Answer::CheckRan { passed: true });
    let Answer::Landed {
        commit: landed,
        copied_out: true,
    } = answers[1].clone()
    else {
        panic!("the work did not land: {:?}", answers[1]);
    };
    assert_eq!(answers[2], Answer::News(Some(News::Landed(landed.clone()))));
    assert_eq!(
        answers[3],
        Answer::State {
            shared: landed.clone(),
            open_work: None
        }
    );

    // A landing is a merge commit on the shared branch that keeps the agent's commit.
    assert_eq!(stand_ins.git.tip().unwrap(), landed);
    assert_eq!(stand_ins.git.parents(&landed).unwrap(), vec![first, work]);
    assert_eq!(
        stand_ins.git.content(&landed, "src/lib.rs").unwrap(),
        Some("two".to_string())
    );
    assert_eq!(stand_ins.copy_out.copied(), vec![landed]);

    // The check ran once, in the agent's folder; at landing its result was looked up, not run.
    assert_eq!(stand_ins.runner.runs().len(), 1);
}
