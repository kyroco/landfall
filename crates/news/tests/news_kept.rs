// A news file an earlier server left, still holding news for an agent, opens, and the server
// answers on it as before: that news is no longer told (LAND-146, ADR-0069), and the reds it
// keeps are still there.

use std::path::PathBuf;
use std::sync::Arc;

use landfall_core::stand_in::StandIns;
use landfall_core::{AgentName, Answer, CheckName, CommitId, Flow, NewsDesk, Parts, Red, Request};
use landfall_news::SqliteNews;
use pluck_rust::checks;

#[checks(
    SqliteNews::open,
    SqliteNews::keep_red,
    SqliteNews::take_reds,
    SqliteNews::claim_red,
    SqliteNews::leave_red
)]
#[test]
fn a_news_file_with_clash_news_still_opens() {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("clash_news.sqlite");
    for end in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{end}", path.display()));
    }
    // The tables as the first servers made them, with one piece of clash news kept for ada and one red bob holds.
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE news (
                id INTEGER PRIMARY KEY,
                agent TEXT NOT NULL,
                kind TEXT NOT NULL,
                commit_id TEXT NOT NULL,
                check_name TEXT NOT NULL,
                printed TEXT NOT NULL,
                files BLOB NOT NULL,
                with_agents BLOB NOT NULL
            );
            INSERT INTO news (agent, kind, commit_id, check_name, printed, files, with_agents)
            VALUES ('ada', 'clash', '', '', '', CAST('x.txt' AS BLOB), CAST('bob' AS BLOB));
            CREATE TABLE reds (
                number INTEGER PRIMARY KEY,
                check_name TEXT NOT NULL,
                printed TEXT NOT NULL,
                landings BLOB NOT NULL,
                since INTEGER NOT NULL,
                claimed_by TEXT,
                fixed TEXT
            );
            INSERT INTO reds (number, check_name, printed, landings, since, claimed_by)
            VALUES (17, 'dialyzer', 'it failed', CAST('c1' AS BLOB), 5, 'bob');",
        )
        .unwrap();
    let stand_ins = StandIns::new(&[("x.txt", "x")]);
    let flow = Flow::new(Parts {
        news: Arc::new(SqliteNews::open(&path).unwrap()),
        ..stand_ins.parts.clone()
    })
    .unwrap();

    let ada = AgentName("ada".to_string());
    assert!(matches!(
        flow.handle(&ada, Request::StartWork).unwrap().answer,
        Answer::Started { .. }
    ));
    let reds = flow.reds().unwrap();
    assert_eq!(reds.len(), 1);
    assert_eq!(
        (reds[0].number, reds[0].since, &reds[0].red.check.0[..]),
        (17, 5, "dialyzer")
    );
    assert_eq!(reds[0].red.landings, [CommitId("c1".to_string())]);
    assert_eq!(reds[0].claimed, Some(AgentName("bob".to_string())));
    assert!(reds[0].red.broke.is_empty());
    assert!(reds[0].why_left.is_empty());

    // Whose landings broke a red is kept from now on, each once, and is there after another start (LAND-161).
    let eve = AgentName("eve".to_string());
    for broke in [vec![ada.clone()], vec![ada.clone(), eve.clone()]] {
        flow.report_red(Red {
            check: CheckName("lint".to_string()),
            printed: "it failed".to_string(),
            landings: vec![],
            broke,
        })
        .unwrap();
    }
    let kept = flow.reds().unwrap();
    drop(flow);
    drop(stand_ins);
    let news = SqliteNews::open(&path).unwrap();
    assert_eq!(news.reds().unwrap(), kept);
    // Why the fixer left a red is kept too, oldest first, for as long as the red is open (LAND-162).
    for why in ["It needs a choice.", "It ran out of time."] {
        assert!(news.leave_red(17, why).unwrap());
    }
    assert!(!news.leave_red(99, "There is no such red.").unwrap());
    drop(news);
    let news = SqliteNews::open(&path).unwrap();
    let kept = news.reds().unwrap();
    assert_eq!(
        kept[0].why_left,
        ["It needs a choice.", "It ran out of time."]
    );
    assert_eq!(kept[1].red.broke, [ada.clone(), eve.clone()]);
    news.take_reds(&kept).unwrap();
    assert_eq!(news.reds().unwrap(), kept);
    // A claim goes over the one holder it names, and over no other.
    let holder = |agent: &AgentName, over: Option<&AgentName>| {
        let kept = news.claim_red(18, agent, over).unwrap().unwrap();
        kept.claimed.unwrap()
    };
    assert_eq!(holder(&ada, None), ada);
    assert_eq!(holder(&eve, None), ada);
    assert_eq!(holder(&eve, Some(&eve)), ada);
    assert_eq!(holder(&eve, Some(&ada)), eve);
}
