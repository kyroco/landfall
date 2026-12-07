// An agent hears news at once: its work landed, a clash or a failed check with
// other work, or another agent changing files the same check reads (LAND-8).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use landfall_core::stand_in::{StandInNews, StandIns};
use landfall_core::{
    AgentName, Answer, CheckName, Checks, CommitId, Fault, Flow, News, NewsDesk, Parts, Reply,
    Request,
};

/// The stand-in news desk, except that it says whose news was asked for, so a
/// test knows an agent's "wait for news" is open before it makes news happen,
/// and it can fail to keep news once, as a full disk would.
struct WatchedNews {
    inner: StandInNews,
    asked: Mutex<Sender<AgentName>>,
    fail_once: AtomicBool,
}

impl NewsDesk for WatchedNews {
    fn keep(&self, agent: &AgentName, news: News) -> Result<(), Fault> {
        if self.fail_once.swap(false, Ordering::SeqCst) {
            return Err(Fault("the disk is full".to_string()));
        }
        self.inner.keep(agent, news)
    }

    fn take(&self, agent: &AgentName) -> Result<Vec<News>, Fault> {
        let news = self.inner.take(agent)?;
        let _ = self.asked.lock().unwrap().send(agent.clone());
        Ok(news)
    }
}

struct Setup {
    stand_ins: StandIns,
    news: Arc<WatchedNews>,
    flow: Flow,
    asked: Mutex<Receiver<AgentName>>,
}

/// Files `a.txt`, `b.txt`, `c.txt` and `x.txt`, and the checks `c`, reading
/// `c.txt`, and `both`, reading `a.txt` and `b.txt`.
fn setup() -> Setup {
    let stand_ins = StandIns::new(
        &[
            ("a.txt", "a"),
            ("b.txt", "b"),
            ("c.txt", "c"),
            ("x.txt", "x"),
        ],
        &["c", "both"],
    );
    stand_ins.runner.reads("c", &["c.txt"]);
    stand_ins.runner.reads("both", &["a.txt", "b.txt"]);
    let (tx, asked) = channel();
    let news = Arc::new(WatchedNews {
        inner: StandInNews::default(),
        asked: Mutex::new(tx),
        fail_once: AtomicBool::new(false),
    });
    // A wait open far longer than any test runs finishes only if the news wakes it, so a passing test shows it heard at once.
    let flow = Flow::new(Parts {
        news: news.clone(),
        ..stand_ins.parts.clone()
    })
    .unwrap()
    .with_wait_limit(Duration::from_secs(24 * 60 * 60));
    Setup {
        stand_ins,
        news,
        flow,
        asked: Mutex::new(asked),
    }
}

/// A setup whose check `c` reads `c.txt` and only looks at the folder `docs`,
/// as a program does on its way to a file it opens there.
fn passing_through_docs() -> Setup {
    let stand_ins = StandIns::new(&[("c.txt", "c"), ("docs/a.txt", "a")], &["c"]);
    stand_ins.runner.reads("c", &["c.txt"]);
    stand_ins.runner.looks_at("c", &["docs"]);
    let (tx, asked) = channel();
    let news = Arc::new(WatchedNews {
        inner: StandInNews::default(),
        asked: Mutex::new(tx),
        fail_once: AtomicBool::new(false),
    });
    let flow = Flow::new(Parts {
        news: news.clone(),
        ..stand_ins.parts.clone()
    })
    .unwrap();
    Setup {
        stand_ins,
        news,
        flow,
        asked: Mutex::new(asked),
    }
}

fn agent(name: &str) -> AgentName {
    AgentName(name.to_string())
}

fn check(name: &str) -> CheckName {
    CheckName(name.to_string())
}

impl Setup {
    fn ask(&self, agent: &AgentName, request: Request) -> Reply {
        self.flow.handle(agent, request).unwrap()
    }

    /// Starts work for `agent`, writes `content` at `path` and commits it.
    fn work(&self, agent: &AgentName, path: &str, content: &str) {
        assert!(matches!(
            self.ask(agent, Request::StartWork).answer,
            Answer::Started { .. }
        ));
        self.stand_ins
            .files
            .edit_and_commit(agent, path, content)
            .unwrap();
    }

    fn landed(&self, agent: &AgentName) -> CommitId {
        match self.ask(agent, Request::Done(vec![])).answer {
            Answer::Landed { commit } => commit,
            other => panic!("the work did not land: {other:?}"),
        }
    }

    /// Opens a "wait for news" for `agent`, does `meanwhile` once it is open,
    /// and gives what the wait was answered with and what `meanwhile` gave.
    fn wait_while<T: Send>(
        &self,
        agent: &AgentName,
        meanwhile: impl FnOnce() -> T + Send,
    ) -> (Reply, T) {
        let asked = self.asked.lock().unwrap();
        while asked.try_recv().is_ok() {}
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| self.ask(agent, Request::WaitForNews));
            // The wait asks for the agent's news first, so once it has, the wait is open.
            while asked.recv().unwrap() != *agent {}
            let done = meanwhile();
            (waiting.join().unwrap(), done)
        })
    }
}

