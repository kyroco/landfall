// The results part keeps each check's result by the check and its exact inputs (LAND-4).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use landfall_core::stand_in::StandIns;
use landfall_core::{
    AgentName, Answer, CheckName, CheckRun, Fault, Flow, GitWork, Input, Known, Parts, Request,
    ResultStore,
};
use landfall_results::SqliteResults;

/// A results file of its own for each test, made fresh.
fn results_file(name: &str) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.sqlite"));
    for end in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{end}", path.display()));
    }
    path
}

fn input(path: &str, content: Option<&str>) -> Input {
    Input {
        path: path.to_string(),
        content: content.map(str::to_string),
    }
}

fn run(passed: bool, inputs: Vec<Input>, printed_last: &str) -> CheckRun {
    CheckRun {
        passed,
        inputs,
        printed_last: printed_last.to_string(),
    }
}

/// Asks the store about `check` as if the files now read as `now`; a path not in `now` is missing.
fn ask(store: &SqliteResults, check: &CheckName, now: &HashMap<&str, &str>) -> Known {
    store
        .lookup(check, &mut |path| Ok(now.get(path).map(|c| c.to_string())))
        .unwrap()
}

fn unit() -> CheckName {
    CheckName("unit".to_string())
}

/// What the check read when it ran: a file, a folder's listing, and a path that was not there.
fn first_run() -> Vec<Input> {
    vec![
        input("src/lib.rs", Some("blob-1")),
        input("src", Some("listing-1")),
        input("src/extra.rs", None),
    ]
}

fn as_first_ran() -> HashMap<&'static str, &'static str> {
    HashMap::from([
        ("src/lib.rs", "blob-1"),
        ("src", "listing-1"),
        ("README.md", "anything"),
    ])
}

#[test]
fn a_passed_check_is_found_again_from_any_commit_and_any_agent() {
    let stand_ins = StandIns::new(&[("src/lib.rs", "one"), ("README.md", "hello")], &["unit"]);
    let results = Arc::new(SqliteResults::open(&results_file("any_commit_any_agent")).unwrap());
    let flow = Flow::new(Parts {
        results: results.clone(),
        ..stand_ins.parts.clone()
    });
    let (ada, bob) = (AgentName("ada".to_string()), AgentName("bob".to_string()));

    // Ada and Bob each make the same change in commits of their own.
    flow.handle(&ada, Request::StartWork).unwrap();
    flow.handle(&bob, Request::StartWork).unwrap();
    let ada_work = stand_ins
        .files
        .edit_and_commit(&ada, "src/lib.rs", "two")
        .unwrap();
    let bob_work = stand_ins
        .files
        .edit_and_commit(&bob, "src/lib.rs", "two")
        .unwrap();
    assert_ne!(ada_work, bob_work);

    // Ada runs the check; Bob asks for it and then lands, and both times it is answered from the store with nothing run.
    assert_eq!(
        flow.handle(&ada, Request::RunCheck(unit())).unwrap(),
        Answer::CheckRan { passed: true }
    );
    let runs_before = stand_ins.runner.runs().len();
    assert_eq!(
        flow.handle(&bob, Request::RunCheck(unit())).unwrap(),
        Answer::CheckRan { passed: true }
    );
    assert_eq!(stand_ins.runner.runs().len(), runs_before);
    assert!(matches!(
        flow.handle(&bob, Request::Done).unwrap(),
        Answer::Landed { .. }
    ));
    assert_eq!(stand_ins.runner.runs().len(), runs_before);

    // Asked straight, on the commit Bob landed, the store says passed.
    let landed = stand_ins.git.tip().unwrap();
    let known = results
        .lookup(&unit(), &mut |path| stand_ins.git.content(&landed, path))
        .unwrap();
    assert_eq!(known, Known::Passed);
}

#[test]
fn one_input_that_differs_makes_the_result_not_known() {
    let store = SqliteResults::open(&results_file("one_input_differs")).unwrap();
    store.keep(&unit(), &run(true, first_run(), "")).unwrap();
    assert_eq!(ask(&store, &unit(), &as_first_ran()), Known::Passed);

    let mut file_changed = as_first_ran();
    file_changed.insert("src/lib.rs", "blob-2");
    let mut listing_changed = as_first_ran();
    listing_changed.insert("src", "listing-2");
    let mut missing_now_there = as_first_ran();
    missing_now_there.insert("src/extra.rs", "blob-3");
    let mut there_now_missing = as_first_ran();
    there_now_missing.remove("src/lib.rs");
    for now in [
        file_changed,
        listing_changed,
        missing_now_there,
        there_now_missing,
    ] {
        assert_eq!(ask(&store, &unit(), &now), Known::Unknown);
    }
    // Another check never answers for this one.
    assert_eq!(
        ask(&store, &CheckName("lint".to_string()), &as_first_ran()),
        Known::Unknown
    );
}

