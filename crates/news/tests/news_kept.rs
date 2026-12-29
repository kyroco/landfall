// A news file an earlier server left, still holding news for an agent, opens, and the server
// answers on it as before: that news is no longer told (LAND-146, ADR-0069).

use std::path::PathBuf;
use std::sync::Arc;

use landfall_core::stand_in::StandIns;
use landfall_core::{AgentName, Answer, Flow, Parts, Request};
use landfall_news::SqliteNews;
use pluck_rust::checks;

#[checks(SqliteNews::open)]
#[test]
fn a_news_file_with_clash_news_still_opens() {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("clash_news.sqlite");
    for end in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{end}", path.display()));
    }
    // The news table as an earlier server made it, with one piece of clash news kept for ada.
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
            VALUES ('ada', 'clash', '', '', '', CAST('x.txt' AS BLOB), CAST('bob' AS BLOB));",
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
}
