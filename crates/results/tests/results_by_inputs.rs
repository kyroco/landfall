// The results part keeps each check's result by the check and its exact inputs (LAND-4).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use landfall_core::stand_in::StandIns;
use landfall_core::{
    AgentName, Answer, CheckAnswer, CheckName, CheckRun, Checks, Fault, Flow, GitWork, Input,
    Known, Parts, Request, ResultStore,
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
        looked: false,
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
    })
    .unwrap();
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
        flow.handle(&ada, Request::RunCheck(Checks::One(unit())))
            .unwrap()
            .answer,
        Answer::Checks(vec![CheckAnswer {
            check: unit(),
            passed: true,
            already_known: false,
            printed: String::new(),
        }])
    );
    let runs_before = stand_ins.runner.runs().len();
    assert_eq!(
        flow.handle(&bob, Request::RunCheck(Checks::One(unit())))
            .unwrap()
            .answer,
        Answer::Checks(vec![CheckAnswer {
            check: unit(),
            passed: true,
            already_known: true,
            printed: String::new(),
        }])
    );
    assert_eq!(stand_ins.runner.runs().len(), runs_before);
    assert!(matches!(
        flow.handle(&bob, Request::Done(vec![])).unwrap().answer,
        Answer::Landed { .. }
    ));
    assert_eq!(stand_ins.runner.runs().len(), runs_before);

    // Asked straight, on the commit Bob landed, the store says passed.
    let landed = stand_ins.git.tip().unwrap();
    let known = results
        .lookup(&unit(), &mut |path| stand_ins.git.content(&landed, path))
        .unwrap();
    assert!(matches!(known, Known::Passed { .. }));
}

#[test]
fn one_input_that_differs_makes_the_result_not_known() {
    let store = SqliteResults::open(&results_file("one_input_differs")).unwrap();
    store.keep(&unit(), &run(true, first_run(), "")).unwrap();
    assert!(matches!(
        ask(&store, &unit(), &as_first_ran()),
        Known::Passed { .. }
    ));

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
fn a_name_only_looked_at_counts_by_its_content_when_a_file_and_by_its_kind_otherwise() {
    let store = SqliteResults::open(&results_file("looked_at")).unwrap();
    let looked = |path: &str, content: &str| Input {
        looked: true,
        ..input(path, Some(content))
    };
    let inputs = vec![
        looked("config.toml", "file:blob-1"),
        looked("src", "folder:listing-1"),
        looked("current", "link:blob-2"),
    ];
    store.keep(&unit(), &run(true, inputs, "")).unwrap();
    let as_ran = HashMap::from([
        ("config.toml", "file:blob-1"),
        ("src", "folder:listing-1"),
        ("current", "link:blob-2"),
    ]);
    assert!(matches!(
        ask(&store, &unit(), &as_ran),
        Known::Passed { .. }
    ));

    // A folder whose names changed, or a link pointing elsewhere, is still the same kind, so the pass holds.
    let mut same_kinds = as_ran.clone();
    same_kinds.insert("src", "folder:listing-2");
    same_kinds.insert("current", "link:blob-3");
    assert!(matches!(
        ask(&store, &unit(), &same_kinds),
        Known::Passed { .. }
    ));

    // A file whose bytes changed, a name that changed kind, or a name now gone, runs the check again.
    let mut bytes_changed = as_ran.clone();
    bytes_changed.insert("config.toml", "file:blob-4");
    let mut became_folder = as_ran.clone();
    became_folder.insert("config.toml", "folder:listing-3");
    let mut became_file = as_ran.clone();
    became_file.insert("src", "file:blob-5");
    let mut gone = as_ran.clone();
    gone.remove("current");
    for now in [bytes_changed, became_folder, became_file, gone] {
        assert_eq!(ask(&store, &unit(), &now), Known::Unknown, "{now:?}");
    }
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
        Known::Failed {
            printed: "test add ... FAILED\n1 failed".to_string(),
            read: vec![
                input("src", Some("listing-1")),
                input("src/extra.rs", None),
                input("src/lib.rs", Some("blob-1")),
            ],
        }
    );

    // The same inputs, run again, and this time it passed: the stored answer is now passed.
    let mut same_inputs_other_order = first_run();
    same_inputs_other_order.reverse();
    store
        .keep(&unit(), &run(true, same_inputs_other_order, ""))
        .unwrap();
    assert!(matches!(
        ask(&store, &unit(), &as_first_ran()),
        Known::Passed { .. }
    ));
}

#[test]
fn a_pass_is_found_however_many_runs_come_after_it() {
    let store = SqliteResults::open(&results_file("pass_found_later")).unwrap();
    for n in 0..=LATER_RUNS {
        let inputs = vec![input("src/lib.rs", Some(&format!("blob-{n}")))];
        store.keep(&unit(), &run(true, inputs, "")).unwrap();
    }
    let now = HashMap::from([("src/lib.rs", "blob-0")]);
    assert!(matches!(ask(&store, &unit(), &now), Known::Passed { .. }));
}

/// How many runs of each check the tests keep after the one they ask about.
const LATER_RUNS: usize = 400;

#[test]
fn every_check_of_a_new_commit_is_answered_in_under_one_second() {
    // Masthead has 57 checks; each reads at most 43 files, plus the folders it lists.
    // A check reads a slightly different set of files as the code changes, so its runs fall into a few sets.
    const CHECKS: usize = 57;
    const INPUTS: usize = 50;
    const READ_SETS: usize = 20;
    let store = SqliteResults::open(&results_file("new_commit_timing")).unwrap();
    let checks: Vec<CheckName> = (0..CHECKS)
        .map(|n| CheckName(format!("tests/suite-{n}.sh")))
        .collect();
    let paths: Vec<String> = (0..INPUTS).map(|n| format!("src/file-{n}.rs")).collect();
    // Every kept run differs from the new commit in one input, so none answers.
    for check in &checks {
        for kept in 0..LATER_RUNS {
            let mut inputs: Vec<Input> = paths[..INPUTS - 1]
                .iter()
                .map(|path| input(path, Some("same")))
                .collect();
            inputs.push(input(
                &format!("src/extra-{}.rs", kept % READ_SETS),
                Some(&format!("old-{kept}")),
            ));
            store.keep(check, &run(true, inputs, "")).unwrap();
        }
    }
    let now: HashMap<String, String> = paths
        .iter()
        .map(|path| (path.clone(), "same".to_string()))
        .chain((0..READ_SETS).map(|n| (format!("src/extra-{n}.rs"), "new".to_string())))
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
    assert!(matches!(
        ask(&store, &unit(), &as_first_ran()),
        Known::Passed { .. }
    ));
}