#[test]
fn a_failed_check_is_answered_with_what_it_printed_until_it_passes() {
    let store = SqliteResults::open(&results_file("failed_then_passed")).unwrap();
    store
        .keep(
            &unit(),
            &run(false, first_run(), "test add ... FAILED\n1 failed"),
        )
        .unwrap();
    assert_eq!(
        ask(&store, &unit(), &as_first_ran()),
        Known::Failed("test add ... FAILED\n1 failed".to_string())
    );

    // The same inputs, run again, and this time it passed: the stored answer is now passed.
    let mut same_inputs_other_order = first_run();
    same_inputs_other_order.reverse();
    store
        .keep(&unit(), &run(true, same_inputs_other_order, ""))
        .unwrap();
    assert_eq!(ask(&store, &unit(), &as_first_ran()), Known::Passed);
}

#[test]
fn only_the_newest_runs_of_a_check_are_kept_so_a_lookup_stays_quick() {
    let store = SqliteResults::open(&results_file("newest_kept")).unwrap();
    let kept_run = |n: usize| {
        run(
            true,
            vec![input("src/lib.rs", Some(&format!("blob-{n}")))],
            "",
        )
    };
    let reads_as = |n: usize| HashMap::from([("src/lib.rs", format!("blob-{n}"))]);
    let ask_n = |n: usize| {
        let now = reads_as(n);
        store
            .lookup(&unit(), &mut |path| Ok(now.get(path).cloned()))
            .unwrap()
    };
    for n in 0..=KEPT_PER_CHECK {
        store.keep(&unit(), &kept_run(n)).unwrap();
    }
    assert_eq!(ask_n(0), Known::Unknown);
    assert_eq!(ask_n(1), Known::Passed);
    assert_eq!(ask_n(KEPT_PER_CHECK), Known::Passed);
}

/// The most runs the results part keeps for one check.
const KEPT_PER_CHECK: usize = 200;

#[test]
fn every_check_of_a_new_commit_is_answered_in_under_one_second() {
    // Masthead has 57 checks; each reads at most 43 files, plus the folders it lists.
    const CHECKS: usize = 57;
    const INPUTS: usize = 50;
    let store = SqliteResults::open(&results_file("new_commit_timing")).unwrap();
    let checks: Vec<CheckName> = (0..CHECKS)
        .map(|n| CheckName(format!("tests/suite-{n}.sh")))
        .collect();
    let paths: Vec<String> = (0..INPUTS).map(|n| format!("src/file-{n}.rs")).collect();
    // As many runs as are ever kept, each differing from the new commit only in its last input, so each is read to the end.
    for check in &checks {
        for kept in 0..KEPT_PER_CHECK {
            let inputs = paths
                .iter()
                .enumerate()
                .map(|(n, path)| {
                    let content = if n + 1 == INPUTS {
                        format!("old-{kept}")
                    } else {
                        "same".to_string()
                    };
                    input(path, Some(&content))
                })
                .collect();
            store.keep(check, &run(true, inputs, "")).unwrap();
        }
    }
    let now: HashMap<String, String> = paths
        .iter()
        .map(|path| (path.clone(), "same".to_string()))
        .collect();
    let mut read = |path: &str| -> Result<Option<String>, Fault> { Ok(now.get(path).cloned()) };

    let started = Instant::now();
    let answers: Vec<Known> = checks
        .iter()
        .map(|check| store.lookup(check, &mut read).unwrap())
        .collect();
    let took = started.elapsed();

    assert_eq!(answers.len(), CHECKS);
    assert!(answers.iter().all(|known| *known == Known::Unknown));
    assert!(
        took < Duration::from_secs(1),
        "57 checks took {took:?} to look up"
    );
    eprintln!("57 checks looked up in {took:?}");
}

#[test]
fn a_result_is_still_there_after_the_server_restarts() {
    let path = results_file("restart");
    {
        let store = SqliteResults::open(&path).unwrap();
        store.keep(&unit(), &run(true, first_run(), "")).unwrap();
    }
    let store = SqliteResults::open(&path).unwrap();
    assert_eq!(ask(&store, &unit(), &as_first_ran()), Known::Passed);
}