fn news(reply: Reply) -> Vec<News> {
    match reply.answer {
        Answer::News(news) => news,
        other => panic!("a wait for news was answered with {other:?}"),
    }
}

#[test]
fn scenario_1_an_open_wait_hears_at_once_that_the_agents_work_landed() {
    let s = setup();
    let ada = agent("ada");
    s.work(&ada, "x.txt", "x2");

    let (waited, landed) = s.wait_while(&ada, || s.landed(&ada));

    assert_eq!(news(waited), vec![News::Landed(landed)]);
    assert_eq!(s.ask(&ada, Request::State).news, vec![], "told once");
}

#[test]
fn scenario_2_an_open_wait_hears_at_once_of_a_check_that_failed_with_later_work() {
    let s = setup();
    let (ada, bob) = (agent("ada"), agent("bob"));
    s.work(&ada, "a.txt", "a2");
    s.work(&bob, "b.txt", "b2");
    s.landed(&ada);
    // Each change passes alone; together they fail.
    s.stand_ins.runner.fail("both");

    let (waited, bob_told) = s.wait_while(&ada, || s.ask(&bob, Request::Done(vec![])));

    assert_eq!(
        news(waited),
        vec![News::CheckFailed {
            check: check("both"),
            printed: "both failed".to_string(),
            with: vec![bob.clone()],
        }]
    );
    assert_eq!(
        bob_told.answer,
        Answer::CheckFailed {
            check: check("both"),
            printed: "both failed".to_string(),
            with: vec![ada.clone()],
        }
    );
    assert_eq!(bob_told.news, vec![], "bob is told once, in his answer");
}

#[test]
fn scenario_2_an_open_wait_hears_at_once_of_a_clash_with_later_work() {
    let s = setup();
    let (ada, bob) = (agent("ada"), agent("bob"));
    s.work(&ada, "x.txt", "ada's x");
    s.work(&bob, "x.txt", "bob's x");
    s.landed(&ada);

    let (waited, bob_told) = s.wait_while(&ada, || s.ask(&bob, Request::Done(vec![])));

    assert_eq!(
        news(waited),
        vec![News::Clash {
            files: vec!["x.txt".to_string()],
            with: vec![bob.clone()],
        }]
    );
    assert_eq!(
        bob_told.answer,
        Answer::Clash {
            files: vec!["x.txt".to_string()],
            with: vec![ada.clone()],
        }
    );
}

#[test]
fn scenario_3_two_agents_changing_files_one_check_reads_are_told_of_each_other() {
    let s = setup();
    let (ada, bob, cy) = (agent("ada"), agent("bob"), agent("cy"));
    s.work(&ada, "a.txt", "a2");
    s.work(&bob, "b.txt", "b2");
    s.work(&cy, "x.txt", "x2");

    let ran = s.ask(&ada, Request::RunCheck(Checks::One(check("both"))));

    assert_eq!(
        ran.news,
        vec![News::Nearby {
            check: check("both"),
            with: vec![bob.clone()],
        }]
    );
    assert_eq!(
        s.ask(&bob, Request::State).news,
        vec![News::Nearby {
            check: check("both"),
            with: vec![ada.clone()],
        }]
    );
    assert_eq!(
        s.ask(&cy, Request::State).news,
        vec![],
        "cy's file is not read"
    );

    // A check that reads none of the files either agent changed tells no one.
    let ran = s.ask(&bob, Request::RunCheck(Checks::One(check("c"))));
    assert_eq!(ran.news, vec![]);
    assert_eq!(s.ask(&ada, Request::State).news, vec![]);
}

#[test]
fn an_agent_that_merged_the_shared_branch_is_not_near_files_it_did_not_change() {
    let s = setup();
    let (ada, bob, cy) = (agent("ada"), agent("bob"), agent("cy"));
    s.work(&ada, "a.txt", "a2");
    s.work(&bob, "x.txt", "x2");
    s.work(&cy, "b.txt", "b2");
    s.landed(&ada);
    // Bob brings Ada's a.txt into his folder, as an agent does to settle a
    // clash, and then Dee lands another a.txt.
    s.stand_ins.files.merge_shared(&bob, "x2").unwrap();
    let dee = agent("dee");
    s.work(&dee, "a.txt", "a3");
    s.landed(&dee);

    let ran = s.ask(&cy, Request::RunCheck(Checks::One(check("both"))));

    assert_eq!(ran.news, vec![]);
    assert_eq!(s.ask(&bob, Request::State).news, vec![]);
}

