// An agent's checks run through the helper and kept by their inputs, on real
// repositories in both formats (LAND-5).
#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use landfall_checks::FolderChecks;
use landfall_core::stand_in::StandInResults;
use landfall_core::{
    AgentFiles, AgentName, CheckName, CheckRunner, CommitId, Folder, GitWork, Known, Move,
    ResultStore,
};
use landfall_folder::LinuxFolders;
use landfall_git::Git;
use pluck_rust::checks;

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
/// every folder, with real folders, the helper's runner and a store of results.
struct Setup {
    git: Git,
    files: Arc<LinuxFolders>,
    runner: FolderChecks,
    results: StandInResults,
    runs: PathBuf,
    root: PathBuf,
}

impl Setup {
    fn new(format: &str) -> Self {
        Setup::with(format, |source, note| {
            // The good check leaves a program waiting on this pipe, which would read b.txt once let go.
            let made = Command::new("mkfifo").arg(format!("{note}.left")).status();
            assert!(made.unwrap().success());
            fs::create_dir_all(source.join("tests")).unwrap();
            fs::write(
                source.join("landfall.toml"),
                format!(
                    "[checks]\n\
                     good = \"echo good >> {note}; (cat {note}.left > /dev/null; cat b.txt) & cat a.txt; cat fixed 2>/dev/null || true\"\n\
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
        Setup {
            git: Git::open(&server, "main").unwrap(),
            runner: FolderChecks::new(files.clone()),
            files,
            results: StandInResults::default(),
            runs,
            root,
        }
    }

    fn start(&self, agent: &AgentName) -> (PathBuf, Vec<CheckName>) {
        let Folder(folder) = self.files.give(agent, &self.git.tip().unwrap()).unwrap();
        (PathBuf::from(folder), self.runner.checks(agent).unwrap())
    }

    /// Looks `name` up with the folder as it is now, and runs it only when no pass is kept, as the helper does.
    fn run(&self, agent: &AgentName, name: &str) -> CheckAnswer {
        let known = self
            .results
            .lookup(&check(name), &mut |path| self.files.content(agent, path))
            .unwrap();
        if let Known::Passed { .. } = known {
            return answer(name, true, true, "");
        }
        let run = self.runner.run_in_folder(agent, &check(name)).unwrap();
        self.results.keep(&check(name), &run).unwrap();
        answer(name, run.passed, false, &run.printed_last)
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
    failed("broken\n")
}

/// What a failed check that printed `printed` answers with, after the line that names the PATH and locale it ran with.
fn failed(printed: &str) -> String {
    let named = |name: &str| {
        std::env::var(name).map_or_else(
            |_| format!("{name} is not set"),
            |value| format!("{name}={value}"),
        )
    };
    format!(
        "This check ran with the helper's {}, {}, {}.\n{printed}",
        named("PATH"),
        named("LANG"),
        named("LC_ALL")
    )
}

/// How one check went, and whether a kept pass answered it with nothing run.
#[derive(Debug, PartialEq, Eq)]
struct CheckAnswer {
    check: CheckName,
    passed: bool,
    already_known: bool,
    printed: String,
}

fn answer(name: &str, passed: bool, already_known: bool, printed: &str) -> CheckAnswer {
    CheckAnswer {
        check: check(name),
        passed,
        already_known,
        printed: printed.to_string(),
    }
}

#[checks(<FolderChecks as CheckRunner>::checks, <FolderChecks as CheckRunner>::run_in_folder, <LinuxFolders as AgentFiles>::run)]
#[test]
fn checks_run_in_the_folder_and_are_kept_by_their_inputs_on_sha1_and_sha256() {
    for format in ["sha1", "sha256"] {
        runs_listed_checks_and_answers_from_what_is_kept(&Setup::new(format));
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
    // The good check leaves a program running that holds what it prints open, and is answered once its shell ends (LAND-139).
    assert_eq!(
        setup.run(&ada, "good"),
        answer("good", true, false, "first\n")
    );
    // That program was stopped, so it cannot read b.txt after its result was kept: its pipe has no reader left.
    let left = fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(setup.runs.with_extension("left"));
    assert_eq!(left.unwrap_err().raw_os_error(), Some(libc::ENXIO));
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
    // The settings file changed since two.sh ran, so two.sh runs again too.
    assert_eq!(
        setup.run(&ada, "two.sh"),
        answer("two.sh", true, false, "two\n")
    );

    // LAND-144: the settings file is edited while a check runs, so its pass is kept under the file as it was when the run started.
    let gate = setup.runs.with_extension("gate");
    let made = Command::new("mkfifo").arg(&gate).status().unwrap();
    assert!(made.success());
    fs::write(
        folder.join("tests/gate.sh"),
        format!("cat {} > /dev/null\necho gate\n", gate.display()),
    )
    .unwrap();
    std::thread::scope(|scope| {
        let running = scope.spawn(|| setup.run(&ada, "gate.sh"));
        // Opening the pipe waits until the check has opened its other end, so the check is running.
        let open = fs::OpenOptions::new().write(true).open(&gate).unwrap();
        let edited = fs::read_to_string(folder.join("landfall.toml"))
            .unwrap()
            .replace("sh \"tests/$1\"'", "echo edited; exit 1'");
        fs::write(folder.join("landfall.toml"), edited).unwrap();
        drop(open);
        assert_eq!(
            running.join().unwrap(),
            answer("gate.sh", true, false, "gate\n")
        );
    });
    // The edited command has never run, so it runs now.
    assert_eq!(
        setup.run(&ada, "gate.sh"),
        answer("gate.sh", false, false, &failed("edited\n"))
    );

    // A check that opens the settings file after the edit read another file than its command came from, so nothing is kept.
    let gated = format!(
        "cat {} > /dev/null; cat landfall.toml > /dev/null; echo gated",
        gate.display()
    );
    let settings = fs::read_to_string(folder.join("landfall.toml"))
        .unwrap()
        .replace("[checks]\n", &format!("[checks]\ngated = \"{gated}\"\n"));
    fs::write(folder.join("landfall.toml"), settings).unwrap();
    std::thread::scope(|scope| {
        let running = scope.spawn(|| setup.runner.run_in_folder(&ada, &check("gated")));
        let open = fs::OpenOptions::new().write(true).open(&gate).unwrap();
        let edited = fs::read_to_string(folder.join("landfall.toml"))
            .unwrap()
            .replace(&gated, "echo edited; exit 1");
        fs::write(folder.join("landfall.toml"), edited).unwrap();
        drop(open);
        assert!(running.join().unwrap().is_err());
    });
    assert_eq!(
        setup.run(&ada, "gated"),
        answer("gated", false, false, &failed("edited\n"))
    );

    // A name a check only looked at, changed from outside while it runs, is named as the check saw it,
    // and one it then opens is named as it read it (ADR-0010).
    fs::write(folder.join("flag"), "here\n").unwrap();
    fs::write(folder.join("flag2"), "one\n").unwrap();
    fs::write(folder.join("flag3"), "one\n").unwrap();
    fs::create_dir(folder.join("d")).unwrap();
    fs::write(folder.join("d/x"), "x\n").unwrap();
    let wait = format!("cat {} > /dev/null", gate.display());
    let settings = fs::read_to_string(folder.join("landfall.toml")).unwrap().replace(
        "[checks]\n",
        &format!(
            "[checks]\nflagged = \"test -f flag || exit 1; {wait}\"\nopened = \"test -f flag2; {wait}; cat flag2\"\nrenamed = \"test -f flag3; {wait}; echo mine > t; mv t flag3; cat flag3\"\nlisted = \"test -d d; {wait}; touch d/y; ls d\"\n"
        ),
    );
    fs::write(folder.join("landfall.toml"), settings).unwrap();
    let while_running = |name: &str, change: &dyn Fn()| {
        std::thread::scope(|scope| {
            let running = scope.spawn(|| setup.run(&ada, name));
            let open = fs::OpenOptions::new().write(true).open(&gate).unwrap();
            change();
            drop(open);
            running.join().unwrap()
        })
    };
    assert_eq!(
        while_running("flagged", &|| fs::remove_file(folder.join("flag")).unwrap()),
        answer("flagged", true, false, "")
    );
    // flag is gone now, so the check runs, and fails.
    assert_eq!(
        setup.run(&ada, "flagged"),
        answer("flagged", false, false, &failed(""))
    );
    assert_eq!(
        while_running("opened", &|| fs::write(folder.join("flag2"), "two\n")
            .unwrap()),
        answer("opened", true, false, "two\n")
    );
    assert_eq!(setup.run(&ada, "opened"), answer("opened", true, true, ""));
    // A check that replaces a name it only looked at, after a change from outside, then reads its own bytes:
    // the name is still kept as the check found it, so those bytes have never been checked.
    assert_eq!(
        while_running("renamed", &|| fs::write(folder.join("flag3"), "two\n")
            .unwrap()),
        answer("renamed", true, false, "mine\n")
    );
    // It waits on the pipe again when it runs, so the pipe's other end is opened apart, and left waiting when it does not run.
    let other_end = gate.clone();
    std::thread::spawn(move || drop(fs::OpenOptions::new().write(true).open(other_end)));
    assert_eq!(
        setup.run(&ada, "renamed"),
        answer("renamed", true, false, "mine\n")
    );
    // A folder a check only looked at, given a name from outside, then one by the check, which lists it:
    // the folder is kept as it was just before the check's own change, so with both names gone it runs again.
    assert_eq!(
        while_running("listed", &|| fs::write(folder.join("d/z"), "z\n").unwrap()),
        answer("listed", true, false, "x\ny\nz\n")
    );
    fs::remove_file(folder.join("d/y")).unwrap();
    fs::remove_file(folder.join("d/z")).unwrap();
    let other_end = gate.clone();
    std::thread::spawn(move || drop(fs::OpenOptions::new().write(true).open(other_end)));
    assert_eq!(
        setup.run(&ada, "listed"),
        answer("listed", true, false, "x\ny\n")
    );
}

#[checks(<LinuxFolders as AgentFiles>::run)]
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

/// Commits everything in the agent's folder and puts it on the shared branch.
fn land(setup: &Setup, agent: &AgentName, folder: &Path) {
    let start = CommitId(git(folder, &["rev-parse", "HEAD"]));
    git(folder, &["add", "-A"]);
    git(folder, &["commit", "-q", "-m", "the agent's work"]);
    let work = CommitId(git(folder, &["rev-parse", "HEAD"]));
    let pack = Git::open(&setup.root.join(".landfall").join(&agent.0), "main")
        .unwrap()
        .pack(&work, Some(&start))
        .unwrap();
    setup.git.take_in(&pack).unwrap();
    assert_eq!(setup.git.move_shared(&start, &work).unwrap(), Move::Moved);
}

#[checks(<LinuxFolders as AgentFiles>::run, landfall_core::counted)]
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

        // The warm result is kept under the sources alone.
        land(&setup, &ada, &folder);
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
