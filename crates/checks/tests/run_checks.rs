// An agent's checks run through the helper and kept by their inputs, on real
// repositories in both formats (LAND-5).
#![cfg(target_os = "linux")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use landfall_checks::FolderChecks;
use landfall_core::stand_in::{StandInNews, StandInResults, StandInWork};
use landfall_core::{
    AgentName, Answer, CheckAnswer, CheckName, Checks, CommitId, Flow, Folder, GitWork, Parts,
    Request,
};
use landfall_folder::LinuxFolders;
use landfall_git::Git;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=Agent",
            "-c",
            "user.email=agent@example.com",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn scratch() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "checks-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A server holding a repository in `format` that lists two checks one by one
/// and two more through a list command, each noting its run in a file outside
/// every folder, and a flow over it with real folders and the helper's runner.
struct Setup {
    flow: Flow,
    runs: PathBuf,
    root: PathBuf,
}

impl Setup {
    fn new(format: &str) -> Self {
        Setup::with(format, |source, note| {
            fs::create_dir_all(source.join("tests")).unwrap();
            fs::write(
                source.join("landfall.toml"),
                format!(
                    "[checks]\n\
                     good = \"echo good >> {note}; cat a.txt; cat fixed 2>/dev/null || true\"\n\
                     bad = \"echo bad >> {note}; cat fixed 2>/dev/null || {{ echo broken; exit 1; }}\"\n\
                     \n\
                     [checks_from]\n\
                     list = \"ls tests\"\n\
                     run = 'echo $1 >> {note}; sh \"tests/$1\"'\n"
                ),
            )
            .unwrap();
            fs::write(source.join("a.txt"), "first\n").unwrap();
            fs::write(source.join("b.txt"), "unread\n").unwrap();
            fs::write(source.join("tests/one.sh"), "echo one\n").unwrap();
            fs::write(source.join("tests/two.sh"), "echo two\n").unwrap();
        })
    }

    /// The same server, its first commit holding what `write` puts in the
    /// source given the file each check notes its runs in.
    fn with(format: &str, write: impl FnOnce(&Path, &str)) -> Self {
        let place = scratch();
        let source = place.join("source");
        let runs = place.join("runs");
        fs::create_dir_all(&source).unwrap();
        git(
            &source,
            &[
                "init",
                "-q",
                "-b",
                "main",
                &format!("--object-format={format}"),
            ],
        );
        write(&source, &runs.display().to_string());
        git(&source, &["add", "-A"]);
        git(&source, &["commit", "-q", "-m", "first"]);
        let server = place.join("server");
        git(&place, &["clone", "-q", "--bare", "source", "server"]);
        let root = place.join("agents");
        let files = Arc::new(LinuxFolders::new(server.to_string_lossy(), &root));
        let parts = Parts {
            git: Arc::new(Git::open(&server, "main").unwrap()),
            results: Arc::new(StandInResults::default()),
            files: files.clone(),
            runner: Arc::new(FolderChecks::new(files)),
            news: Arc::new(StandInNews::default()),
            work: Arc::new(StandInWork::default()),
        };
        Setup {
            flow: Flow::new(parts).unwrap(),
            runs,
            root,
        }
    }

    fn ask(&self, agent: &AgentName, request: Request) -> Answer {
        self.flow.handle(agent, request).unwrap().answer
    }

    fn start(&self, agent: &AgentName) -> (PathBuf, Vec<CheckName>) {
        match self.ask(agent, Request::StartWork) {
            Answer::Started {
                folder: Folder(folder),
                checks,
            } => (PathBuf::from(folder), checks),
            other => panic!("start work answered {other:?}"),
        }
    }

    fn run(&self, agent: &AgentName, name: &str) -> CheckAnswer {
        match self.ask(agent, Request::RunCheck(Checks::One(check(name)))) {
            Answer::Checks(mut answers) if answers.len() == 1 => answers.remove(0),
            other => panic!("run check answered {other:?}"),
        }
    }