#[test]
fn agents_near_each_other_are_told_once_however_often_the_check_runs() {
    let s = setup();
    let (ada, bob) = (agent("ada"), agent("bob"));
    s.work(&ada, "a.txt", "a2");
    s.work(&bob, "b.txt", "b2");
    // A failing check runs again each time it is asked for.
    s.stand_ins.runner.fail("both");
    let nearby = |with: &AgentName| News::Nearby {
        check: check("both"),
        with: vec![with.clone()],
    };

    let first = s.ask(&ada, Request::RunCheck(Checks::One(check("both"))));
    let again = s.ask(&ada, Request::RunCheck(Checks::One(check("both"))));
    let bobs = s.ask(&bob, Request::RunCheck(Checks::One(check("both"))));

    assert_eq!(first.news, vec![nearby(&bob)]);
    assert_eq!(again.news, vec![]);
    assert_eq!(
        bobs.news,
        vec![nearby(&ada)],
        "bob is told once, and ada not again"
    );
    assert_eq!(s.ask(&ada, Request::State).news, vec![]);
}

#[test]
fn agents_near_each_other_are_told_again_when_one_comes_back_with_new_work() {
    let s = setup();
    let (ada, bob) = (agent("ada"), agent("bob"));
    s.work(&ada, "a.txt", "a2");
    s.work(&bob, "b.txt", "b2");
    s.ask(&ada, Request::RunCheck(Checks::One(check("both"))));
    s.ask(&bob, Request::State);
    s.landed(&bob);
    s.work(&bob, "b.txt", "b3");

    let ran = s.ask(&bob, Request::RunCheck(Checks::One(check("both"))));

    let nearby = |with: &AgentName| News::Nearby {
        check: check("both"),
        with: vec![with.clone()],
    };
    assert_eq!(ran.news, vec![nearby(&ada)]);
    assert_eq!(s.ask(&ada, Request::State).news, vec![nearby(&bob)]);
}

#[test]
fn agents_near_each_other_are_told_on_the_next_run_when_keeping_the_news_failed() {
    let s = setup();
    let (ada, bob) = (agent("ada"), agent("bob"));
    s.work(&ada, "a.txt", "a2");
    s.work(&bob, "b.txt", "b2");
    s.news.fail_once.store(true, Ordering::SeqCst);
    let run = || {
        s.flow
            .handle(&ada, Request::RunCheck(Checks::One(check("both"))))
    };
    assert!(run().is_err());

    let ran = run().unwrap();

    let nearby = |with: &AgentName| News::Nearby {
        check: check("both"),
        with: vec![with.clone()],
    };
    assert_eq!(ran.news, vec![nearby(&bob)]);
    assert_eq!(s.ask(&bob, Request::State).news, vec![nearby(&ada)]);
}

#[test]
fn scenario_5_a_wait_with_nothing_to_tell_ends_with_no_news_and_can_be_asked_again() {
    let s = setup();
    let flow = Flow::new(s.stand_ins.parts.clone())
        .unwrap()
        .with_wait_limit(Duration::from_millis(20));
    let (ada, bob) = (agent("ada"), agent("bob"));

    assert_eq!(
        flow.handle(&ada, Request::WaitForNews).unwrap(),
        Reply {
            answer: Answer::News(vec![]),
            news: vec![],
        }
    );

    // Asked again once there is news, the wait is answered with it.
    for who in [&ada, &bob] {
        flow.handle(who, Request::StartWork).unwrap();
        s.stand_ins
            .files
            .edit_and_commit(who, "x.txt", &who.0)
            .unwrap();
    }
    flow.handle(&ada, Request::Done(vec![])).unwrap();
    flow.handle(&bob, Request::Done(vec![])).unwrap();
    assert_eq!(
        flow.handle(&ada, Request::WaitForNews).unwrap().answer,
        Answer::News(vec![News::Clash {
            files: vec!["x.txt".to_string()],
            with: vec![bob.clone()],
        }])
    );
}

#[test]
fn a_new_name_in_a_folder_a_check_only_passed_through_names_no_one_in_a_failure() {
    let s = passing_through_docs();
    let (ada, bob) = (agent("ada"), agent("bob"));
    s.work(&ada, "c.txt", "c2");
    s.work(&bob, "docs/b.txt", "b");
    s.landed(&bob);
    s.stand_ins.runner.fail("c");

    let ada_told = s.ask(&ada, Request::Done(vec![]));

    // Bob only added a name to a folder the check passed through, which cannot change what the check did.
    assert_eq!(
        ada_told.answer,
        Answer::CheckFailed {
            check: check("c"),
            printed: "c failed".to_string(),
            with: vec![],
        }
    );
    assert_eq!(s.ask(&bob, Request::State).news, vec![]);
}

#[test]
fn a_new_name_in_a_folder_a_check_only_passed_through_is_not_near() {
    let s = passing_through_docs();
    let (ada, bob) = (agent("ada"), agent("bob"));
    s.work(&ada, "c.txt", "c2");
    s.work(&bob, "docs/b.txt", "b");

    let ran = s.ask(&ada, Request::RunCheck(Checks::One(check("c"))));

    assert_eq!(ran.news, vec![]);
    assert_eq!(s.ask(&bob, Request::State).news, vec![]);
}
