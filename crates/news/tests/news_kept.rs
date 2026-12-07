// News for an agent with no wait open reaches it with its next request, once,
// even when the server was restarted in between (LAND-8, scenario 4).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use landfall_core::stand_in::StandIns;
use landfall_core::{AgentName, Answer, CheckName, Flow, News, Parts, Request};
use landfall_news::SqliteNews;

/// A news file of its own for each test, made fresh.
fn news_file(name: &str) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.sqlite"));
    for end in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{end}", path.display()));
    }
    path
}

fn agent(name: &str) -> AgentName {
    AgentName(name.to_string())
}

/// A flow with the stand-ins and the news kept in the file at `path`.
fn flow(stand_ins: &StandIns, path: &Path) -> Flow {
    Flow::new(Parts {
        news: Arc::new(SqliteNews::open(path).unwrap()),
        ..stand_ins.parts.clone()
    })
    .unwrap()
}

#[test]
fn scenario_4_news_kept_while_no_wait_is_open_reaches_the_agent_once_after_a_restart() {
    let path = news_file("scenario_4");
    let stand_ins = StandIns::new(&[("a.txt", "a"), ("b.txt", "b"), ("x.txt", "x")], &["both"]);
    stand_ins.runner.reads("both", &["a.txt", "b.txt"]);
    let (ada, bob, cy) = (agent("ada"), agent("bob"), agent("cy"));
    let before = flow(&stand_ins, &path);
    for (who, path, content) in [
        (&ada, "a.txt", "a2"),
        (&bob, "x.txt", "bob's x"),
        (&cy, "b.txt", "b2"),
    ] {
        before.handle(who, Request::StartWork).unwrap();
        stand_ins.files.edit_and_commit(who, path, content).unwrap();
    }
    stand_ins
        .files
        .edit_and_commit(&ada, "x.txt", "ada's x")
        .unwrap();
    assert!(matches!(
        before.handle(&ada, Request::Done(vec![])).unwrap().answer,
        Answer::Landed { .. }
    ));
    stand_ins.runner.fail("both");
    before.handle(&bob, Request::Done(vec![])).unwrap();
    before.handle(&cy, Request::Done(vec![])).unwrap();

    // The server stops and starts again on the same news file.
    drop(before);
    let after = flow(&stand_ins, &path);

    assert_eq!(
        after.handle(&ada, Request::State).unwrap().news,
        vec![
            News::Clash {
                files: vec!["x.txt".to_string()],
                with: vec![bob.clone()],
            },
            News::CheckFailed {
                check: CheckName("both".to_string()),
                printed: "both failed".to_string(),
                with: vec![cy.clone()],
            },
        ]
    );
    assert_eq!(
        after.handle(&ada, Request::State).unwrap().news,
        vec![],
        "told once"
    );
}