    /// Every check run so far, in order, by any agent.
    fn runs(&self) -> Vec<String> {
        fs::read_to_string(&self.runs)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

fn check(name: &str) -> CheckName {
    CheckName(name.to_string())
}

/// What the bad check prints, after the line that names the PATH and locale it ran with.
fn broken() -> String {
    let named = |name: &str| {
        std::env::var(name).map_or_else(
            |_| format!("{name} is not set"),
            |value| format!("{name}={value}"),
        )
    };
    format!(
        "This check ran with the helper's {}, {}, {}.\nbroken\n",
        named("PATH"),
        named("LANG"),
        named("LC_ALL")
    )
}

fn answer(name: &str, passed: bool, already_known: bool, printed: &str) -> CheckAnswer {
    CheckAnswer {
        check: check(name),
        passed,
        already_known,
        printed: printed.to_string(),
    }
}

#[test]
fn checks_run_in_the_folder_and_are_kept_by_their_inputs_on_sha1_and_sha256() {
    for format in ["sha1", "sha256"] {
        runs_listed_checks_and_answers_from_what_is_kept(&Setup::new(format));
        lands_with_checks_run_on_the_merged_files(&Setup::new(format));
    }
}

fn runs_listed_checks_and_answers_from_what_is_kept(setup: &Setup) {
    let ada = AgentName("ada".into());
    let (folder, checks) = setup.start(&ada);
    // Scenarios 1 and 2: the checks listed one by one, then the names the list command printed.
    assert_eq!(checks, ["bad", "good", "one.sh", "two.sh"].map(check));
    assert_eq!(
        setup.run(&ada, "two.sh"),
        answer("two.sh", true, false, "two\n")
    );
    assert_eq!(setup.runs(), ["two.sh"]);
    assert_eq!(
        setup.run(&ada, "good"),
        answer("good", true, false, "first\n")
    );
    assert_eq!(
        setup.run(&ada, "bad"),
        answer("bad", false, false, &broken())
    );

    // Scenario 4: a pass is answered from what is kept with nothing run, and a failure runs again.
    assert_eq!(setup.run(&ada, "good"), answer("good", true, true, ""));
    assert_eq!(
        setup.run(&ada, "bad"),
        answer("bad", false, false, &broken())
    );
    assert_eq!(setup.runs(), ["two.sh", "good", "bad", "bad"]);

    // Scenario 3: the result is kept under what the check read, and nothing else.
    fs::write(folder.join("b.txt"), "changed\n").unwrap();
    assert_eq!(setup.run(&ada, "good"), answer("good", true, true, ""));
    fs::write(folder.join("a.txt"), "second\n").unwrap();
    assert_eq!(
        setup.run(&ada, "good"),
        answer("good", true, false, "second\n")
    );
    let edited = fs::read_to_string(folder.join("landfall.toml"))
        .unwrap()
        .replace("cat a.txt", "cat a.txt b.txt");
    fs::write(folder.join("landfall.toml"), edited).unwrap();
    assert_eq!(
        setup.run(&ada, "good"),
        answer("good", true, false, "second\nchanged\n")
    );

    // Scenario 5: every check gets one answer, and only those not known run; good is known since its last run.
    let before = setup.runs().len();
    assert_eq!(
        setup.ask(&ada, Request::RunCheck(Checks::Every)),
        Answer::Checks(vec![
            answer("bad", false, false, &broken()),
            answer("good", true, true, ""),
            answer("one.sh", true, false, "one\n"),
            answer("two.sh", true, false, "two\n"),
        ])
    );
    // The settings file changed since two.sh ran, so two.sh runs again too.
    assert_eq!(setup.runs()[before..], ["bad", "one.sh", "two.sh"]);
}

#[test]
fn a_check_that_rewrites_what_it_read_runs_again_on_the_rewritten_files() {
    for format in ["sha1", "sha256"] {
        let setup = Setup::new(format);
        let ada = AgentName("ada".into());
        let (folder, _) = setup.start(&ada);
        let note = setup.runs.display();
        let settings = fs::read_to_string(folder.join("landfall.toml"))
            .unwrap()
            .replace(
                "[checks]\n",
                &format!(
                    "[checks]\ntidy = \"echo tidy >> {note}; cat a.txt; echo tidied > a.txt\"\n"
                ),
            );
        fs::write(folder.join("landfall.toml"), settings).unwrap();
        assert_eq!(
            setup.run(&ada, "tidy"),
            answer("tidy", true, false, "first\n")
        );
        // The pass is kept under a.txt as the check found it, so the bytes it wrote have never been checked.
        assert_eq!(
            setup.run(&ada, "tidy"),
            answer("tidy", true, false, "tidied\n")
        );
        // That second run found the bytes it wrote, so they are known now.
        assert_eq!(setup.run(&ada, "tidy"), answer("tidy", true, true, ""));
        assert_eq!(setup.runs(), ["tidy", "tidy"]);
    }
}

fn lands_with_checks_run_on_the_merged_files(setup: &Setup) {
    let (ada, bob) = (AgentName("ada".into()), AgentName("bob".into()));
    let (ada_folder, _) = setup.start(&ada);
    let (bob_folder, _) = setup.start(&bob);

    // Scenario 6: nothing is known for Bob's merge, so the helper runs every check on the files the server sent.
    fs::write(bob_folder.join("fixed"), "bob\n").unwrap();
    fs::write(bob_folder.join("tests/three.sh"), "echo three\n").unwrap();
    assert!(matches!(
        setup.ask(&bob, Request::Done(hand_in(setup, &bob, &bob_folder))),
        Answer::Landed { .. }
    ));
    assert_eq!(
        setup.runs(),
        ["bad", "good", "one.sh", "three.sh", "two.sh"]
    );

    // Ada's merge holds Bob's files, which her folder lacks, and only the check her change reaches runs on it.
    fs::write(ada_folder.join("a.txt"), "ada\n").unwrap();
    assert!(!ada_folder.join("fixed").exists());
    assert!(matches!(
        setup.ask(&ada, Request::Done(hand_in(setup, &ada, &ada_folder))),
        Answer::Landed { .. }
    ));
    assert_eq!(setup.runs()[5..], ["good"]);
    let merged = setup.root.join(".landing/ada");
    assert_eq!(fs::read_to_string(merged.join("a.txt")).unwrap(), "ada\n");
    assert!(merged.join("fixed").exists());

    // Good also read Bob's file, which only the merge holds, so this finds it known only if it ran on the merge.
    let carol = AgentName("carol".into());
    setup.start(&carol);
    assert_eq!(
        setup.ask(&carol, Request::RunCheck(Checks::Every)),
        Answer::Checks(
            ["bad", "good", "one.sh", "three.sh", "two.sh"]
                .map(|name| answer(name, true, true, ""))
                .to_vec()
        )
    );
    assert_eq!(setup.runs().len(), 6);
}

/// Commits everything in the agent's folder and makes the git pack it hands in with "I am done".
fn hand_in(setup: &Setup, agent: &AgentName, folder: &Path) -> Vec<u8> {
    let start = CommitId(git(folder, &["rev-parse", "HEAD"]));
    git(folder, &["add", "-A"]);
    git(folder, &["commit", "-q", "-m", "the agent's work"]);
    let work = CommitId(git(folder, &["rev-parse", "HEAD"]));
    Git::open(&setup.root.join(".landfall").join(&agent.0), "main")
        .unwrap()
        .pack(&work, Some(&start))
        .unwrap()
}

#[test]
fn a_rust_project_built_by_one_agent_is_known_to_another_on_sha1_and_sha256() {
    for format in ["sha1", "sha256"] {
        let setup = Setup::with(format, |source, note| {
            fs::create_dir_all(source.join("src")).unwrap();
            // With no doc tests, a warm run that rebuilds only the outside test never opens src/lib.rs.
            fs::write(
                source.join("Cargo.toml"),
                "[workspace]\n\n[package]\nname = \"tiny\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\ndoctest = false\n",
            )
            .unwrap();
            fs::write(source.join("src/lib.rs"), lib(1)).unwrap();
            fs::create_dir_all(source.join("tests")).unwrap();
            fs::write(source.join("tests/it.rs"), it(1)).unwrap();
            fs::write(source.join(".gitignore"), "/target\n").unwrap();
            fs::write(
                source.join("landfall.toml"),
                format!(
                    "[checks]\ntest = \"echo test >> {note}; unset CARGO_TARGET_DIR; cargo test --offline -q 2>&1\"\n"
                ),
            )
            .unwrap();
            let locked = Command::new("cargo")
                .args(["generate-lockfile", "--offline"])
                .current_dir(source)
                .status()
                .unwrap();
            assert!(locked.success());
        });
        let (ada, bob) = (AgentName("ada".into()), AgentName("bob".into()));
        let (folder, _) = setup.start(&ada);
        let ran = |agent: &AgentName| {
            let answer = setup.run(agent, "test");
            assert!(answer.passed, "{}", answer.printed);
            answer.already_known
        };
        assert!(!ran(&ada));
        // Only the outside test changes, so the warm run builds it alone and only looks at src/lib.rs.
        fs::write(folder.join("tests/it.rs"), it(2)).unwrap();
        assert!(!ran(&ada));
        // Scenario 3: the source that warm run only looked at has new content, so the check runs.
        fs::write(folder.join("src/lib.rs"), lib(2)).unwrap();
        assert!(!ran(&ada));
        assert!(folder.join("target").is_dir());
        assert_eq!(setup.runs(), ["test", "test", "test"]);

        // Scenarios 1 and 2: the warm result is kept under the sources alone, so the lander on the merged commit finds it.
        assert!(matches!(
            setup.ask(&ada, Request::Done(hand_in(&setup, &ada, &folder))),
            Answer::Landed { .. }
        ));
        assert_eq!(
            setup.runs(),
            ["test", "test", "test"],
            "the check ran again at landing"
        );

        // Scenario 5: another agent on a fresh folder at Ada's commit finds it known, and nothing runs.
        let (fresh, _) = setup.start(&bob);
        assert!(!fresh.join("target").exists());
        assert!(ran(&bob), "{format}: the check ran again on a fresh folder");
        assert_eq!(setup.runs(), ["test", "test", "test"]);
    }
}

/// A library whose one test checks that it answers `n`.
fn lib(n: u32) -> String {
    format!(
        "pub fn answer() -> u32 {{ {n} }}\n\n#[test]\nfn answers() {{ assert_eq!(answer(), {n}); }}\n"
    )
}

/// A test outside the library, which cargo builds on its own, numbered `n` so a change shows.
fn it(n: u32) -> String {
    format!("#[test]\nfn outside_{n}() {{ assert!(tiny::answer() > 0); }}\n")
}
