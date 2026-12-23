// Agents hand work in on their own branches of the repository's remote, and
// the server, started with plain `start` in a clone, lands it and writes the
// answer back there (LAND-33, LAND-35, ADR-0024, ADR-0026). A local bare
// repository stands in for GitHub, and each agent is a plain clone that
// pushes with git.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use landfall_core::{CheckName, Known, ResultStore};
use landfall_door::remote::{CLAIM, HAND_IN, HandIn, RED, RELEASE, Reported};
use landfall_door::wire::{Ran, RedTold, Said, Told};

const SERVER: &str = env!("CARGO_BIN_EXE_landfall-server");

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
        "remote-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A remote standing in for GitHub, holding a repository in `format` whose one
/// check prints a.txt and fails when it says "bad", and the owner's clone of it
/// the server runs in.
struct Remote {
    place: PathBuf,
    github: PathBuf,
    server: PathBuf,
    serving: Option<Child>,
}

impl Remote {
    fn new(format: &str) -> Self {
        let place = scratch();
        let source = place.join("source");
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
        fs::write(
            source.join("landfall.toml"),
            "[checks]\ngood = \"cat a.txt; ! grep -q bad a.txt\"\n",
        )
        .unwrap();
        fs::write(source.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        git(&source, &["add", "-A"]);
        git(&source, &["commit", "-q", "-m", "first"]);
        git(&place, &["clone", "-q", "--bare", "source", "github"]);
        // The owner's own clone, with the default branch checked out, as a person has it.
        git(&place, &["clone", "-q", "github", "server"]);
        // A stand-in claude that is not signed in, so no test reaches the real one on this Mac.
        let bin = place.join("bin");
        fs::create_dir_all(&bin).unwrap();
        tool(&bin.join("claude"), "#!/bin/sh\nexit 1\n");
        Remote {
            github: place.join("github"),
            server: place.join("server"),
            place,
            serving: None,
        }
    }

    /// Puts the test scripts `tests`, each a name and its text, on the shared branch, before the server starts.
    fn with_tests(&self, tests: &[(&str, &str)]) {
        let folder = self.place.join("tests");
        git(&self.place, &["clone", "-q", "github", "tests"]);
        for (name, text) in tests {
            fs::write(folder.join(name), text).unwrap();
        }
        git(&folder, &["add", "-A"]);
        git(&folder, &["commit", "-q", "-m", "tests"]);
        git(&folder, &["push", "-q", "origin", "HEAD:main"]);
    }

    fn start(&mut self) {
        self.start_with(&[]);
    }

    /// Starts the server with `envs` set, as the owner types it: no flags.
    /// The stand-in claude in place/bin comes first on its PATH, so it never finds the real one.
    fn start_with(&mut self, envs: &[(&str, &Path)]) {
        self.launch(envs, &[]);
    }

    /// Starts the server with `envs` set and the owner's `flags` after start.
    fn launch(&mut self, envs: &[(&str, &Path)], flags: &[&str]) {
        let own = envs.iter().find(|(name, _)| *name == "PATH").map_or_else(
            || std::env::var_os("PATH").unwrap_or_default(),
            |(_, path)| path.as_os_str().to_os_string(),
        );
        let path = std::env::join_paths(
            std::iter::once(self.place.join("bin")).chain(std::env::split_paths(&own)),
        )
        .unwrap();
        let log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.place.join("server.log"))
            .unwrap();
        let serving = Command::new(SERVER)
            .arg("start")
            .args(flags)
            .current_dir(&self.server)
            .envs(envs.iter().copied())
            .env("PATH", &path)
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        self.serving = Some(serving);
    }

    /// Makes the stand-in claude signed in and keeps each run's arguments and prompt, noting the first branch the prompt names; a stream-json run answers once per turn, and a message that arrives during a turn is taken into that turn, as the real claude does, while any other run runs `on_message` once after its whole prompt, which it can read as `$asked`.
    fn merge_agent(&self, on_message: &str) {
        let starts = self.place.join("agent-starts").display().to_string();
        let args = self.place.join("args.txt").display().to_string();
        let prompt = self.place.join("prompt.txt").display().to_string();
        let learned = self.place.join("setups-learned").display().to_string();
        let answers = self.place.join("setup-answers").display().to_string();
        tool(
            &self.place.join("bin/claude"),
            &format!(
                "#!/bin/sh\n\
                 case \"$1\" in\n\
                 auth) exit 0 ;;\n\
                 esac\n\
                 case \"$*\" in\n\
                 *'\"setup\"'*)\n\
                 cat > /dev/null\n\
                 echo learned >> '{learned}'\n\
                 n=$(wc -l < '{learned}' | tr -d ' ')\n\
                 answer=$(sed -n \"${{n}}p\" '{answers}' 2>/dev/null)\n\
                 [ -n \"$answer\" ] || answer=$(tail -n 1 '{answers}' 2>/dev/null)\n\
                 [ -n \"$answer\" ] || answer='{{\"setup\":\"\",\"read\":[]}}'\n\
                 echo \"{{\\\"type\\\":\\\"result\\\",\\\"subtype\\\":\\\"success\\\",\\\"is_error\\\":false,\\\"result\\\":\\\"done\\\",\\\"structured_output\\\":$answer,\\\"usage\\\":{{\\\"input_tokens\\\":1,\\\"output_tokens\\\":1,\\\"cache_creation_input_tokens\\\":0,\\\"cache_read_input_tokens\\\":0}}}}\"\n\
                 exit 0 ;;\n\
                 esac\n\
                 printf '%s\\n' \"$@\" > '{args}'\n\
                 if grep -qx stream-json '{args}'; then\n\
                 lines=$(mktemp)\n\
                 exec 3<&0\n\
                 cat <&3 > \"$lines\" &\n\
                 catpid=$!\n\
                 handled=0\n\
                 first=1\n\
                 while :; do\n\
                 n=$(wc -l < \"$lines\" | tr -d ' ')\n\
                 if [ \"$n\" -gt \"$handled\" ]; then\n\
                 if [ $first = 1 ]; then\n\
                 sed -n 1p \"$lines\" | grep -o 'claude/[a-z-]*' | head -n 1 >> '{starts}'\n\
                 first=0\n\
                 fi\n\
                 out=$( {on_message} )\n\
                 st=$?\n\
                 now=$(wc -l < \"$lines\" | tr -d ' ')\n\
                 sed -n \"$((handled+1)),$now\"p \"$lines\" >> '{prompt}'\n\
                 handled=$now\n\
                 if [ -n \"$out\" ]; then printf '%s\\n' \"$out\"; fi\n\
                 [ \"$st\" = 0 ] || exit \"$st\"\n\
                 elif kill -0 \"$catpid\" 2>/dev/null; then\n\
                 sleep 0.05\n\
                 elif [ \"$(wc -l < \"$lines\" | tr -d ' ')\" -le \"$handled\" ]; then\n\
                 exit 0\n\
                 fi\n\
                 done\n\
                 else\n\
                 asked=$(cat)\n\
                 printf '%s\\n' \"$asked\" >> '{prompt}'\n\
                 printf '%s\\n' \"$asked\" | grep -o 'claude/[a-z-]*' | head -n 1 >> '{starts}'\n\
                 {on_message}\n\
                 fi\n"
            ),
        );
    }

    fn stop(&mut self) {
        if let Some(mut serving) = self.serving.take() {
            let _ = serving.kill();
            let _ = serving.wait();
        }
    }

    /// The commit a ref of the remote holds, if it has it.
    fn at(&self, name: &str) -> Option<String> {
        let out = Command::new("git")
            .arg("--git-dir")
            .arg(&self.github)
            .args(["rev-parse", "--verify", "-q", name])
            .output()
            .unwrap();
        out.status
            .success()
            .then(|| String::from_utf8(out.stdout).unwrap().trim().to_string())
    }

    /// The log's lines naming `branch` and, when given, the commit `naming`;
    /// each must start with the time the server wrote it.
    fn logged(&self, branch: &str, naming: Option<&str>) -> Vec<String> {
        let log = fs::read_to_string(self.place.join("server.log")).unwrap_or_default();
        let lines: Vec<String> = log
            .lines()
            .filter(|line| line.contains(branch))
            .filter(|line| naming.is_none_or(|commit| line.contains(commit)))
            .map(str::to_string)
            .collect();
        // Each line starts with the date and the time of day, as 2026-12-13 4:12:04 PM.
        let digits = |text: &str, sep: char, parts: usize| {
            let split: Vec<&str> = text.split(sep).collect();
            split.len() == parts
                && split
                    .iter()
                    .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
        };
        for line in &lines {
            let words: Vec<&str> = line.split_whitespace().take(3).collect();
            assert!(
                words.len() == 3
                    && digits(words[0], '-', 3)
                    && digits(words[1], ':', 3)
                    && ["AM", "PM"].contains(&words[2]),
                "{log}"
            );
        }
        lines
    }

    /// The log's lines about the answer to the hand-in `hand_in` on `branch`:
    /// after the one saying it arrived, each line about that branch, which
    /// starts with its name after the time.
    fn told(&self, branch: &str, hand_in: &str) -> Vec<String> {
        assert_eq!(self.logged(branch, Some(hand_in)).len(), 1);
        let about = |line: &String| {
            line.split_once("  ")
                .is_some_and(|(_, said)| said.starts_with(branch))
        };
        // The answer's own line is written once its push is done, so it may come just after the answer is seen.
        let answered = |line: &String| {
            let said = line.split_once("  ").map_or("", |(_, said)| said);
            let clashed = said.starts_with(&format!("{branch} clashed with"))
                && !said.contains("a merge agent started");
            ["landed as", "was refused:"]
                .iter()
                .any(|told| said.starts_with(&format!("{branch} {told}")))
                || clashed
        };
        polled(&self.place.join("server.log"), "told", || {
            let lines: Vec<String> = self
                .logged(branch, None)
                .into_iter()
                .filter(about)
                .collect();
            lines.iter().any(answered).then_some(lines)
        })
    }

    /// The one log line about the answer to the hand-in `hand_in` on `branch`,
    /// which must say `which` answer it was.
    fn told_once(&self, branch: &str, hand_in: &str, which: &str) {
        let told = self.told(branch, hand_in);
        assert!(told.len() == 1 && told[0].contains(which), "{told:?}");
    }

    /// An agent's clone of the remote, on a branch of its own named `branch`.
    fn agent(&self, branch: &str) -> PathBuf {
        let folder = self.place.join(branch.replace('/', "-"));
        git(
            &self.place,
            &["clone", "-q", "github", folder.to_str().unwrap()],
        );
        git(&folder, &["switch", "-q", "-c", branch]);
        folder
    }

    /// Waits for the answer on the remote to the hand-in commit `hand_in` of `branch`.
    fn answer(&self, branch: &str, hand_in: &str) -> Told {
        serde_json::from_value::<Said>(self.answer_json(branch, hand_in))
            .unwrap()
            .answer
    }

    /// The same answer, as the JSON the server wrote.
    fn answer_json(&self, branch: &str, hand_in: &str) -> serde_json::Value {
        let answers = format!("refs/landfall/answers/{branch}");
        let started = Instant::now();
        loop {
            if self.at(&answers).is_some() {
                let shown = git(
                    &self.github,
                    &["log", "-1", "--format=%P%n%s%n%b", &answers],
                );
                let mut lines = shown.splitn(3, '\n');
                let parent = lines.next().unwrap();
                let subject = lines.next().unwrap();
                // A taken commit names the hand-in too, but it is not the answer, so the wait goes on.
                if parent == hand_in && subject == "landfall: answer" {
                    return serde_json::from_str(lines.next().unwrap()).unwrap();
                }
            }
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "no answer to {branch}: {}",
                fs::read_to_string(self.place.join("server.log")).unwrap_or_default()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Waits until the server has written on the remote that it has the hand-in `hand_in` of `branch` and is still landing it.
    fn taken(&self, branch: &str, hand_in: &str) {
        let answers = format!("refs/landfall/answers/{branch}");
        let started = Instant::now();
        loop {
            if self.at(&answers).is_some() {
                let shown = git(&self.github, &["log", "-1", "--format=%P%n%s", &answers]);
                if shown == format!("{hand_in}\nlandfall: taken") {
                    return;
                }
            }
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "no taken commit for {branch}: {}",
                fs::read_to_string(self.place.join("server.log")).unwrap_or_default()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Commits `text` into `file` in the agent's folder.
fn change(folder: &Path, file: &str, text: &str) {
    fs::write(folder.join(file), text).unwrap();
    git(folder, &["add", "-A"]);
    git(folder, &["commit", "-q", "-m", &format!("change {file}")]);
}

/// Hands the agent's work in with `reported`, as LAND-34's agent does, and gives the hand-in commit.
fn hand_in(folder: &Path, branch: &str, reported: Vec<Reported>) -> String {
    let commit = hand_in_commit(folder, "HEAD", reported);
    git(
        folder,
        &[
            "push",
            "-q",
            "origin",
            &format!("+{commit}:refs/heads/{branch}"),
        ],
    );
    commit
}

/// The hand-in commit for the work at `work` in `folder`, with `reported`, not yet pushed.
fn hand_in_commit(folder: &Path, work: &str, reported: Vec<Reported>) -> String {
    let body = serde_json::to_string(&HandIn { results: reported }).unwrap();
    git(
        folder,
        &[
            "commit-tree",
            &format!("{work}^{{tree}}"),
            "-p",
            work,
            "-m",
            HAND_IN,
            "-m",
            &body,
        ],
    )
}

/// How many times the server looked at the remote for hand-ins, from the point
/// `from` of the git trace at `trace` to its next push, and whether it pushed.
fn looks(trace: &Path, from: usize) -> (usize, bool) {
    let events = fs::read_to_string(trace).unwrap_or_default();
    let mut looks = 0;
    for line in events[from..].lines() {
        let event: serde_json::Value = serde_json::from_str(line).unwrap();
        if event["event"] != "start" {
            continue;
        }
        let argv: Vec<&str> = event["argv"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|word| word.as_str())
            .collect();
        if argv.contains(&"ls-remote") && argv.contains(&"refs/landfall/*") {
            looks += 1;
        } else if argv.contains(&"push") {
            return (looks, true);
        }
    }
    (looks, false)
}

fn landed(told: Told) -> String {
    match told {
        Told::Landed { commit } => commit,
        other => panic!("not landed: {other:?}"),
    }
}

fn lands_and_answers_on_the_remote(format: &str) {
    let mut remote = Remote::new(format);
    // The owner's clone holds a commit on main that was never pushed, handed in or checked, so it must never reach the remote.
    change(&remote.server, "unpushed.txt", "mine\n");
    let before = remote.at("main").unwrap();
    // Git notes every command the server runs, so the test can count its looks at the remote.
    let trace = remote.place.join("trace.json");
    remote.start_with(&[("GIT_TRACE2_EVENT", &trace)]);

    // LAND-35 S1, LAND-33 S1 and S4, LAND-49 S1, LAND-78 S3: a hand-in on the newest shared commit lands within 10 seconds and within one look, on any branch name, and its reported results are kept on the remote; it lists a check it reports no result for, which is neither asked for nor run.
    let one = remote.agent("claude/landing");
    let ran = remote.place.join("ran-on-the-server");
    change(
        &one,
        "landfall.toml",
        &format!(
            "[checks]\ngood = \"cat a.txt; ! grep -q bad a.txt\"\nunreported = \"touch {}\"\n",
            ran.display()
        ),
    );
    change(&one, "b.txt", "new\n");
    let work = git(&one, &["rev-parse", "HEAD"]);
    let a_txt = format!("file:{}", git(&one, &["rev-parse", "HEAD:a.txt"]));
    let reported = Reported {
        check: "good".to_string(),
        ran: Ran {
            passed: true,
            inputs: vec![("a.txt".to_string(), Some(a_txt.clone()), false)],
            printed_last: String::new(),
        },
    };
    // Hand in only once the server has made its first look, so every look counted is one that could see the hand-in.
    let started = Instant::now();
    while looks(&trace, 0).0 == 0 {
        assert!(started.elapsed() < Duration::from_secs(10), "never looked");
        std::thread::sleep(Duration::from_millis(100));
    }
    let traced = fs::read_to_string(&trace).unwrap().len();
    let pushed = Instant::now();
    let handed = hand_in(&one, "claude/landing", vec![reported]);
    let commit = landed(remote.answer("claude/landing", &handed));
    assert!(
        pushed.elapsed() < Duration::from_secs(10),
        "took {:?}",
        pushed.elapsed()
    );
    assert_eq!(looks(&trace, traced), (1, true));
    assert!(!ran.exists(), "the server ran a check");
    // LAND-44 S4: the log says, each with the time, that the hand-in arrived and that it landed as that commit.
    let told = remote.told("claude/landing", &handed);
    assert!(told.len() == 1 && told[0].contains(&commit), "{told:?}");
    let started = Instant::now();
    while remote.at("main").as_deref() != Some(commit.as_str()) {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "main never moved"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(
        git(&remote.github, &["log", "-1", "--format=%P", &commit]),
        format!("{before} {work}")
    );
    assert_eq!(
        git(&remote.github, &["show", &format!("{commit}:b.txt")]),
        "new"
    );
    // LAND-49 S6: the landing's message carries the subjects of the agent's own commits, oldest first.
    let message = git(&remote.github, &["log", "-1", "--format=%B", &commit]);
    let subjects: Vec<&str> = message
        .lines()
        .filter(|line| line.starts_with("change "))
        .collect();
    assert_eq!(
        subjects,
        ["change landfall.toml", "change b.txt"],
        "{message}"
    );
    let kept = remote.place.join("kept.sqlite");
    let bytes = Command::new("git")
        .arg("--git-dir")
        .arg(&remote.github)
        .args(["show", "refs/landfall/results:results.sqlite"])
        .output()
        .unwrap()
        .stdout;
    fs::write(&kept, bytes).unwrap();
    let results = landfall_results::SqliteResults::open(&kept).unwrap();
    let known = results
        .lookup(&CheckName("good".to_string()), &mut |path| {
            Ok((path == "a.txt").then(|| a_txt.clone()))
        })
        .unwrap();
    assert!(matches!(known, Known::Passed { .. }), "{known:?}");

    // LAND-49 S5: a hand-in whose reported check failed on exactly the files it lands with is not looked up and lands.
    let bad = remote.agent("claude/bad");
    change(&bad, "a.txt", "one\nbad\nthree\n");
    let failed = Reported {
        check: "good".to_string(),
        ran: Ran {
            passed: false,
            inputs: vec![(
                "a.txt".to_string(),
                Some(format!("file:{}", git(&bad, &["rev-parse", "HEAD:a.txt"]))),
                false,
            )],
            printed_last: "one\nbad\nthree\n".to_string(),
        },
    };
    let handed = hand_in(&bad, "claude/bad", vec![failed]);
    let bad_landed = landed(remote.answer("claude/bad", &handed));
    assert_eq!(
        git(&remote.github, &["show", &format!("{bad_landed}:a.txt")]),
        "one\nbad\nthree"
    );
    // LAND-44 S5: a hand-in refused gets one line in the log.
    let odd = remote.agent("claude/odd");
    change(&odd, "d.txt", "odd\n");
    let handed = git(
        &odd,
        &[
            "commit-tree",
            "HEAD^{tree}",
            "-p",
            "HEAD",
            "-m",
            HAND_IN,
            "-m",
            "not results",
        ],
    );
    git(
        &odd,
        &[
            "push",
            "-q",
            "origin",
            &format!("{handed}:refs/heads/claude/odd"),
        ],
    );
    assert!(matches!(
        remote.answer("claude/odd", &handed),
        Told::Refused { .. }
    ));
    remote.told_once("claude/odd", &handed, "refused");

    // While the server is stopped, someone moves main ahead with a merge whose first parent is their own line, not Landfall's last landing; it starts again and lands as before.
    remote.stop();
    let someone = remote.agent("someone");
    git(&someone, &["reset", "-q", "--hard", &before]);
    change(&someone, "theirs.txt", "theirs\n");
    git(&someone, &["merge", "-q", "--no-edit", &bad_landed]);
    git(&someone, &["push", "-q", "origin", "HEAD:main"]);
    remote.start();
    let after = remote.agent("claude/after");
    change(&after, "c.txt", "after\n");
    let after_landed =
        landed(remote.answer("claude/after", &hand_in(&after, "claude/after", vec![])));
    // LAND-77 S5, LAND-86 S4: the stand-in claude is not signed in, so every landing stands, none is checked, and each one's note says it was not checked.
    let server_log = remote.place.join("server.log");
    for landing in [&commit, &bad_landed, &after_landed] {
        let note = polled(
            &server_log,
            "the landing's note said it was not checked",
            || note_on(&remote.github, landing),
        );
        assert!(note.starts_with(NOT_CHECKED), "{note}");
    }
}

#[test]
fn a_hand_in_lands_and_is_answered_on_the_remote_sha1() {
    lands_and_answers_on_the_remote("sha1");
}

#[test]
fn a_hand_in_lands_and_is_answered_on_the_remote_sha256() {
    lands_and_answers_on_the_remote("sha256");
}

fn hand_ins_that_clash(format: &str) {
    let mut remote = Remote::new(format);
    let (_, path) = remote.over_ssh();
    remote.start_with(&[
        ("PATH", Path::new(&path)),
        ("SSH_AUTH_SOCK", Path::new(SSH_AGENT)),
    ]);
    // LAND-33 S2, LAND-49 S4, LAND-59 S4: two hand-ins change the same line; one lands, the other goes to the merge step, whose stand-in answers with the clash and the file, and a third that clashes with neither lands beside them.
    let two = remote.agent("claude/two");
    let three = remote.agent("claude/three");
    let nine = remote.agent("claude/nine");
    change(&two, "a.txt", "one\nTWO\nthree\n");
    change(&three, "a.txt", "one\n2\nthree\n");
    change(&nine, "nine.txt", "nine\n");
    let handed_two = hand_in(&two, "claude/two", vec![]);
    let handed_three = hand_in(&three, "claude/three", vec![]);
    let answers = [
        remote.answer("claude/two", &handed_two),
        remote.answer("claude/three", &handed_three),
    ];
    // Nine is handed in only once the clash is answered, so it shows landing goes on after one.
    let handed_nine = hand_in(&nine, "claude/nine", vec![]);
    let nine_landed = landed(remote.answer("claude/nine", &handed_nine));
    assert_eq!(
        git(
            &remote.github,
            &["show", &format!("{nine_landed}:nine.txt")]
        ),
        "nine"
    );
    let landed: Vec<&Told> = answers
        .iter()
        .filter(|told| matches!(told, Told::Landed { .. }))
        .collect();
    let clashed: Vec<&Vec<String>> = answers
        .iter()
        .filter_map(|told| match told {
            Told::Clash { files, .. } => Some(files),
            _ => None,
        })
        .collect();
    assert_eq!(landed.len(), 1, "{answers:?}");
    assert_eq!(clashed, vec![&vec!["a.txt".to_string()]], "{answers:?}");
    // LAND-44 S5: the clash gets one line in the log.
    for (branch, handed, answer) in [
        ("claude/two", &handed_two, &answers[0]),
        ("claude/three", &handed_three, &answers[1]),
    ] {
        let which = match answer {
            Told::Landed { .. } => "landed",
            _ => "clashed",
        };
        remote.told_once(branch, handed, which);
    }
    // LAND-59 S4: with no signed-in claude, the server says once that merge agents cannot start, and the clash is still answered as a clash.
    let said = fs::read_to_string(remote.place.join("server.log")).unwrap();
    assert_eq!(
        said.lines()
            .filter(|line| line.contains("Merge agents cannot start"))
            .count(),
        1,
        "{said}"
    );
    // LAND-73: work built on top of an old hand-in commit is refused, so that commit never lands, and the command the answer gives lets the work land.
    git(&nine, &["reset", "-q", "--hard", &handed_nine]);
    change(&nine, "more.txt", "more\n");
    let why = match remote.answer("claude/nine", &hand_in(&nine, "claude/nine", vec![])) {
        Told::Refused { why } => why,
        other => panic!("not refused: {other:?}"),
    };
    let command = why
        .split('`')
        .nth(1)
        .unwrap_or_else(|| panic!("no command: {why}"));
    let words: Vec<&str> = command.split(' ').collect();
    assert_eq!(words[0], "git", "{why}");
    git(&nine, &words[1..]);
    let more = self::landed(remote.answer("claude/nine", &hand_in(&nine, "claude/nine", vec![])));
    assert_eq!(
        git(&remote.github, &["show", &format!("{more}:more.txt")]),
        "more"
    );
    let subjects = git(&remote.github, &["log", "--format=%s", &more]);
    assert!(
        !subjects.lines().any(|subject| subject == HAND_IN),
        "{subjects}"
    );
    // LAND-71: a person's push to the shared branch reaches the remote just before one of the server's, which still goes out, and work started before the person's push lands on top of it.
    let late = remote.agent("claude/late");
    let person = remote.agent("person");
    change(&person, "direct.txt", "direct\n");
    let direct = git(&person, &["rev-parse", "HEAD"]);
    fs::write(remote.place.join("person-pushes"), "HEAD:main").unwrap();
    // The answer to a claim gives the server something to push that is no landing.
    let claim = git(
        &late,
        &[
            "commit-tree",
            "HEAD^{tree}",
            "-p",
            "HEAD",
            "-m",
            CLAIM,
            "-m",
            "{\"red\":1}",
        ],
    );
    let asks = format!("{claim}:refs/heads/claude/asks");
    git(&late, &["push", "-q", "origin", &asks]);
    remote.answer("claude/asks", &claim);
    assert_eq!(remote.at("main").unwrap(), direct);
    change(&late, "late.txt", "late\n");
    let late_landed =
        self::landed(remote.answer("claude/late", &hand_in(&late, "claude/late", vec![])));
    polled(
        &remote.place.join("server.log"),
        "the late landing on the remote",
        || (remote.at("main").as_deref() == Some(late_landed.as_str())).then_some(()),
    );
    git(
        &remote.github,
        &["merge-base", "--is-ancestor", &direct, &late_landed],
    );
    assert_eq!(
        git(
            &remote.github,
            &["show", &format!("{late_landed}:late.txt")]
        ),
        "late"
    );
    // LAND-71 S2: a person's push reaches the remote just before a landing does, and the agent's branch moves on to a claim with it; the work still lands, on top of the person's.
    let beats = remote.place.join("person-beats-a-landing");
    let beaten = remote.agent("claude/beaten");
    let same_line = remote.agent("claude/same-line");
    let dropped = remote.agent("claude/dropped");
    let direct = persons(&person, "late.txt", "the person's\n");
    change(&beaten, "beaten.txt", "beaten\n");
    git(&person, &["fetch", "-q", "origin", "claude/asks"]);
    fs::write(
        &beats,
        format!("HEAD:main +{claim}:refs/heads/claude/beaten"),
    )
    .unwrap();
    let handed = hand_in(&beaten, "claude/beaten", vec![]);
    let started = Instant::now();
    let beaten_landed = self::landed(remote.answer("claude/beaten", &handed));
    assert_eq!(remote.at("main").unwrap(), beaten_landed);
    git(
        &remote.github,
        &["merge-base", "--is-ancestor", &direct, &beaten_landed],
    );
    assert_eq!(
        git(
            &remote.github,
            &["show", &format!("{beaten_landed}:beaten.txt")]
        ),
        "beaten"
    );
    // A taken commit ends the agent's wait as if a merge agent had the work, so none is sent; only work slower than 5 seconds gets one.
    if started.elapsed() < Duration::from_secs(5) {
        let left = git(
            &remote.github,
            &["fsck", "--unreachable", "--no-reflogs", "--no-progress"],
        );
        for id in left
            .lines()
            .filter_map(|line| line.strip_prefix("unreachable commit "))
        {
            assert_ne!(
                git(&remote.github, &["log", "-1", "--format=%P %s", id]),
                format!("{handed} landfall: taken")
            );
        }
    }
    // Work that changed the same line as the push that beat it is answered as a clash.
    let direct = persons(&person, "late.txt", "the person's again\n");
    change(&same_line, "late.txt", "the agent's\n");
    fs::write(&beats, "HEAD:main").unwrap();
    match remote.answer(
        "claude/same-line",
        &hand_in(&same_line, "claude/same-line", vec![]),
    ) {
        Told::Clash { files, .. } => assert_eq!(files, vec!["late.txt".to_string()]),
        other => panic!("not a clash: {other:?}"),
    }
    assert_eq!(remote.at("main").unwrap(), direct);
    let log = remote.place.join("server.log");
    let said = fs::read_to_string(&log).unwrap();
    assert!(!said.contains("could not push"), "{said}");
    // A person who rewrites the shared branch may have dropped a landing on purpose, so nothing lands again on it.
    git(&person, &["reset", "-q", "--hard", "HEAD~1"]);
    change(&person, "rewritten.txt", "rewritten\n");
    let rewritten = git(&person, &["rev-parse", "HEAD"]);
    change(&dropped, "dropped.txt", "dropped\n");
    fs::write(&beats, "+HEAD:main").unwrap();
    hand_in(&dropped, "claude/dropped", vec![]);
    polled(&log, "the push onto the rewritten branch", || {
        fs::read_to_string(&log)
            .unwrap()
            .contains("could not push")
            .then_some(())
    });
    assert_eq!(remote.at("main").unwrap(), rewritten);
}

/// Commits `text` to `file` on top of the remote's shared branch in the person's folder, and gives the commit.
fn persons(person: &Path, file: &str, text: &str) -> String {
    git(person, &["fetch", "-q", "origin"]);
    git(person, &["reset", "-q", "--hard", "origin/main"]);
    change(person, file, text);
    git(person, &["rev-parse", "HEAD"])
}

#[test]
fn hand_ins_that_clash_sha1() {
    hand_ins_that_clash("sha1");
}

#[test]
fn hand_ins_that_clash_sha256() {
    hand_ins_that_clash("sha256");
}

fn a_text_clash_is_combined_by_one_merge_agent(format: &str) {
    let mut remote = Remote::new(format);
    // The combined text breaks clash.sh, which passes on each side alone.
    remote.with_tests(&[
        (
            "clash.sh",
            "if grep -q 'TWO and 2' a.txt; then echo clash.sh broke; exit 1; fi\n",
        ),
        ("calm.sh", "exit 0\n"),
    ]);
    // The stand-in agent waits for the go file, then writes the combined text into a.txt in its folder and answers that one test passed and two failed, once for each turn it takes.
    let go = remote.place.join("go");
    remote.merge_agent(&format!(
        "while [ ! -e '{}' ]; do sleep 0.1; done\n\
         printf 'one\\nTWO and 2 and II\\nthree\\n' > a.txt\n\
         echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\",\"structured_output\":{{\"tests_run\":[{{\"command\":\"good\",\"passed\":true}},{{\"command\":\"sh clash.sh\",\"passed\":false,\"printed\":\"clash.sh broke\"}},{{\"command\":\"sh calm.sh\",\"passed\":false}}]}},\"usage\":{{\"input_tokens\":10,\"output_tokens\":5,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0}}}}'",
        go.display()
    ));
    remote.start();
    // LAND-59 S1, S2: a hand-in that clashes as text with landed work gets one merge agent, which is told the messages of the commits it lacks, and its combined work lands as the answer, even when another landing comes while that agent works.
    // LAND-60 S1: a hand-in that clashes in the same files while a merge agent combines them is sent to that agent as one more message, and its work is held by the landing that agent makes.
    let two = remote.agent("claude/two");
    let three = remote.agent("claude/three");
    let five = remote.agent("claude/five");
    fs::write(two.join("a.txt"), "one\nTWO\nthree\n").unwrap();
    git(&two, &["add", "-A"]);
    git(
        &two,
        &[
            "commit",
            "-q",
            "-m",
            "Spell two as a word",
            "-m",
            "Why: readers asked for words.",
        ],
    );
    let handed_two = hand_in(&two, "claude/two", vec![]);
    let two_landed = landed(remote.answer("claude/two", &handed_two));
    // Four is cloned after two lands, so its base is the shared tip and it lands alone.
    let four = remote.agent("claude/four");
    change(&three, "a.txt", "one\n2\nthree\n");
    let handed_three = hand_in(&three, "claude/three", vec![]);
    waited_for(&remote.place.join("agent-starts"), "claude/three");
    // LAND-60 S2: four does not clash, so it lands while the merge agent still waits, and three's combined work is not on the shared branch when it tries to move.
    change(&four, "nine.txt", "nine\n");
    let four_landed = landed(remote.answer("claude/four", &hand_in(&four, "claude/four", vec![])));
    // The server says three's work is taken while the merge agent still waits, so three is not left to wait in silence.
    remote.taken("claude/three", &handed_three);
    // Five changes a.txt the way two and three do, so it clashes as text while the merge agent still waits.
    fs::write(five.join("a.txt"), "one\nII\nthree\n").unwrap();
    git(&five, &["add", "-A"]);
    git(
        &five,
        &["commit", "-q", "-m", "Spell two in Roman numerals"],
    );
    let five_work = git(&five, &["rev-parse", "HEAD"]);
    let handed_five = hand_in(&five, "claude/five", vec![]);
    // The server logs that five joined the running agent's work, and the go file comes only after that.
    waited_for(
        &remote.place.join("server.log"),
        "claude/five clashed in a.txt, where a merge agent is already combining",
    );
    fs::write(&go, "").unwrap();
    let commit = landed(remote.answer("claude/three", &handed_three));
    let five_landed = landed(remote.answer("claude/five", &handed_five));
    // Five's work is held by the landing that its answer names, so the merge agent's combined work includes it.
    git(
        &remote.github,
        &["merge-base", "--is-ancestor", &five_work, &five_landed],
    );
    assert_eq!(
        git(&remote.github, &["show", &format!("{commit}:a.txt")]),
        "one\nTWO and 2 and II\nthree"
    );
    assert_eq!(
        git(&remote.github, &["show", &format!("{commit}:nine.txt")]),
        "nine"
    );
    // LAND-77 S6: two's and four's clean landings each got a check agent and its note, while the merge agent's combined landing, which also holds five, is not checked again.
    let server_log = remote.place.join("server.log");
    for landing in [&two_landed, &four_landed] {
        polled(&server_log, "a clean landing got its note", || {
            note_on(&remote.github, landing)
        });
    }
    // The stand-in claude gets the model and effort the merge agent is meant to run with.
    let text = fs::read_to_string(remote.place.join("args.txt")).unwrap();
    let args: Vec<&str> = text.lines().collect();
    assert!(
        args.windows(2).any(|pair| pair == ["--model", "haiku"]),
        "{args:?}"
    );
    assert!(
        args.windows(2).any(|pair| pair == ["--effort", "high"]),
        "{args:?}"
    );
    let prompt = fs::read_to_string(remote.place.join("prompt.txt")).unwrap();
    assert!(prompt.contains("Spell two as a word"), "{prompt}");
    assert!(prompt.contains("Why: readers asked for words."), "{prompt}");
    assert!(prompt.contains("Spell two in Roman numerals"), "{prompt}");
    let told = remote.told("claude/three", &handed_three);
    assert!(
        told.iter().any(|line| line.contains("merge agent started")),
        "{told:?}"
    );
    assert!(
        told.iter()
            .any(|line| line.contains("ran good (passed)") && line.contains("30 tokens")),
        "{told:?}"
    );
    assert!(told.iter().any(|line| line.contains("landed")), "{told:?}");
    // Six lands alone after the combined landing, so its check starts after any check of the combined landing would have, and once six's note is written that one would have shown too.
    let six = remote.agent("claude/six");
    change(&six, "six.txt", "six\n");
    let six_landed = landed(remote.answer("claude/six", &hand_in(&six, "claude/six", vec![])));
    polled(&server_log, "six's landing got its note", || {
        note_on(&remote.github, &six_landed)
    });
    // LAND-86 S2: the combined landing's note says a merge agent combined it, so it was not checked again, and lists the tests that agent ran.
    let note = polled(&server_log, "the combined landing got its note", || {
        note_on(&remote.github, &commit)
    });
    assert!(
        note.starts_with(NOT_CHECKED) && note.contains("merge agent"),
        "{note}"
    );
    assert!(note.contains("good (passed)"), "{note}");
    // LAND-94 S8: the test the combined work breaks is listed as failed and opens a red, though the work landed.
    assert!(note.contains("sh clash.sh (failed)"), "{note}");
    assert!(
        note.contains("sh calm.sh (failed, then passed when run again)"),
        "{note}"
    );
    let onto = git(&remote.github, &["rev-parse", &format!("{commit}^1")]);
    let red = polled(&server_log, "the merge's failed test was announced", || {
        reds_on(&remote)
            .into_iter()
            .find(|red| red["check"] == "sh clash.sh")
    });
    // A later combined landing may have failed the same test by now, and is then added to the same red.
    let seen = red["landings"].as_array().unwrap();
    assert!(
        seen.contains(&onto.into()) && seen.contains(&commit.clone().into()),
        "{red}"
    );
    assert_eq!(red["printed"], "clash.sh broke", "{red}");
    // One merge agent started for the clash, and it was the only one: the landing that came while it worked did not start another.
    let starts = fs::read_to_string(remote.place.join("agent-starts")).unwrap_or_default();
    let mut started: Vec<&str> = starts.lines().collect();
    started.sort_unstable();
    assert_eq!(
        started,
        ["claude/four", "claude/six", "claude/three", "claude/two"],
        "{starts}"
    );
}

#[test]
fn a_text_clash_is_combined_by_one_merge_agent_sha1() {
    a_text_clash_is_combined_by_one_merge_agent("sha1");
}

#[test]
fn a_text_clash_is_combined_by_one_merge_agent_sha256() {
    a_text_clash_is_combined_by_one_merge_agent("sha256");
}

fn a_merge_agent_that_fails_twice_needs_a_person(format: &str) {
    let mut remote = Remote::new(format);
    let go = remote.place.join("go");
    let starts = remote.place.join("agent-starts");
    // The stand-in agent answers each time it is started and then exits with an error, as a failed run does; from its second start for three on, it waits for the go file before it answers.
    remote.merge_agent(&format!(
        "if [ \"$(grep -c claude/three '{}')\" -ge 2 ]; then\n\
         while [ ! -e '{}' ]; do sleep 0.1; done\n\
         fi\n\
         echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\",\"structured_output\":{{\"tests_run\":[{{\"command\":\"good\",\"passed\":true}}]}},\"usage\":{{\"input_tokens\":10,\"output_tokens\":5,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0}}}}'\n\
         exit 1",
        starts.display(),
        go.display()
    ));
    remote.start();
    // LAND-59 S3: a merge agent that fails twice leaves the hand-in unlanded, and the answer says a person must decide.
    // LAND-60 S1: a clash in the same files during the second try joins that try, so no third agent starts.
    let two = remote.agent("claude/two");
    let three = remote.agent("claude/three");
    let five = remote.agent("claude/five");
    change(&two, "a.txt", "one\nTWO\nthree\n");
    let two_landed = landed(remote.answer("claude/two", &hand_in(&two, "claude/two", vec![])));
    // Two landed alone, so its check agent runs first, and fails as every start of this stand-in does.
    waited_for(
        &remote.place.join("server.log"),
        "claude/two: the check agent failed",
    );
    // LAND-86 S1: a landing whose check agent failed gets a note saying it was not checked.
    let note = polled(
        &remote.place.join("server.log"),
        "two's note said it was not checked",
        || note_on(&remote.github, &two_landed),
    );
    assert!(
        note.starts_with(NOT_CHECKED) && note.contains("failed"),
        "{note}"
    );
    change(&three, "a.txt", "one\n2\nthree\n");
    let handed_three = hand_in(&three, "claude/three", vec![]);
    waited_for(&starts, "claude/two\nclaude/three\nclaude/three");
    change(&five, "a.txt", "one\nII\nthree\n");
    let handed_five = hand_in(&five, "claude/five", vec![]);
    waited_for(
        &remote.place.join("server.log"),
        "claude/five clashed in a.txt, where a merge agent is already combining",
    );
    fs::write(&go, "").unwrap();
    let three_answer = remote.answer("claude/three", &handed_three);
    let five_answer = remote.answer("claude/five", &handed_five);
    for answer in [&three_answer, &five_answer] {
        let Told::Refused { why } = answer else {
            panic!("not refused: {answer:?}");
        };
        assert!(why.contains("not landed, needs a person"), "{why}");
    }
    // The server starts the agent once more after the first failure, and five's clash joins that second try, so exactly two starts for three are seen after two's check agent.
    let started = fs::read_to_string(&starts).unwrap_or_default();
    assert_eq!(started, "claude/two\nclaude/three\nclaude/three\n");
    let told = remote.told("claude/three", &handed_three);
    assert!(
        told.iter()
            .any(|line| line.contains("not landed, needs a person")),
        "{told:?}"
    );
}

#[test]
fn a_merge_agent_that_fails_twice_needs_a_person_sha1() {
    a_merge_agent_that_fails_twice_needs_a_person("sha1");
}

#[test]
fn a_merge_agent_that_fails_twice_needs_a_person_sha256() {
    a_merge_agent_that_fails_twice_needs_a_person("sha256");
}

fn hand_ins_while_stopped(format: &str) {
    let mut remote = Remote::new(format);
    let before = remote.at("main").unwrap();
    // The server ran once, so it has its own copy of the repository, where it lands.
    remote.start();
    let server = remote.server.join(".git/landfall/repo.git");
    let started = Instant::now();
    while !remote.server.join(".git/landfall/remote.git/HEAD").exists() {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the server never made its copy"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    remote.stop();
    // LAND-33 S5, LAND-49 S3: three hand-ins arrive while the server is stopped, so it sees them in one look; each lands once it starts, though four moved a.txt, which the check five and six report read, and none lands twice.
    let a_txt = format!("file:{}", git(&remote.server, &["rev-parse", "HEAD:a.txt"]));
    let mut handed = vec![];
    let mut folders = vec![];
    for (name, file) in [
        ("claude/four", "a.txt"),
        ("claude/five", "five.txt"),
        ("claude/six", "six.txt"),
    ] {
        let folder = remote.agent(name);
        let text = if file == "a.txt" {
            "ONE\ntwo\nthree\n"
        } else {
            "mine\n"
        };
        change(&folder, file, text);
        let reported = Reported {
            check: "good".to_string(),
            ran: Ran {
                passed: true,
                inputs: vec![("a.txt".to_string(), Some(a_txt.clone()), false)],
                printed_last: String::new(),
            },
        };
        let reported = if file == "a.txt" {
            vec![]
        } else {
            vec![reported]
        };
        handed.push((name, hand_in(&folder, name, reported)));
        folders.push(folder);
    }
    // The server was stopped after it landed four's work and before it wrote the answer.
    let four = git(&folders[0], &["rev-parse", "HEAD"]);
    git(
        &server,
        &["fetch", "-q", folders[0].to_str().unwrap(), "claude/four"],
    );
    let merged = git(
        &server,
        &[
            "commit-tree",
            &format!("{four}^{{tree}}"),
            "-p",
            &before,
            "-p",
            &four,
            "-m",
            "Land four",
        ],
    );
    git(&server, &["update-ref", "refs/heads/main", &merged]);
    remote.start();
    for (name, hand_in) in &handed {
        landed(remote.answer(name, hand_in));
    }
    let landings = |remote: &Remote| {
        git(
            &remote.github,
            &[
                "rev-list",
                "--first-parent",
                "--count",
                &format!("{before}..main"),
            ],
        )
    };
    let started = Instant::now();
    while landings(&remote) != "3" {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "main has {}",
            landings(&remote)
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let answers: Vec<Option<String>> = handed
        .iter()
        .map(|(name, _)| remote.at(&format!("refs/landfall/answers/{name}")))
        .collect();
    remote.stop();
    remote.start();
    // Two rounds of asking pass, and nothing lands or is answered again.
    std::thread::sleep(Duration::from_secs(5));
    assert_eq!(landings(&remote), "3");
    let again: Vec<Option<String>> = handed
        .iter()
        .map(|(name, _)| remote.at(&format!("refs/landfall/answers/{name}")))
        .collect();
    assert_eq!(again, answers);
}

#[test]
fn hand_ins_while_stopped_are_answered_once_sha1() {
    hand_ins_while_stopped("sha1");
}

#[test]
fn hand_ins_while_stopped_are_answered_once_sha256() {
    hand_ins_while_stopped("sha256");
}

fn every_clean_landing_gets_one_check_agent(format: &str) {
    let mut remote = Remote::new(format);
    // lone.sh breaks once a.txt says four, count.sh fails in one more test once it says both ONE and four, old.sh always fails and prints another number each run, and flaky.sh passes when run again.
    remote.with_tests(&[
        (
            "lone.sh",
            "if grep -q four a.txt; then echo lone.sh broke; exit 1; fi\n",
        ),
        (
            "count.sh",
            "tests=sha256; if grep -q ONE a.txt && grep -q four a.txt; then tests=sha1; fi\necho expected 2 tools, found 3\necho count_$tests failed; exit 1\n",
        ),
        ("old.sh", "echo old.sh was red before both; echo took $$ ms at old.sh:$$:5; exit 1\n"),
        ("flaky.sh", "exit 0\n"),
    ]);
    // Each stand-in check agent waits for its own go file, so the test can see a landing answered while its agent still runs, then answers what the test wrote for it, or that it ran no test.
    let place = remote.place.clone();
    remote.merge_agent(&format!(
        "who=$(printf '%s\\n' \"$asked\" | grep -o 'claude/[a-z-]*' | head -n 1 | tr / -)\n\
         while [ ! -e '{p}/go-'$who ]; do sleep 0.1; done\n\
         cat '{p}/answer-'$who 2>/dev/null || echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\",\"structured_output\":{{\"tests_run\":[],\"tests_in_repository\":3}},\"usage\":{{\"input_tokens\":10,\"output_tokens\":5,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0}}}}'",
        p = place.display()
    ));
    let file_of =
        |what: &str, branch: &str| place.join(format!("{what}-{}", branch.replace('/', "-")));
    let answer = |branch: &str, tests: &str| {
        fs::write(
            file_of("answer", branch),
            format!("{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\",\"structured_output\":{{\"tests_run\":[{tests}],\"tests_in_repository\":9}},\"usage\":{{\"input_tokens\":10,\"output_tokens\":5,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0}}}}"),
        )
        .unwrap();
    };
    let go = |branch: &str| fs::write(file_of("go", branch), "").unwrap();
    remote.start();
    let server_log = remote.place.join("server.log");
    let starts = remote.place.join("agent-starts");
    let started = |branch: &str| {
        polled(&server_log, "the check agent started", || {
            let said = fs::read_to_string(&starts).ok()?;
            said.lines().any(|line| line == branch).then_some(())
        })
    };
    let reds = |count: usize| {
        polled(&server_log, "the reds were announced", || {
            let list = reds_on(&remote);
            (list.len() == count).then_some(serde_json::Value::Array(list))
        })
    };
    let red_for = |reds: &serde_json::Value, check: &str| {
        reds.as_array()
            .unwrap()
            .iter()
            .find(|red| red["check"] == check)
            .cloned()
            .unwrap_or_else(|| panic!("no red for {check}: {reds}"))
    };
    let first = remote.at("refs/heads/main").unwrap();
    let seven = remote.agent("claude/seven");
    let ten = remote.agent("claude/ten");
    let eight = remote.agent("claude/eight");

    // LAND-80 S6, with no rule at the remote and no key: LAND-77 S1 and S3: eight's base is the newest shared commit, so it lands alone; its landing is answered while its one check agent still runs, the agent's record is a note on the landing, and the test it found failing is kept as a red that every agent hears of on refs/landfall/reds.
    answer(
        "claude/eight",
        "{\"command\":\"sh lone.sh\",\"passed\":false,\"printed\":\"lone.sh broke\"}",
    );
    change(&eight, "a.txt", "one\ntwo\nthree\nfour\n");
    let handed = hand_in(&eight, "claude/eight", vec![]);
    let shared = landed(remote.answer("claude/eight", &handed));
    started("claude/eight");
    assert!(note_on(&remote.github, &shared).is_none());
    // LAND-86: while its check runs, the landing's note says the check has not finished.
    let unfinished = polled(
        &server_log,
        "the landing's note said its check has not finished",
        || any_note_on(&remote.github, &shared),
    );
    assert!(unfinished.starts_with(UNFINISHED), "{unfinished}");
    go("claude/eight");
    let note = polled(&server_log, "the landing got its note", || {
        note_on(&remote.github, &shared)
    });
    assert!(note.contains("sh lone.sh (failed)"), "{note}");
    let lone_red = red_for(&reds(1), "sh lone.sh");
    assert_eq!(lone_red["printed"], "lone.sh broke");
    assert_eq!(lone_red["landings"], serde_json::json!([first, shared]));
    let prompt = fs::read_to_string(remote.place.join("prompt.txt")).unwrap();
    assert!(prompt.contains("change a.txt"), "{prompt}");

    // LAND-49 S2 and S5, LAND-33 S6: other work landed in a file this hand-in also changed and its check read; git merges the two as text, so it lands as merged, nothing runs before the landing, and the answer is never to run checks.
    // LAND-77 S2, LAND-57 S1 and S3: a clean merge on new work starts one check agent that checks the two together and notes its record on the landing, and the log says which tests the agent ran out of how many it counted.
    // LAND-58 S1, LAND-94 S1 and S4: the failing test the two changes broke together (count.sh), and the failing test the landing itself added (new.sh), are each reported to the server as a red with what it printed and the two landings, announced on refs/landfall/reds, and the agent was given no tool that edits a file.
    // LAND-94 S2 and S3: a test that was red before both (old.sh) and one that passes when run again (flaky.sh) open no red, and the note says which each is.
    answer(
        "claude/seven",
        "{\"command\":\"good\",\"passed\":true},{\"command\":\"sh count.sh\",\"passed\":false,\"printed\":\"expected 2 tools, found 3\"},{\"command\":\"sh old.sh\",\"passed\":false,\"printed\":\"old.sh was red before both\"},{\"command\":\"sh new.sh\",\"passed\":false,\"printed\":\"new.sh is wrong\"},{\"command\":\"sh flaky.sh\",\"passed\":false,\"printed\":\"timed out\"}",
    );
    fs::write(seven.join("new.sh"), "echo new.sh is wrong; exit 1\n").unwrap();
    let ran = remote.place.join("ran-on-the-server");
    fs::write(
        seven.join("check.sh"),
        format!("touch {}\ncat a.txt\n", ran.display()),
    )
    .unwrap();
    fs::write(seven.join("a.txt"), "ONE\ntwo\nthree\n").unwrap();
    change(
        &seven,
        "landfall.toml",
        "[checks]\ngood = \"sh check.sh\"\n",
    );
    let blob = |path: &str| {
        format!(
            "file:{}",
            git(&seven, &["rev-parse", &format!("HEAD:{path}")])
        )
    };
    let reported = Reported {
        check: "good".to_string(),
        ran: Ran {
            passed: true,
            inputs: ["a.txt", "check.sh", "landfall.toml"]
                .iter()
                .map(|path| (path.to_string(), Some(blob(path)), false))
                .collect(),
            printed_last: String::new(),
        },
    };
    let handed = hand_in(&seven, "claude/seven", vec![reported]);
    let commit = landed(remote.answer("claude/seven", &handed));
    assert!(!ran.exists(), "the server ran the hand-in's check");
    assert_eq!(
        git(&remote.github, &["log", "-1", "--format=%P", &commit]),
        format!("{shared} {}", git(&seven, &["rev-parse", "HEAD"]))
    );
    assert_eq!(
        git(&remote.github, &["show", &format!("{commit}:a.txt")]),
        "ONE\ntwo\nthree\nfour"
    );
    // Seven's check agent starts on the server's own thread, so the landing was answered while it still waited; now it is let go.
    started("claude/seven");
    go("claude/seven");
    let note = polled(&server_log, "the landing got its note", || {
        note_on(&remote.github, &commit)
    });
    assert!(note.contains("good (passed)"), "{note}");
    assert!(note.contains("sh count.sh (failed)"), "{note}");
    assert!(note.contains("sh new.sh (failed)"), "{note}");
    assert!(
        note.contains("sh old.sh (failing before this landing)"),
        "{note}"
    );
    assert!(
        note.contains("sh flaky.sh (failed, then passed when run again)"),
        "{note}"
    );
    assert!(
        note.contains("Ran 5 of the 9 tests the agent counted in the repository"),
        "{note}"
    );
    let all = reds(3);
    let count_red = red_for(&all, "sh count.sh");
    assert_eq!(count_red["printed"], "expected 2 tools, found 3", "{all}");
    assert_eq!(
        count_red["landings"],
        serde_json::json!([shared, commit]),
        "{all}"
    );
    let new_red = red_for(&all, "sh new.sh");
    assert_eq!(new_red["printed"], "new.sh is wrong", "{all}");
    // The check agents only report, so the shared branch still ends at the landing it was handed.
    assert_eq!(
        remote.at("refs/heads/main").as_deref(),
        Some(commit.as_str()),
        "the check agent landed something of its own"
    );
    // One agent started for each landing.
    assert_eq!(
        fs::read_to_string(&starts).unwrap(),
        "claude/eight\nclaude/seven\n"
    );
    let text = fs::read_to_string(remote.place.join("args.txt")).unwrap();
    let args: Vec<&str> = text.lines().collect();
    assert!(
        args.windows(2).any(|pair| pair == ["--model", "haiku"]),
        "{args:?}"
    );
    assert!(
        args.windows(2).any(|pair| pair == ["--effort", "high"]),
        "{args:?}"
    );
    let allowed = args
        .windows(2)
        .find(|pair| pair[0] == "--allowedTools")
        .map(|pair| pair[1]);
    assert!(
        allowed.is_some_and(|tools| !tools.contains("Edit") && !tools.contains("Write")),
        "{args:?}"
    );
    let prompt = fs::read_to_string(remote.place.join("prompt.txt")).unwrap();
    assert!(prompt.contains("change a.txt"), "{prompt}");
    assert!(prompt.contains("change landfall.toml"), "{prompt}");
    let told = remote.told("claude/seven", &handed);
    let saying = |words: &[&str]| {
        told.iter()
            .filter(|line| words.iter().all(|word| line.contains(word)))
            .count()
    };
    assert_eq!(saying(&["landed as"]), 1, "{told:?}");
    assert_eq!(saying(&["a check agent started"]), 1, "{told:?}");
    assert_eq!(
        saying(&[
            "sh old.sh (failing before this landing)",
            "5 of the 9 tests it counted in the repository",
        ]),
        1,
        "{told:?}"
    );

    // LAND-49 S2: work from the same old base that changed only a file nobody else did lands as merged too.
    // LAND-77 S4: no test can be affected by ten's file, so its agent runs none and its note lists none.
    change(&ten, "ten.txt", "ten\n");
    let ten_landed = landed(remote.answer("claude/ten", &hand_in(&ten, "claude/ten", vec![])));
    assert_eq!(
        git(&remote.github, &["log", "-1", "--format=%P", &ten_landed]),
        format!("{commit} {}", git(&ten, &["rev-parse", "HEAD"]))
    );
    assert_eq!(
        git(&remote.github, &["show", &format!("{ten_landed}:a.txt")]),
        "ONE\ntwo\nthree\nfour"
    );
    go("claude/ten");
    let note = polled(&server_log, "the landing got its note", || {
        note_on(&remote.github, &ten_landed)
    });
    assert!(
        !note.contains("(passed)") && !note.contains("(failed)"),
        "{note}"
    );

    // LAND-77 S7: ten hand-ins in the same seconds each land and are answered while every one of their check agents still waits.
    let many: Vec<String> = "abcdefghij"
        .chars()
        .map(|letter| format!("claude/many-{letter}"))
        .collect();
    let folders: Vec<PathBuf> = many.iter().map(|branch| remote.agent(branch)).collect();
    let handed: Vec<String> = many
        .iter()
        .zip(&folders)
        .map(|(branch, folder)| {
            change(
                folder,
                &format!("{}.txt", branch.replace('/', "-")),
                "many\n",
            );
            hand_in(folder, branch, vec![])
        })
        .collect();
    // LAND-88 S3: one of the ten finds lone.sh failing again, a check that still has an open red.
    answer(
        "claude/many-a",
        "{\"command\":\"sh lone.sh\",\"passed\":false,\"printed\":\"lone.sh broke\\nagain\"}",
    );
    let commits: Vec<String> = many
        .iter()
        .zip(&handed)
        .map(|(branch, hand_in)| landed(remote.answer(branch, hand_in)))
        .collect();
    // One check agent runs at a time, in no set order, so every one is let go before any is looked for.
    for branch in &many {
        go(branch);
    }
    for branch in &many {
        started(branch);
    }
    for commit in &commits {
        polled(&server_log, "each landing got its note", || {
            note_on(&remote.github, commit)
        });
    }
    // No new red is opened for it, and the open red takes the new landing and what the test printed this time.
    let again = polled(&server_log, "the open red took the new landing", || {
        let red = red_for(&reds(3), "sh lone.sh");
        red["landings"]
            .as_array()?
            .iter()
            .any(|landing| *landing == commits[0])
            .then_some(red)
    });
    assert_eq!(again["printed"], "lone.sh broke\nagain", "{again}");
    assert!(
        again["landings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|landing| *landing == shared),
        "{again}"
    );
    assert!(again["fixed"].is_null(), "{again}");

    // LAND-94 S6 and S7: the next landing mends lone.sh, and its check agent says lone.sh and new.sh passed; Landfall runs both itself, so the red of lone.sh is fixed by that landing, and the red of new.sh, which still fails, stays open.
    answer(
        "claude/mender",
        "{\"command\":\"sh lone.sh\",\"passed\":true},{\"command\":\"sh new.sh\",\"passed\":true}",
    );
    go("claude/mender");
    let mender = remote.agent("claude/mender");
    change(&mender, "a.txt", "ONE\ntwo\nthree\n");
    let mended = landed(remote.answer("claude/mender", &hand_in(&mender, "claude/mender", vec![])));
    let after = polled(&server_log, "the mended red was marked fixed", || {
        let all = reds(3);
        (red_for(&all, "sh lone.sh")["fixed"] == mended.as_str()).then_some(all)
    });
    assert!(red_for(&after, "sh new.sh")["fixed"].is_null(), "{after}");
    let prompt = fs::read_to_string(remote.place.join("prompt.txt")).unwrap();
    let asked = prompt
        .rsplit("You are Landfall's check agent")
        .next()
        .unwrap();
    assert!(asked.contains("sh lone.sh"), "{asked}");
    let note = note_on(&remote.github, &mended).unwrap();
    assert!(
        note.contains("sh new.sh (passed, then failed when run again)"),
        "{note}"
    );

    // LAND-94: a landing by the agent that holds a red marks it fixed, and when its test still fails on that landing the break is announced again.
    let number = red_for(&after, "sh new.sh")["red"].clone();
    remote.said(
        "claude/holder",
        "landfall: claim",
        &format!("{{\"red\": {number}}}"),
    );
    answer(
        "claude/holder",
        "{\"command\":\"sh new.sh\",\"passed\":false,\"printed\":\"new.sh is wrong\"}",
    );
    go("claude/holder");
    let holder = remote.agent("claude/holder");
    change(&holder, "holder.txt", "not a fix\n");
    let held = landed(remote.answer("claude/holder", &hand_in(&holder, "claude/holder", vec![])));
    let all = reds(4);
    let of_new: Vec<&serde_json::Value> = all
        .as_array()
        .unwrap()
        .iter()
        .filter(|red| red["check"] == "sh new.sh")
        .collect();
    assert_eq!(of_new[0]["fixed"], held.as_str(), "{all}");
    assert!(of_new[1]["fixed"].is_null(), "{all}");
}

fn a_repository_is_set_up_once_and_every_agent_starts_set_up(format: &str) {
    let mut remote = Remote::new(format);
    // The stand-in check agent notes whether its folder was set up, and the environment the setup left, and passes.
    let seen = remote.place.join("seen");
    remote.merge_agent(&format!(
        "if [ -f ready.txt ]; then echo \"ready $SET_UP_BY\"; else echo bare; fi >> '{}'\n\
         echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\",\"structured_output\":{{\"tests_run\":[{{\"command\":\"good\",\"passed\":true}}],\"tests_in_repository\":1}},\"usage\":{{\"input_tokens\":10,\"output_tokens\":5,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0}}}}'",
        seen.display()
    ));
    // The stand-in setup agent reads landfall.toml and answers a working setup twice, and the third time one that fails.
    fs::write(
        remote.place.join("setup-answers"),
        "{\"setup\":\"touch ready.txt && export SET_UP_BY=setup\",\"read\":[\"landfall.toml\"]}\n\
         {\"setup\":\"touch ready.txt && export SET_UP_BY=setup\",\"read\":[\"landfall.toml\"]}\n\
         {\"setup\":\"echo broken; exit 3\",\"read\":[\"landfall.toml\"]}\n",
    )
    .unwrap();
    let server_log = remote.place.join("server.log");
    let learned_file = remote.place.join("setups-learned");
    let learned = || {
        fs::read_to_string(&learned_file)
            .unwrap_or_default()
            .lines()
            .count()
    };
    let checked = |remote: &Remote, names: [&str; 2], said: &str, times: usize| {
        let one = remote.agent(names[0]);
        let two = remote.agent(names[1]);
        change(
            &one,
            &format!("{}.txt", names[0].replace('/', "-")),
            "one\n",
        );
        landed(remote.answer(names[0], &hand_in(&one, names[0], vec![])));
        // Each of the two landings starts a check agent, one landing alone and one on new work.
        change(
            &two,
            &format!("{}.txt", names[1].replace('/', "-")),
            "two\n",
        );
        landed(remote.answer(names[1], &hand_in(&two, names[1], vec![])));
        // The second landing's check can end before this first look, so the count is at least `times`, never exactly it.
        polled(&server_log, said, || {
            let log = fs::read_to_string(&server_log).ok()?;
            (log.matches(said).count() >= times).then_some(log)
        })
    };

    // LAND-74 S1 and S2: the server learns the setup once, and the check agent starts in a folder it set up, with the tools the setup chose.
    remote.start();
    let log = checked(
        &remote,
        ["claude/one", "claude/two"],
        "the check agent ran good (passed)",
        2,
    );
    assert_eq!(learned(), 1, "{log}");
    assert!(log.contains("touch ready.txt"), "{log}");
    assert_eq!(
        fs::read_to_string(&seen).unwrap(),
        "ready setup\n".repeat(2),
        "{log}"
    );

    // LAND-74 S3: after a restart, with nothing the setup agent read changed, the setup is kept and no setup agent starts.
    remote.stop();
    remote.start();
    let log = checked(
        &remote,
        ["claude/three", "claude/four"],
        "the check agent ran good (passed)",
        4,
    );
    assert_eq!(learned(), 1, "{log}");
    assert_eq!(
        fs::read_to_string(&seen).unwrap(),
        "ready setup\n".repeat(4),
        "{log}"
    );

    // LAND-84 S3, LAND-91: a setup saved by an earlier Landfall has no line of its own for what the tests need running, so after a restart a setup agent is asked again.
    remote.stop();
    let saved = remote
        .server
        .join(".git/landfall/merge.git/landfall-setup.json");
    let before = fs::read_to_string(&saved).unwrap();
    assert!(before.contains("with_services_apart"), "{before}");
    fs::write(
        &saved,
        before.replace("with_services_apart", "with_what_tests_need"),
    )
    .unwrap();
    remote.start();
    let log = checked(
        &remote,
        ["claude/old-one", "claude/old-two"],
        "the check agent ran good (passed)",
        6,
    );
    assert_eq!(learned(), 2, "{log}");
    assert_eq!(
        fs::read_to_string(&seen).unwrap(),
        "ready setup\n".repeat(6),
        "{log}"
    );

    // LAND-74 S4 and S5: a file the setup agent read changed on the shared branch, so after a restart it is asked again; its new setup fails, so neither the copy made ready at start nor the check agent starts, and the log says which command failed and what it printed.
    let five = remote.agent("claude/five");
    change(&five, "landfall.toml", "[checks]\ngood = \"cat a.txt\"\n");
    landed(remote.answer("claude/five", &hand_in(&five, "claude/five", vec![])));
    // Five's own check agent ends before the stop, with the setup this run already knows.
    polled(&server_log, "five was checked", || {
        let log = fs::read_to_string(&server_log).ok()?;
        (log.matches("the check agent ran good (passed)").count() == 7).then_some(())
    });
    remote.stop();
    remote.start();
    let log = checked(
        &remote,
        ["claude/six", "claude/seven"],
        "echo broken; exit 3",
        3,
    );
    assert_eq!(learned(), 3, "{log}");
    assert!(log.contains("broken"), "{log}");
    assert_eq!(
        fs::read_to_string(&seen).unwrap(),
        "ready setup\n".repeat(7),
        "{log}"
    );
}

#[test]
fn a_repository_is_set_up_once_and_every_agent_starts_set_up_sha1() {
    a_repository_is_set_up_once_and_every_agent_starts_set_up("sha1");
}

#[test]
fn a_repository_is_set_up_once_and_every_agent_starts_set_up_sha256() {
    a_repository_is_set_up_once_and_every_agent_starts_set_up("sha256");
}

fn a_merge_or_check_agent_starts_in_a_copy_already_built(format: &str) {
    let mut remote = Remote::new(format);
    let seen = remote.place.join("seen");
    let hold = remote.place.join("hold");
    let builds = remote.place.join("builds");
    // The stand-in agent waits while the hold file is there, settles a clash in a.txt when it is a merge agent, notes its folder, its commit, the commit each of two tags names there and the environment the setup left, and passes.
    remote.merge_agent(&format!(
        "while [ -e '{}' ]; do sleep 0.1; done\n\
         if grep -q '^<<<<<<<' a.txt; then printf 'one\\nTWELVE\\nthree\\n' > a.txt; fi\n\
         tagged() {{ git rev-parse -q --verify \"refs/tags/$1^{{commit}}\" || echo none; }}\n\
         echo \"$(pwd) $(git rev-parse HEAD) $(tagged old-tag) $(tagged new-tag) ${{SERVICE:-none}} $SET_UP_BY\" >> '{}'\n\
         echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\",\"structured_output\":{{\"tests_run\":[{{\"command\":\"good\",\"passed\":true}}],\"tests_in_repository\":1}},\"usage\":{{\"input_tokens\":10,\"output_tokens\":5,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0}}}}'",
        hold.display(),
        seen.display()
    ));
    // The setup line builds only in a copy not built yet, into a folder git ignores, and counts each build; the line that brings up what the tests need, and the one that takes it down, each note the folder they ran in; once landfall.toml changes, the repository needs no setup.
    let services = remote.place.join("services");
    fs::write(
        remote.place.join("setup-answers"),
        format!(
            "{{\"setup\":\"mkdir built 2>/dev/null && echo built >> '{}'; export SET_UP_BY=setup\",\"up\":\"echo up $(pwd) >> '{s}'; export SERVICE=there\",\"down\":\"echo down $(pwd) >> '{s}'\",\"read\":[\"landfall.toml\"]}}\n\
             {{\"setup\":\"\",\"read\":[\"landfall.toml\"]}}\n",
            builds.display(),
            s = services.display()
        ),
    )
    .unwrap();
    // Each line the services lines noted: up or down, and the folder.
    let service_runs = || -> Vec<(String, String)> {
        fs::read_to_string(&services)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.split_once(' '))
            .map(|(what, folder)| (what.to_string(), folder.to_string()))
            .collect()
    };
    let server_log = remote.place.join("server.log");
    let built = || {
        fs::read_to_string(&builds)
            .unwrap_or_default()
            .lines()
            .count()
    };
    // Each line the check agents noted: the folder, the commit and what the setup exported.
    let noted = |lines: usize| -> Vec<Vec<String>> {
        polled(&server_log, "the check agents noted their folders", || {
            let said = fs::read_to_string(&seen).ok()?;
            let rows: Vec<Vec<String>> = said
                .lines()
                .map(|line| line.split_whitespace().map(str::to_string).collect())
                .collect();
            (rows.len() == lines).then_some(rows)
        })
    };
    let land = |remote: &Remote, name: &str, file: &str, text: &str| {
        let folder = remote.agent(name);
        change(&folder, file, text);
        landed(remote.answer(name, &hand_in(&folder, name, vec![])))
    };

    // LAND-88: the remote has a tag the owner's clone never fetched.
    let first = git(&remote.github, &["rev-parse", "main"]);
    git(&remote.github, &["tag", "old-tag", "main"]);

    // LAND-56 S1: the server makes a copy ready when it starts, and the check agent on the first landing starts in it without building first.
    remote.start();
    polled(&server_log, "a copy was made ready at start", || {
        fs::read_to_string(&server_log)
            .ok()
            .filter(|log| log.contains("made ready ahead of need"))
    });
    assert_eq!(built(), 1);
    let one_landed = land(&remote, "claude/one", ".gitignore", "built/\n");
    let rows = noted(1);
    assert_eq!(rows[0][1], one_landed);
    assert_eq!(rows[0][5], "setup");
    // LAND-91 S1 and S2: what the tests need was brought up in the server's own folder, never in an agent's, and the agent has the environment that left.
    assert_eq!(rows[0][4], "there", "{rows:?}");
    let runs = service_runs();
    assert!(!runs.is_empty(), "nothing was brought up");
    let own = runs[0].1.clone();
    assert!(own.ends_with("merge.services"), "{runs:?}");
    assert!(
        runs.iter()
            .all(|(what, folder)| what == "up" && *folder == own),
        "{runs:?}"
    );
    // LAND-88 S1: the check agent's folder has the remote's tag, as a person's clone has after a fetch, and no tag the remote lacks.
    assert_eq!(rows[0][2], first, "{rows:?}");
    assert_eq!(rows[0][3], "none", "{rows:?}");
    assert_eq!(built(), 1, "{rows:?}");

    // LAND-84 S1: while a check agent runs, a second landing is answered at once, but its check agent waits its turn, and no second copy is built.
    fs::write(&hold, "").unwrap();
    land(&remote, "claude/two", "two.txt", "two\n");
    let starts = remote.place.join("agent-starts");
    let started = |name: &str| {
        fs::read_to_string(&starts)
            .unwrap_or_default()
            .contains(&format!("{name}\n"))
    };
    polled(&server_log, "the first check agent started", || {
        started("claude/two").then_some(())
    });
    let three_landed = land(&remote, "claude/three", "three.txt", "three\n");
    polled(&server_log, "the second check waits its turn", || {
        fs::read_to_string(&server_log)
            .ok()
            .filter(|log| log.contains("claude/three: its check agent waits"))
    });
    assert!(!started("claude/three"));
    assert_eq!(built(), 1);

    // LAND-84 S2: once the first check agent ends, the second starts in the same copy, brought to its own landing, with no build.
    fs::remove_file(&hold).unwrap();
    let rows = noted(3);
    assert_eq!(rows[1][0], rows[2][0], "{rows:?}");
    assert_eq!(rows[2][1], three_landed);
    assert_eq!(built(), 1, "{rows:?}");

    // LAND-56 S3: the copy was handed back, so the next check agent uses it again, brought to the newest landing, with no build.
    let four_landed = land(&remote, "claude/four", "four.txt", "four\n");
    let rows = noted(4);
    assert_eq!(rows[2][0], rows[3][0], "{rows:?}");
    assert_eq!(rows[3][1], four_landed);
    assert_eq!(built(), 1, "{rows:?}");

    // LAND-56 S1 and S3 for a merge agent: a text clash is combined in a kept copy, brought to the newest landing, with no build.
    let twelve = remote.agent("claude/twelve");
    let eleven_landed = land(&remote, "claude/eleven", "a.txt", "one\nELEVEN\nthree\n");
    noted(5);
    change(&twelve, "a.txt", "one\nTWELVE\nthree\n");
    landed(remote.answer("claude/twelve", &hand_in(&twelve, "claude/twelve", vec![])));
    let rows = noted(6);
    assert!(rows[..5].iter().any(|row| row[0] == rows[5][0]), "{rows:?}");
    assert_eq!(rows[5][1], eleven_landed);
    assert_eq!(rows[5][5], "setup");
    assert_eq!(built(), 1, "{rows:?}");

    // LAND-91 S3 and S4: through a second check, a merge agent and a restart, it was only ever brought up in that one folder, and never taken down.
    remote.stop();
    remote.start();
    polled(
        &server_log,
        "it was brought up again after the restart",
        || {
            let log = fs::read_to_string(&server_log).ok()?;
            (log.matches("made ready ahead of need").count() == 2).then_some(())
        },
    );
    let runs = service_runs();
    assert!(
        runs.iter()
            .all(|(what, folder)| what == "up" && *folder == own),
        "{runs:?}"
    );
    // LAND-91 S5: the owner's stop takes it down, in that same folder.
    remote.stop();
    let stopped = Command::new(SERVER)
        .arg("stop")
        .current_dir(&remote.server)
        .env("HOME", remote.place.join("home"))
        .output()
        .unwrap();
    assert!(
        stopped.status.success(),
        "{}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    assert_eq!(
        service_runs().last(),
        Some(&("down".to_string(), own.clone()))
    );
    remote.start();

    // LAND-56 S4: the repository now needs no setup, so after a restart the check agent starts in a plain folder, as before, and no built copy is left on the disk.
    land(
        &remote,
        "claude/eight",
        "landfall.toml",
        "[checks]\ngood = \"cat a.txt\"\n",
    );
    noted(7);
    remote.stop();
    // LAND-88 S2: a tag pushed to the remote while the server was stopped is in the check agent's folder once it starts again.
    let later = git(&remote.github, &["rev-parse", "main"]);
    git(&remote.github, &["tag", "new-tag", "main"]);
    remote.start();
    land(&remote, "claude/nine", "nine.txt", "nine\n");
    let rows = noted(8);
    assert!(rows[7][0].contains("landfall-check-"), "{rows:?}");
    assert_eq!(rows[7].len(), 5, "{rows:?}");
    // LAND-91 S7: a repository that needs nothing running hands its agent nothing.
    assert_eq!(rows[7][4], "none", "{rows:?}");
    assert_eq!(rows[7][2], first, "{rows:?}");
    assert_eq!(rows[7][3], later, "{rows:?}");
    assert_eq!(built(), 1, "{rows:?}");
    let copies = remote.server.join(".git/landfall/merge.copies");
    let left = fs::read_dir(&copies).map(|dir| dir.count()).unwrap_or(0);
    assert_eq!(left, 0, "{rows:?}");
}

#[test]
fn a_merge_or_check_agent_starts_in_a_copy_already_built_sha1() {
    a_merge_or_check_agent_starts_in_a_copy_already_built("sha1");
}

#[test]
fn a_merge_or_check_agent_starts_in_a_copy_already_built_sha256() {
    a_merge_or_check_agent_starts_in_a_copy_already_built("sha256");
}

fn a_check_the_server_stopped_before_it_finished_is_run_again(format: &str) {
    let mut remote = Remote::new(format);
    // Each stand-in check agent waits for its own go file, then answers that it ran no test.
    let place = remote.place.clone();
    remote.merge_agent(&format!(
        "who=$(printf '%s\\n' \"$asked\" | grep -o 'claude/[a-z-]*' | head -n 1 | tr / -)\n\
         while [ ! -e '{p}/go-'$who ]; do sleep 0.1; done\n\
         echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\",\"structured_output\":{{\"tests_run\":[],\"tests_in_repository\":3}},\"usage\":{{\"input_tokens\":10,\"output_tokens\":5,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0}}}}'",
        p = place.display()
    ));
    let go = |branch: &str| {
        fs::write(place.join(format!("go-{}", branch.replace('/', "-"))), "").unwrap()
    };
    let server_log = remote.place.join("server.log");
    let github = remote.github.clone();
    let starts = remote.place.join("agent-starts");
    let started = |branch: &str, times: usize| {
        polled(&server_log, "the check agent started", || {
            let said = fs::read_to_string(&starts).ok()?;
            (said.lines().filter(|line| *line == branch).count() == times).then_some(())
        })
    };
    let land = |remote: &Remote, name: &str| {
        let folder = remote.agent(name);
        change(&folder, &format!("{}.txt", name.replace('/', "-")), "new\n");
        landed(remote.answer(name, &hand_in(&folder, name, vec![])))
    };
    let unfinished = |commit: &str| {
        polled(
            &server_log,
            "the note said the check has not finished",
            || any_note_on(&github, commit).filter(|note| note.starts_with(UNFINISHED)),
        )
    };

    // LAND-86 S3: one's check agent is running and two's waits its turn when the server stops, so neither landing has a finished note.
    remote.start();
    let one_landed = land(&remote, "claude/one");
    started("claude/one", 1);
    let two_landed = land(&remote, "claude/two");
    unfinished(&one_landed);
    unfinished(&two_landed);
    remote.stop();
    assert!(note_on(&github, &one_landed).is_none());
    assert!(note_on(&github, &two_landed).is_none());

    // LAND-87: a server ended in the middle of writing a branch or a note leaves its lock files behind, in its own copy of the repository.
    let copy = remote.server.join(".git/landfall/repo.git");
    for lock in [
        "packed-refs.lock",
        "refs/notes/landfall.lock",
        "refs/heads/main.lock",
    ] {
        fs::write(copy.join(lock), "").unwrap();
    }

    // When it starts again, both checks are run again with no new hand-in, and each landing gets its finished note, since the locks a dead server left hold nothing back.
    remote.start();
    go("claude/one");
    go("claude/two");
    started("claude/one", 2);
    started("claude/two", 1);
    for landing in [&one_landed, &two_landed] {
        let note = polled(&server_log, "the landing got its finished note", || {
            note_on(&github, landing)
        });
        assert!(
            note.starts_with("Checked by Landfall's check agent"),
            "{note}"
        );
    }

    // A check the server stopped during twice is not started a third time, and its landing's note says it was not checked.
    let three_landed = land(&remote, "claude/three");
    started("claude/three", 1);
    unfinished(&three_landed);
    remote.stop();
    remote.start();
    started("claude/three", 2);
    remote.stop();
    remote.start();
    let note = polled(&server_log, "three's note said it was not checked", || {
        note_on(&github, &three_landed)
    });
    assert!(
        note.starts_with(NOT_CHECKED) && note.contains("stopped"),
        "{note}"
    );
    started("claude/three", 2);
    // The stand-in agents the stopped servers left behind are let go, so none outlives the test.
    go("claude/three");
}

#[test]
fn a_check_the_server_stopped_before_it_finished_is_run_again_sha1() {
    a_check_the_server_stopped_before_it_finished_is_run_again("sha1");
}

#[test]
fn a_check_the_server_stopped_before_it_finished_is_run_again_sha256() {
    a_check_the_server_stopped_before_it_finished_is_run_again("sha256");
}

fn an_agent_past_its_limit_is_asked_to_stop_and_cleans_up_first(format: &str) {
    let mut remote = Remote::new(format);
    // broke.sh breaks once the first landing adds first.txt.
    remote.with_tests(&[
        (
            "broke.sh",
            "if [ -e first.txt ]; then echo broke; exit 1; fi\n",
        ),
        ("calm.sh", "exit 0\n"),
    ]);
    // LAND-76 S1: the stand-in check agent runs past the limit and, asked to stop, cleans up in its folder before it ends, as a test script that takes down its database does.
    let cleaned = remote.place.join("cleaned");
    // It first lists the four tests it picked, runs three, two of which fail for it, and is stopped while it runs the last.
    remote.merge_agent(&format!(
        "printf 'picked sh quick.sh\\npicked sh broke.sh --with-a-long-list-of-arguments-that-runs-well-past-eighty-characters-in-all\\npicked sh slow.sh\\npassed sh quick.sh\\npicked sh calm.sh\\nfailed sh calm.sh\\nfailed sh broke.sh --with-a-long-list-of-arguments-that-runs-well-past-eighty-characters-in-all\\n' >> \"$LANDFALL_TESTS\"\n\
         trap 'sleep 1; [ -f a.txt ] && pwd > {}; kill $holder; exit 143' TERM\n\
         sleep 30 & holder=$!\n\
         wait $holder",
        cleaned.display()
    ));
    remote.launch(&[], &["--agent-limit", "2s"]);
    let first = remote.agent("claude/first");
    let second = remote.agent("claude/second");
    change(&first, "first.txt", "first\n");
    let first_landed =
        landed(remote.answer("claude/first", &hand_in(&first, "claude/first", vec![])));
    // Second's work landed after first's, from the same base, so a check agent starts on it, as one did on first's.
    change(&second, "second.txt", "second\n");
    let second_landed =
        landed(remote.answer("claude/second", &hand_in(&second, "claude/second", vec![])));
    let server_log = remote.place.join("server.log");
    let said = polled(&server_log, "the check agent was stopped", || {
        fs::read_to_string(&server_log)
            .ok()
            .filter(|log| log.contains("the check agent failed (it ran past 2 seconds)"))
    });
    // LAND-77: the note on a landing whose agent ran out of time lists the tests it ran and the test it picked and did not run, the test it saw fail is kept as a red, and running out of time is no red of its own.
    for landing in [&first_landed, &second_landed] {
        let note = polled(&server_log, "the landing got its note", || {
            note_on(&remote.github, landing)
        });
        assert!(note.contains("sh quick.sh (passed)"), "{note}");
        assert!(note.contains("sh broke.sh --with-a-long-list"), "{note}");
        assert!(note.lines().any(|line| line == "sh slow.sh"), "{note}");
        // LAND-94 S9: what it saw fail is run again as a finished agent's is, so only first's landing is blamed for broke.sh.
        assert!(
            note.contains("sh calm.sh (failed, then passed when run again)"),
            "{note}"
        );
        assert_eq!(
            note.contains("(failing before this landing)"),
            landing == &second_landed,
            "{note}"
        );
    }
    let reds = polled(&server_log, "the red was announced", || {
        remote.at("refs/landfall/reds")?;
        let said = git(
            &remote.github,
            &["cat-file", "blob", "refs/landfall/reds:reds.json"],
        );
        serde_json::from_str::<serde_json::Value>(&said).ok()
    });
    let checks: BTreeSet<&str> = reds
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|red| red["check"].as_str())
        .collect();
    // The red is named by the test's whole command, as a finished agent's failed test is, so one test is never two reds.
    assert_eq!(
        checks,
        BTreeSet::from([
            "sh broke.sh --with-a-long-list-of-arguments-that-runs-well-past-eighty-characters-in-all"
        ]),
        "{reds}"
    );
    // Each note is written after its folder is taken away, so both folders are gone now.
    let at = fs::read_to_string(&cleaned).unwrap_or_default();
    assert!(at.contains("landfall-check-"), "{said}");
    assert!(!Path::new(at.trim()).exists(), "{said}");
}

#[test]
fn an_agent_past_its_limit_is_asked_to_stop_and_cleans_up_first_sha1() {
    an_agent_past_its_limit_is_asked_to_stop_and_cleans_up_first("sha1");
}

#[test]
fn an_agent_past_its_limit_is_asked_to_stop_and_cleans_up_first_sha256() {
    an_agent_past_its_limit_is_asked_to_stop_and_cleans_up_first("sha256");
}

#[test]
fn every_clean_landing_gets_one_check_agent_sha1() {
    every_clean_landing_gets_one_check_agent("sha1");
}

#[test]
fn every_clean_landing_gets_one_check_agent_sha256() {
    every_clean_landing_gets_one_check_agent("sha256");
}

fn an_old_setup_is_taken_away(format: &str) {
    let mut remote = Remote::new(format);
    // LAND-35 S2: a Mac that ran the setup of 0.1.2 to 0.1.4 has its server and tunnel launch agents, one of them turned off by stop.
    let home = remote.place.join("home");
    let agents = home.join("Library/LaunchAgents");
    let off = home.join("landfall/off");
    fs::create_dir_all(&agents).unwrap();
    fs::create_dir_all(&off).unwrap();
    for plist in [
        agents.join("landfall.masthead.plist"),
        off.join("landfall.masthead.tunnel.plist"),
        agents.join("com.example.other.plist"),
    ] {
        fs::write(plist, "<plist/>\n").unwrap();
    }
    // A stand-in for the Mac's launchctl, which notes each time it is asked to stop something.
    let tools = remote.place.join("tools");
    fs::create_dir_all(&tools).unwrap();
    let asked = remote.place.join("launchctl.txt");
    let launchctl = tools.join("launchctl");
    fs::write(
        &launchctl,
        format!("#!/bin/sh\necho \"$*\" >> '{}'\n", asked.display()),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&launchctl, fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(std::iter::once(tools.clone()).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .unwrap();
    remote.start_with(&[("HOME", &home), ("PATH", Path::new(&path))]);

    // The new server serves as before.
    let one = remote.agent("claude/after-setup");
    change(&one, "b.txt", "new\n");
    landed(remote.answer(
        "claude/after-setup",
        &hand_in(&one, "claude/after-setup", vec![]),
    ));
    // And the old launch agents are stopped and gone, the owner is told which, and nothing else is touched.
    let told = fs::read_to_string(remote.place.join("server.log")).unwrap();
    assert!(
        told.lines()
            .any(|line| line.contains("landfall.masthead,")
                && line.contains("landfall.masthead.tunnel")),
        "{told}"
    );
    assert!(!agents.join("landfall.masthead.plist").exists());
    assert!(!off.join("landfall.masthead.tunnel.plist").exists());
    assert!(agents.join("com.example.other.plist").exists());
    let asked = fs::read_to_string(&asked).unwrap();
    for label in ["landfall.masthead", "landfall.masthead.tunnel"] {
        assert!(
            asked.lines().any(
                |line| line.starts_with("bootout gui/") && line.ends_with(&format!("/{label}"))
            ),
            "{asked}"
        );
    }

    // LAND-43 S4: start --stay-up hands the server to launchctl, to run start for this clone at each login, and stop takes it back.
    let owner = |args: &[&str]| {
        let out = Command::new(SERVER)
            .args(args)
            .current_dir(&remote.server)
            .env("HOME", &home)
            .env("PATH", &path)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    owner(&["start", "--stay-up"]);
    let plist = agents.join("landfall-server.server.plist");
    let runs = fs::read_to_string(&plist).unwrap();
    assert!(runs.contains("<string>start</string>"), "{runs}");
    let asked = fs::read_to_string(remote.place.join("launchctl.txt")).unwrap();
    assert!(
        asked.lines().any(|line| line.starts_with("bootstrap gui/")
            && line.ends_with("landfall-server.server.plist")),
        "{asked}"
    );
    owner(&["stop"]);
    assert!(!plist.exists());
    let asked = fs::read_to_string(remote.place.join("launchctl.txt")).unwrap();
    assert!(
        asked
            .lines()
            .last()
            .is_some_and(|line| line.starts_with("bootout gui/")
                && line.ends_with("/landfall-server.server")),
        "{asked}"
    );

    // LAND-45 S1: with no background server, stop ends as a success, so stop && start goes on to start the server, which serves.
    owner(&["stop"]);
    remote.stop();
    remote.start_with(&[("HOME", &home), ("PATH", Path::new(&path))]);
    let two = remote.agent("claude/after-stop");
    change(&two, "c.txt", "new\n");
    landed(remote.answer(
        "claude/after-stop",
        &hand_in(&two, "claude/after-stop", vec![]),
    ));
}

#[test]
fn an_old_setup_is_taken_away_sha1() {
    an_old_setup_is_taken_away("sha1");
}

#[test]
fn an_old_setup_is_taken_away_sha256() {
    an_old_setup_is_taken_away("sha256");
}

/// Starts the server with `releases` as the address of Landfall's newest release, and hands back what it said before it served.
fn said_at_start(remote: &mut Remote, releases: &str) -> String {
    remote.stop();
    let log = remote.place.join("server.log");
    let _ = fs::remove_file(&log);
    // A signed-in claude, so the only thing said at start can be about releases.
    remote.merge_agent("exit 1");
    remote.start_with(&[("LANDFALL_RELEASES", Path::new(releases))]);
    let serving = "Landfall is taking work in";
    let started = Instant::now();
    loop {
        let said = fs::read_to_string(&log).unwrap_or_default();
        if let Some(at) = said.find(serving) {
            // The opening line starts with the time, so what was said before it ends at that line's start.
            let line = said[..at].rfind('\n').map_or(0, |end| end + 1);
            // The setup is checked at start too, on a thread of its own, and a check the server stopped is run again, so their lines are left out.
            return said[..line]
                .lines()
                .filter(|said| !said.contains("setup") && !said.contains("check"))
                .map(|said| format!("{said}\n"))
                .collect();
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "never served: {said}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A stand-in for the page GitHub sends the newest release's address to, for release `version`; it is also a git repository holding the tags in `pushed`, as Landfall's own repository holds tags pushed ahead of their release.
fn release_page(remote: &Remote, version: &str, pushed: &[&str]) -> String {
    let page = remote.place.join(format!("releases/tag/v{version}"));
    fs::create_dir_all(&page).unwrap();
    git(&page, &["init", "-q"]);
    git(&page, &["commit", "-q", "--allow-empty", "-m", "release"]);
    for tag in pushed {
        git(&page, &["tag", tag]);
    }
    format!("file://{}", page.display())
}

fn says_when_a_newer_landfall_is_out(format: &str) {
    let mut remote = Remote::new(format);
    let version = env!("CARGO_PKG_VERSION");
    let install =
        "curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh";

    // LAND-41 S2: a newer release is out, so serve names both versions and the install line, and serves: work lands.
    let newer = release_page(&remote, "99.0.0", &["v99.0.0"]);
    let said = said_at_start(&mut remote, &newer);
    let notice: Vec<_> = said
        .lines()
        .filter(|line| line.contains("99.0.0"))
        .collect();
    assert_eq!(notice.len(), 1, "{said}");
    assert!(
        notice[0].contains(version) && notice[0].contains(install),
        "{said}"
    );
    let one = remote.agent("claude/told");
    change(&one, "b.txt", "new\n");
    landed(remote.answer("claude/told", &hand_in(&one, "claude/told", vec![])));

    // LAND-92 S1: a newer release whose version has a suffix, as a release candidate has, is named the same way.
    let candidate = release_page(&remote, "99.0.0-rc1", &["v99.0.0-rc1"]);
    let said = said_at_start(&mut remote, &candidate);
    assert!(
        said.contains("99.0.0-rc1") && said.contains(version) && said.contains(install),
        "{said}"
    );
    // LAND-92 S2: an older release with a suffix is not newer, so nothing is said.
    let older = release_page(&remote, "0.0.1-rc1", &["v0.0.1-rc1"]);
    assert_eq!(said_at_start(&mut remote, &older), "");
    // LAND-92 S3: while this Landfall is itself a release candidate, the same version with no suffix is newer than it.
    if let Some((plain, _)) = version.split_once('-') {
        let full = release_page(&remote, plain, &[&format!("v{plain}")]);
        let said = said_at_start(&mut remote, &full);
        assert!(said.contains(&format!("Landfall {plain} is out")), "{said}");
    }

    // LAND-41 S3: the newest release is the one running, so nothing is said about it, whatever tags are pushed ahead of a release.
    let same = release_page(&remote, version, &[&format!("v{version}"), "v99.0.0"]);
    let said = said_at_start(&mut remote, &same);
    assert_eq!(said, "");

    // LAND-41 S4: the releases cannot be reached, and serve says nothing before it serves, and work lands.
    let unreachable = format!("file://{}", remote.place.join("unreachable").display());
    let said = said_at_start(&mut remote, &unreachable);
    assert_eq!(said, "");
    let two = remote.agent("claude/offline");
    change(&two, "c.txt", "new\n");
    landed(remote.answer("claude/offline", &hand_in(&two, "claude/offline", vec![])));
}

#[test]
fn says_when_a_newer_landfall_is_out_sha1() {
    says_when_a_newer_landfall_is_out("sha1");
}

#[test]
fn says_when_a_newer_landfall_is_out_sha256() {
    says_when_a_newer_landfall_is_out("sha256");
}

/// The SSH agent socket the stand-in ssh wants, as a shell that signs in through an agent has it set.
const SSH_AGENT: &str = "/tmp/landfall-test-agent.sock";

/// The words the stand-in ssh says when it refuses, as GitHub's ssh does.
const REFUSED: &str = "Permission denied (publickey).";

impl Remote {
    /// Points the owner's clone at the remote over ssh, through a stand-in ssh
    /// that lets git in only while SSH_AUTH_SOCK is `SSH_AGENT` and no file
    /// `down` sits beside the remote, and notes each refusal in `refused`.
    /// While a file `push-down` sits there too, it lets no push through, as a
    /// network that drops, and notes each one in `push-failed`.
    /// While a file `stall` sits there, a look or fetch connects and never
    /// answers, noting its process in `stalled`; while `slow-look` does, a
    /// look or fetch waits 5 seconds first; while `slow-fetch` does, a fetch
    /// sends its pack 2 KB a second; while `slow-push` does, a push waits 12
    /// seconds first; and while `stall-push` does, a push connects and never
    /// answers, noting its process in `stalled-push`.
    /// Hands back the folder of stand-in tools, first on the PATH it also gives.
    fn over_ssh(&self) -> (PathBuf, std::ffi::OsString) {
        let tools = self.place.join("tools");
        fs::create_dir_all(&tools).unwrap();
        let down = self.place.join("down");
        let refused = self.place.join("refused");
        let at = |name: &str| self.place.join(name).display().to_string();
        tool(
            &tools.join("slow-pack"),
            "#!/bin/sh\n\
             pack=$(mktemp)\n\
             \"$@\" > \"$pack\"\n\
             size=$(wc -c < \"$pack\")\n\
             sent=0\n\
             while [ $((sent * 2048)) -lt \"$size\" ]; do\n\
             \x20 dd if=\"$pack\" bs=2048 skip=$sent count=1 2>/dev/null\n\
             \x20 sent=$((sent + 1))\n\
             \x20 sleep 1\n\
             done\n\
             rm -f \"$pack\"\n",
        );
        tool(
            &tools.join("ssh"),
            &format!(
                "#!/bin/sh\n\
                 for last; do :; done\n\
                 if [ \"$SSH_AUTH_SOCK\" != '{SSH_AGENT}' ] || [ -e '{}' ]; then\n\
                 \x20 echo refused >> '{}'\n\
                 \x20 echo 'git@landfall-test: {REFUSED}' >&2\n\
                 \x20 exit 255\n\
                 fi\n\
                 case \"$last\" in\n\
                 git-upload-pack*)\n\
                 \x20 # A fetch asks for the same program as a look, and may run far longer before it is ended, so only a look is stalled.\n\
                 \x20 if [ -e '{stall}' ] && ps -o args= -p $PPID | grep -q ls-remote; then\n\
                 \x20   echo $$ >> '{stalled}'\n\
                 \x20   exec sleep 600\n\
                 \x20 fi\n\
                 \x20 [ -e '{slow_look}' ] && sleep 5\n\
                 \x20 [ -e '{slow_fetch}' ] && exec sh -c \"git -c uploadpack.packObjectsHook='{hook}' ${{last#git-}}\";;\n\
                 git-receive-pack*)\n\
                 \x20 # The server's copy and the remote differ here only while a landing is on its way.\n\
                 \x20 if [ -e '{person_beats}' ] && [ \"$(git --git-dir '{copy}' rev-parse main)\" != \"$(git --git-dir '{github}' rev-parse main)\" ]; then\n\
                 \x20   mv '{person_beats}' '{person_pushes}'\n\
                 \x20 fi\n\
                 \x20 if [ -e '{person_pushes}' ]; then\n\
                 \x20   # The file names what the person pushes.\n\
                 \x20   pushed=$(cat '{person_pushes}')\n\
                 \x20   rm '{person_pushes}'\n\
                 \x20   git -C '{person}' push -q origin $pushed >&2\n\
                 \x20 fi\n\
                 \x20 if [ -e '{push_down}' ]; then\n\
                 \x20   echo pushed >> '{push_failed}'\n\
                 \x20   echo 'ssh: connect to host landfall-test port 22: Connection refused' >&2\n\
                 \x20   exit 255\n\
                 \x20 fi\n\
                 \x20 if [ -e '{stall_push}' ]; then echo $$ >> '{stalled_push}'; exec sleep 600; fi\n\
                 \x20 [ -e '{slow_push}' ] && sleep 12;;\n\
                 esac\n\
                 exec sh -c \"git ${{last#git-}}\"\n",
                down.display(),
                refused.display(),
                stall = at("stall"),
                stalled = at("stalled"),
                slow_look = at("slow-look"),
                slow_fetch = at("slow-fetch"),
                slow_push = at("slow-push"),
                stall_push = at("stall-push"),
                stalled_push = at("stalled-push"),
                hook = tools.join("slow-pack").display(),
                person_beats = at("person-beats-a-landing"),
                copy = at("server/.git/landfall/repo.git"),
                github = self.github.display(),
                person_pushes = at("person-pushes"),
                person = at("person"),
                push_down = self.place.join("push-down").display(),
                push_failed = self.place.join("push-failed").display(),
            ),
        );
        let url = format!("ssh://landfall-test{}", self.github.display());
        git(&self.server, &["remote", "set-url", "origin", &url]);
        let path = std::env::join_paths(std::iter::once(tools.clone()).chain(
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
        ))
        .unwrap();
        (tools, path)
    }

    /// How many times the stand-in ssh has refused.
    fn refusals(&self) -> usize {
        fs::read_to_string(self.place.join("refused"))
            .unwrap_or_default()
            .lines()
            .count()
    }
}

/// Writes the shell script `text` at `at`, ready to run.
fn tool(at: &Path, text: &str) {
    use std::os::unix::fs::PermissionsExt;
    fs::write(at, text).unwrap();
    fs::set_permissions(at, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Waits until the file at `log` says `what`, and hands back all it says.
fn waited_for(log: &Path, what: &str) -> String {
    let started = Instant::now();
    loop {
        let said = fs::read_to_string(log).unwrap_or_default();
        if said.contains(what) {
            return said;
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "never said {what:?}: {said}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Polls `look` until it finds the state, since the server reaches each state on its own time, and fails with the server log after 60 seconds.
fn polled<T>(server_log: &Path, what: &str, mut look: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(found) = look() {
            return found;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "never {what}: {}",
            fs::read_to_string(server_log).unwrap_or_default()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The note a finished check, or a landing that was not checked, left on the remote's landing commit `commit`: none while the remote has no note there or only the one that says its check has not finished.
fn note_on(github: &Path, commit: &str) -> Option<String> {
    any_note_on(github, commit).filter(|note| !note.starts_with(UNFINISHED))
}

/// Every red the remote announces, open and fixed, or none before the first.
fn reds_on(remote: &Remote) -> Vec<serde_json::Value> {
    if remote.at("refs/landfall/reds").is_none() {
        return vec![];
    }
    let said = git(
        &remote.github,
        &["cat-file", "blob", "refs/landfall/reds:reds.json"],
    );
    serde_json::from_str(&said).unwrap()
}

/// How the note of a landing whose check has not finished starts.
const UNFINISHED: &str = "Landfall's check of this landing has not finished.";

/// How the note of a landing that was not checked starts.
const NOT_CHECKED: &str = "Not checked by Landfall after ";

/// The note on the remote's landing commit `commit`, whatever it says, if the remote has one.
fn any_note_on(github: &Path, commit: &str) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(github)
        .args(["notes", "--ref=landfall", "show", commit])
        .output()
        .unwrap();
    out.status
        .success()
        .then(|| String::from_utf8(out.stdout).unwrap())
}

fn says_once_why_the_remote_cannot_be_reached(format: &str) {
    let mut remote = Remote::new(format);
    // LAND-80: the stand-in claude is signed in, so a check agent starts after each clean landing, and runs no test.
    remote.merge_agent(
        "echo '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\",\"structured_output\":{\"tests_run\":[],\"tests_in_repository\":3},\"usage\":{\"input_tokens\":10,\"output_tokens\":5,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0}}'",
    );
    let (_, path) = remote.over_ssh();
    remote.start_with(&[
        ("PATH", Path::new(&path)),
        ("SSH_AUTH_SOCK", Path::new(SSH_AGENT)),
    ]);
    let log = remote.place.join("server.log");
    waited_for(&log, "Landfall is taking work in");

    // LAND-44 S1: the remote stops letting the server in, and the log holds git's own words once, however many times it asks.
    fs::write(remote.place.join("down"), "").unwrap();
    let started = Instant::now();
    while remote.refusals() < 3 {
        assert!(started.elapsed() < Duration::from_secs(30), "never refused");
        std::thread::sleep(Duration::from_millis(100));
    }
    let said = fs::read_to_string(&log).unwrap();
    assert_eq!(
        said.lines().filter(|line| line.contains(REFUSED)).count(),
        1,
        "{said}"
    );

    // LAND-80 S4: a push that cannot reach the remote marks no red fixed and starts no check agent; once a later round's push gets the landing there, its red shows fixed by it and one check agent starts on it.
    fs::remove_file(remote.place.join("down")).unwrap();
    let main = remote.at("main").unwrap();
    let told = remote.said(
        "owner/report",
        RED,
        &format!(r#"{{"check":"first","printed":"broken","landings":["{main}"]}}"#),
    );
    assert!(matches!(told, Told::Reported { .. }), "{told:?}");
    let told = remote.said("claude/four", CLAIM, r#"{"red":1}"#);
    assert!(matches!(told, Told::Claimed { .. }), "{told:?}");
    let four = remote.agent("claude/four");
    change(&four, "b.txt", "from four\n");
    let push_failed = remote.place.join("push-failed");
    fs::write(remote.place.join("push-down"), "").unwrap();
    let handed = hand_in(&four, "claude/four", vec![]);
    // The landing's own push and the next round's both failed.
    polled(&log, "two pushes failed", || {
        let failed = fs::read_to_string(&push_failed).unwrap_or_default();
        (failed.lines().count() >= 2).then_some(())
    });
    assert!(remote.agents_started().is_empty());
    // Whatever started four lets go of its claims as the remote comes back, and the claim stays with the fix four handed in.
    let release = remote.say("owner/release", RELEASE, r#"{"holder":"claude/four"}"#);
    fs::remove_file(remote.place.join("push-down")).unwrap();
    let commit = landed(remote.answer("claude/four", &handed));
    let told = remote.answer("owner/release", &release);
    assert!(
        matches!(&told, Told::Released { reds, with_fix, .. } if reds.is_empty() && *with_fix == [1]),
        "{told:?}"
    );
    let reds = polled(&log, "red 1 showed fixed", || {
        let reds = remote.reds();
        reds[0].fixed.is_some().then_some(reds)
    });
    assert_eq!(reds[0].fixed.as_deref(), Some(commit.as_str()), "{reds:?}");
    polled(&log, "the landing got its note", || {
        note_on(&remote.github, &commit)
    });
    assert_eq!(remote.agents_started(), ["claude/four"]);
}

#[test]
fn says_once_why_the_remote_cannot_be_reached_sha1() {
    says_once_why_the_remote_cannot_be_reached("sha1");
}

#[test]
fn says_once_why_the_remote_cannot_be_reached_sha256() {
    says_once_why_the_remote_cannot_be_reached("sha256");
}

fn a_stalled_call_to_the_remote_is_ended_and_tried_again(format: &str) {
    let mut remote = Remote::new(format);
    let (_, path) = remote.over_ssh();
    remote.start_with(&[
        ("PATH", Path::new(&path)),
        ("SSH_AUTH_SOCK", Path::new(SSH_AGENT)),
    ]);
    let log = remote.place.join("server.log");
    waited_for(&log, "Landfall is taking work in");
    let mark = |name: &str| fs::write(remote.place.join(name), "").unwrap();
    let unmark = |name: &str| fs::remove_file(remote.place.join(name)).unwrap();
    let answered = |branch: &str, hand_in: &str| {
        let answers = format!("refs/landfall/answers/{branch}");
        let started = Instant::now();
        loop {
            let shown = remote
                .at(&answers)
                .map(|_| git(&remote.github, &["log", "-1", "--format=%P%n%s", &answers]));
            if shown.as_deref() == Some(format!("{hand_in}\nlandfall: answer").as_str()) {
                return;
            }
            // A fetch or push may move for more than 2 minutes, or stall for 2 before it is ended, and a stall never ended lasts 10.
            assert!(
                started.elapsed() < Duration::from_secs(240),
                "no answer to {branch}: {}",
                fs::read_to_string(&log).unwrap_or_default()
            );
            std::thread::sleep(Duration::from_millis(200));
        }
    };
    let lands = |branch: &str, file: &str| {
        let folder = remote.agent(branch);
        change(&folder, file, "mine\n");
        let handed = hand_in(&folder, branch, vec![]);
        answered(branch, &handed);
        let commit = landed(remote.answer(branch, &handed));
        assert_eq!(remote.at("main").unwrap(), commit);
    };

    // LAND-81 S2: the remote answers each look slowly but within 10 seconds, and the hand-in is picked up as before.
    mark("slow-look");
    lands("claude/one", "one.txt");
    unmark("slow-look");

    // LAND-81 S1, S7: a look connects and never answers; the server ends it within about 10 seconds, with nothing it started left running, and a later round picks the waiting hand-in up.
    mark("stall");
    let stalled = polled(&log, "stalled a look", || {
        fs::read_to_string(remote.place.join("stalled"))
            .ok()
            .filter(|pid| pid.ends_with('\n'))
    });
    let since = Instant::now();
    unmark("stall");
    let pid = stalled.trim();
    while Command::new("kill")
        .args(["-0", pid])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
    {
        // A look left to curl's own limit would run 300 seconds.
        assert!(
            since.elapsed() < Duration::from_secs(20),
            "the stalled look was not ended"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    lands("claude/two", "two.txt");

    // LAND-81 S3: a fetch of 300 KB that moves 2 KB a second, so for longer than 2 minutes, finishes, and the hand-in lands.
    mark("slow-fetch");
    let three = remote.agent("claude/three");
    // Bytes that do not compress, so the pack is as big as the file.
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let noise: Vec<u8> = (0..300_000)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 24) as u8
        })
        .collect();
    fs::write(three.join("three.bin"), noise).unwrap();
    git(&three, &["add", "-A"]);
    git(&three, &["commit", "-q", "-m", "three"]);
    let three_in = hand_in(&three, "claude/three", vec![]);
    answered("claude/three", &three_in);
    let commit = landed(remote.answer("claude/three", &three_in));
    assert_eq!(remote.at("main").unwrap(), commit);
    unmark("slow-fetch");

    // LAND-81 S4: a push that takes longer than 10 seconds finishes, and the answer is on the remote.
    mark("slow-push");
    lands("claude/four", "four.txt");
    unmark("slow-push");

    // LAND-81 S5, S6: one landing's push connects and never answers while another lands; the server ends the push at the longer limit, not 5 minutes, and both land on a later round.
    mark("stall-push");
    let five = remote.agent("claude/five");
    change(&five, "five.txt", "mine\n");
    let five_in = hand_in(&five, "claude/five", vec![]);
    polled(&log, "stalled a push", || {
        fs::read_to_string(remote.place.join("stalled-push")).ok()
    });
    unmark("stall-push");
    let six = remote.agent("claude/six");
    change(&six, "six.txt", "mine\n");
    let six_in = hand_in(&six, "claude/six", vec![]);
    answered("claude/five", &five_in);
    answered("claude/six", &six_in);
    for (branch, hand_in) in [("claude/five", &five_in), ("claude/six", &six_in)] {
        let commit = landed(remote.answer(branch, hand_in));
        // Git fails the test when main does not hold the landing.
        git(
            &remote.github,
            &["merge-base", "--is-ancestor", &commit, "main"],
        );
    }
}

#[test]
fn a_stalled_call_to_the_remote_is_ended_and_tried_again_sha1() {
    a_stalled_call_to_the_remote_is_ended_and_tried_again("sha1");
}

#[test]
fn a_stalled_call_to_the_remote_is_ended_and_tried_again_sha256() {
    a_stalled_call_to_the_remote_is_ended_and_tried_again("sha256");
}

/// Stops the background server the stand-in launchctl started, even when the test fails.
struct Background(PathBuf);

impl Drop for Background {
    fn drop(&mut self) {
        if let Ok(pid) = fs::read_to_string(&self.0) {
            let _ = Command::new("kill").arg(pid.trim()).status();
        }
    }
}

fn the_background_server_signs_in_as_the_terminal_does(format: &str) {
    let remote = Remote::new(format);
    let (tools, path) = remote.over_ssh();
    // A stand-in for the Mac's launchctl, which starts the launch agent as launchd does: with only the settings its file names.
    let pid = remote.place.join("background.pid");
    let _background = Background(pid.clone());
    tool(
        &tools.join("launchctl"),
        &format!(
            "#!/bin/sh\n\
             pid='{pid}'\n\
             case \"$1\" in\n\
             bootout) [ -f \"$pid\" ] && kill \"$(cat \"$pid\")\" && rm -f \"$pid\"; exit 0 ;;\n\
             bootstrap) plist=\"$3\" ;;\n\
             *) exit 0 ;;\n\
             esac\n\
             log=$(awk '/<key>StandardOutPath<\\/key>/{{getline; gsub(/.*<string>|<\\/string>.*/, \"\"); print}}' \"$plist\")\n\
             awk '/<key>EnvironmentVariables<\\/key>/{{e=1; next}} e && /<\\/dict>/{{e=0}} e && /<key>/{{gsub(/.*<key>|<\\/key>.*/, \"\"); k=$0}} e && /<string>/{{gsub(/.*<string>|<\\/string>.*/, \"\"); print k \"=\" $0}}' \"$plist\" > \"$plist.vars\"\n\
             awk '/<array>/{{a=1; next}} /<\\/array>/{{a=0}} a{{gsub(/.*<string>|<\\/string>.*/, \"\"); print}}' \"$plist\" > \"$plist.args\"\n\
             set --\n\
             while IFS= read -r line; do set -- \"$@\" \"$line\"; done < \"$plist.vars\"\n\
             while IFS= read -r line; do set -- \"$@\" \"$line\"; done < \"$plist.args\"\n\
             env -i HOME=\"$HOME\" \"$@\" < /dev/null >> \"$log\" 2>&1 &\n\
             echo $! > \"$pid\"\n",
            pid = pid.display()
        ),
    );
    let home = remote.place.join("home");
    fs::create_dir_all(&home).unwrap();
    let stay_up = |agent: Option<&str>, more: &[&str]| {
        let mut command = Command::new(SERVER);
        command
            .args(["start", "--stay-up"])
            .args(more)
            .current_dir(&remote.server)
            .env("HOME", &home)
            .env("PATH", &path)
            .env_remove("SSH_AUTH_SOCK");
        if let Some(agent) = agent {
            command.env("SSH_AUTH_SOCK", agent);
        }
        command.output().unwrap()
    };

    // LAND-44 S3: the terminal that starts it has no SSH agent, so the background server cannot reach the remote, and the terminal says so with git's own words.
    // The branch is named, so the terminal itself asks the remote nothing.
    let out = stay_up(None, &["--branch", "main"]);
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains(REFUSED), "{said}");

    // LAND-44 S2: the terminal signs in through an SSH agent, and the background server does too: work lands.
    // LAND-76 S3 and LAND-78 S5: the time limit and the key the owner gives are kept by the server started at each login.
    let key = remote.place.join("landfall-key");
    fs::write(&key, KEY).unwrap();
    // The server keeps the key's real path, which differs where a folder above it is a link, as /tmp is on a Mac.
    let key = fs::canonicalize(&key).unwrap().display().to_string();
    let out = stay_up(
        Some(SSH_AGENT),
        &["--agent-limit", "20m", "--ssh-key", key.as_str()],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let kept: String = fs::read_dir(home.join("Library/LaunchAgents"))
        .unwrap()
        .flatten()
        .filter(|entry| entry.path().to_string_lossy().ends_with(".plist.args"))
        .map(|entry| fs::read_to_string(entry.path()).unwrap())
        .collect();
    assert!(kept.contains("--agent-limit\n20m\n"), "{kept}");
    assert!(kept.contains(&format!("--ssh-key\n{key}\n")), "{kept}");
    let one = remote.agent("claude/background");
    change(&one, "b.txt", "new\n");
    landed(remote.answer(
        "claude/background",
        &hand_in(&one, "claude/background", vec![]),
    ));
}

#[test]
fn the_background_server_signs_in_as_the_terminal_does_sha1() {
    the_background_server_signs_in_as_the_terminal_does("sha1");
}

#[test]
fn the_background_server_signs_in_as_the_terminal_does_sha256() {
    the_background_server_signs_in_as_the_terminal_does("sha256");
}

/// A stand-in for the server's own key file, which only the stand-in ssh reads.
const KEY: &str = "landfall-test-secret\n";

impl Remote {
    /// Makes the remote take pushes to main only from the key at `key`, as a
    /// host's rule does, and points the owner's clone at it over ssh, through a
    /// stand-in ssh that tells the remote which key it was given with -i.
    /// While the file `hold` is in place, every push over that ssh waits at the remote.
    /// Hands back the PATH that finds that ssh first.
    fn held_to(&self, key: &Path) -> std::ffi::OsString {
        let tools = self.place.join("tools");
        fs::create_dir_all(&tools).unwrap();
        tool(
            &tools.join("ssh"),
            "#!/bin/sh\n\
             key=\n\
             while [ $# -gt 1 ]; do\n\
             \x20 [ \"$1\" = -i ] && key=$(cat \"$2\")\n\
             \x20 shift\n\
             done\n\
             if [ \"$key\" = not-taken-here ]; then\n\
             \x20 echo 'Permission denied (publickey).' >&2\n\
             \x20 exit 255\n\
             fi\n\
             SIGNED_IN=\"$key\" exec sh -c \"git ${1#git-}\"\n",
        );
        tool(
            &self.github.join("hooks/pre-receive"),
            &format!(
                "#!/bin/sh\n\
                 while [ -n \"${{SIGNED_IN+x}}\" ] && [ -e '{hold}' ]; do sleep 0.1; done\n\
                 while read old new name; do\n\
                 \x20 if [ \"$name\" = refs/heads/main ] && [ \"$SIGNED_IN\" != \"$(cat '{key}')\" ]; then\n\
                 \x20   echo 'only Landfall may push to main' >&2\n\
                 \x20   exit 1\n\
                 \x20 fi\n\
                 done\n",
                hold = self.place.join("hold").display(),
                key = key.display()
            ),
        );
        let url = format!("ssh://landfall-test{}", self.github.display());
        git(&self.server, &["remote", "set-url", "origin", &url]);
        std::env::join_paths(std::iter::once(tools).chain(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        )))
        .unwrap()
    }

    /// Pushes a commit on the remote's main with `subject` and the JSON `body`
    /// as `branch`, as the owner reports a red or an agent claims one with plain
    /// git, and waits for its answer.
    fn said(&self, branch: &str, subject: &str, body: &str) -> Told {
        self.answer(branch, &self.say(branch, subject, body))
    }

    /// Pushes the same commit as `said` does, and hands it back without waiting for its answer.
    fn say(&self, branch: &str, subject: &str, body: &str) -> String {
        let owner = self.place.join("owner");
        if !owner.exists() {
            git(&self.place, &["clone", "-q", "github", "owner"]);
        }
        git(&owner, &["fetch", "-q", "origin"]);
        let commit = git(
            &owner,
            &[
                "commit-tree",
                "origin/main^{tree}",
                "-p",
                "origin/main",
                "-m",
                subject,
                "-m",
                body,
            ],
        );
        git(
            &owner,
            &[
                "push",
                "-q",
                "origin",
                &format!("+{commit}:refs/heads/{branch}"),
            ],
        );
        commit
    }

    /// Every red the remote's reds file lists.
    fn reds(&self) -> Vec<RedTold> {
        serde_json::from_str(&git(
            &self.github,
            &["cat-file", "blob", "refs/landfall/reds:reds.json"],
        ))
        .unwrap()
    }

    /// The branches each merge or check agent was started for, one line each, in the order they started.
    fn agents_started(&self) -> Vec<String> {
        fs::read_to_string(self.place.join("agent-starts"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

fn the_server_pushes_with_a_key_of_its_own(format: &str) {
    let mut remote = Remote::new(format);
    let key = remote.place.join("landfall-key");
    fs::write(&key, KEY).unwrap();
    let path = remote.held_to(&key);
    let log = remote.place.join("server.log");
    let before = remote.at("main").unwrap();

    // LAND-78 S4: a key that is not there, cannot be read, is not taken by the remote, or is given for a remote that is not reached over ssh, or --ssh-key with no key after it, stops the server before it starts, naming the key.
    let missing = remote.place.join("no-such-key");
    // A folder cannot be read as a file by anyone, root included, so the test does not hang when it runs as root.
    let locked = remote.place.join("locked-key");
    fs::create_dir_all(&locked).unwrap();
    let not_taken = remote.place.join("not-taken-key");
    fs::write(&not_taken, "not-taken-here\n").unwrap();
    git(
        &remote.server,
        &[
            "remote",
            "add",
            "web",
            "https://landfall-test.invalid/repo.git",
        ],
    );
    let (key_at, locked_at, not_taken_at) = (
        key.to_str().unwrap(),
        locked.to_str().unwrap(),
        not_taken.to_str().unwrap(),
    );
    for given in [
        vec!["--ssh-key", missing.to_str().unwrap()],
        vec!["--ssh-key", locked_at],
        vec!["--ssh-key", not_taken_at],
        vec!["--remote", "web", "--ssh-key", key_at],
        vec!["--ssh-key"],
    ] {
        let out = Command::new(SERVER)
            .arg("start")
            .args(&given)
            .current_dir(&remote.server)
            .env("PATH", &path)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{said}");
        assert!(said.contains(given.last().unwrap()), "{said}");
    }

    // LAND-80: the stand-in claude is signed in, so a check agent starts after each clean landing and a merge agent combines a clash in a.txt; each runs no test.
    remote.merge_agent(
        "printf 'one\\nTWO and 2\\nthree\\n' > a.txt\n\
         echo '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\",\"structured_output\":{\"tests_run\":[],\"tests_in_repository\":3},\"usage\":{\"input_tokens\":10,\"output_tokens\":5,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0}}'",
    );

    // LAND-78 S2: the remote takes main only from Landfall's key and the server has none, so nothing lands and the agent is refused.
    remote.launch(&[("PATH", Path::new(&path))], &[]);
    waited_for(&log, "Landfall is taking work in");
    let red = |check: &str| {
        let told = remote.said(
            "owner/report",
            RED,
            &format!(r#"{{"check":"{check}","printed":"broken","landings":["{before}"]}}"#),
        );
        assert!(matches!(told, Told::Reported { .. }), "{told:?}");
    };
    red("first");
    red("second");
    let claim = |branch: &str, number: u64| {
        let told = remote.said(branch, CLAIM, &format!(r#"{{"red":{number}}}"#));
        assert!(matches!(told, Told::Claimed { .. }), "{told:?}");
    };
    claim("claude/one", 1);
    claim("claude/three", 2);
    // Each red is still open and still held by the agent that claimed it.
    let held = |remote: &Remote| {
        let reds = remote.reds();
        assert_eq!(
            reds.iter()
                .map(|red| (red.claimed_by.clone(), red.fixed.clone()))
                .collect::<Vec<_>>(),
            [
                (Some("claude/one".to_string()), None),
                (Some("claude/three".to_string()), None)
            ],
            "{reds:?}"
        );
    };
    let one = remote.agent("claude/one");
    change(&one, "b.txt", "from one\n");
    let refused = git(&one, &["rev-parse", "HEAD"]);
    let told = remote.answer("claude/one", &hand_in(&one, "claude/one", vec![]));
    assert!(matches!(told, Told::Refused { .. }), "{told:?}");
    assert_eq!(remote.at("main").unwrap(), before);
    // LAND-80 S2: the refused landing marked no red fixed.
    held(&remote);

    // LAND-80 S3: two hand-ins come in one push and both move the server's branch while the remote holds the first push, which it then refuses, so both are refused and neither marks its red fixed.
    let three = remote.agent("claude/three");
    change(&one, "d.txt", "again from one\n");
    change(&three, "e.txt", "from three\n");
    let one_work = git(&one, &["rev-parse", "HEAD"]);
    let three_work = git(&three, &["rev-parse", "HEAD"]);
    git(&one, &["fetch", "-q", three.to_str().unwrap(), &three_work]);
    let (one_hand_in, three_hand_in) = (
        hand_in_commit(&one, "HEAD", vec![]),
        hand_in_commit(&one, &three_work, vec![]),
    );
    fs::write(remote.place.join("hold"), "").unwrap();
    git(
        &one,
        &[
            "push",
            "-q",
            "origin",
            &format!("+{one_hand_in}:refs/heads/claude/one"),
            &format!("+{three_hand_in}:refs/heads/claude/three"),
        ],
    );
    let copy = remote.server.join(".git/landfall/repo.git");
    polled(&log, "both landings moved the server's branch", || {
        [&one_work, &three_work]
            .iter()
            .all(|work| {
                Command::new("git")
                    .arg("--git-dir")
                    .arg(&copy)
                    .args(["merge-base", "--is-ancestor", work, "main"])
                    .status()
                    .unwrap()
                    .success()
            })
            .then_some(())
    });
    fs::remove_file(remote.place.join("hold")).unwrap();
    for (branch, hand_in) in [
        ("claude/one", &one_hand_in),
        ("claude/three", &three_hand_in),
    ] {
        let told = remote.answer(branch, hand_in);
        assert!(matches!(told, Told::Refused { .. }), "{told:?}");
    }
    assert_eq!(remote.at("main").unwrap(), before);
    held(&remote);
    remote.stop();

    // LAND-78 S1: started with the key, the server lands the next hand-in, and the refused work never reaches main.
    remote.launch(
        &[("PATH", Path::new(&path))],
        &["--ssh-key", key.to_str().unwrap()],
    );
    let two = remote.agent("claude/two");
    change(&two, "c.txt", "from two\n");
    change(&two, "a.txt", "one\nTWO\nthree\n");
    let commit = landed(remote.answer("claude/two", &hand_in(&two, "claude/two", vec![])));
    assert_eq!(remote.at("main").unwrap(), commit);
    let holds_refused = Command::new("git")
        .arg("--git-dir")
        .arg(&remote.github)
        .args(["merge-base", "--is-ancestor", &refused, &commit])
        .status()
        .unwrap();
    assert!(!holds_refused.success());

    // LAND-80 S1 and S5: the agent refused before hands in again and it lands, its red shows fixed by that landing, and one check agent starts on it and notes it.
    change(&one, "f.txt", "once more from one\n");
    let one_landed = landed(remote.answer("claude/one", &hand_in(&one, "claude/one", vec![])));
    let fixed = polled(&log, "red 1 showed fixed", || {
        let reds = remote.reds();
        reds[0].fixed.is_some().then_some(reds)
    });
    assert_eq!(
        fixed[0].fixed.as_deref(),
        Some(one_landed.as_str()),
        "{fixed:?}"
    );
    assert_eq!(fixed[1].fixed, None, "{fixed:?}");
    polled(&log, "one's landing got its note", || {
        note_on(&remote.github, &one_landed)
    });
    remote.stop();

    // LAND-80 S7: three clashes with two in a.txt, a merge agent combines the two, and the remote refuses the combined landing, so three is refused and its red is not marked fixed.
    remote.launch(&[("PATH", Path::new(&path))], &[]);
    change(&three, "a.txt", "one\n2\nthree\n");
    let told = remote.answer("claude/three", &hand_in(&three, "claude/three", vec![]));
    assert!(matches!(told, Told::Refused { .. }), "{told:?}");
    assert_eq!(remote.at("main").unwrap(), one_landed);
    // A red reported after the refusal is announced in a later round, with every red as the server keeps it by then.
    let told = remote.said(
        "owner/report",
        RED,
        &format!(r#"{{"check":"third","printed":"broken","landings":["{one_landed}"]}}"#),
    );
    assert!(matches!(told, Told::Reported { .. }), "{told:?}");
    let reds = remote.reds();
    assert_eq!(
        reds[1].claimed_by.as_deref(),
        Some("claude/three"),
        "{reds:?}"
    );
    assert_eq!(reds[1].fixed, None, "{reds:?}");

    // LAND-80 S2, S3, S5 and S7: a check agent started only for the two landings the remote took, once each, and a merge agent for three's clash; none for a refused landing.
    assert_eq!(
        remote.agents_started(),
        ["claude/two", "claude/one", "claude/three"]
    );

    // LAND-78 S6: the key's secret is never written to the log.
    let said = fs::read_to_string(&log).unwrap();
    assert!(!said.contains("landfall-test-secret"), "{said}");
}

#[test]
fn the_server_pushes_with_a_key_of_its_own_sha1() {
    the_server_pushes_with_a_key_of_its_own("sha1");
}

#[test]
fn the_server_pushes_with_a_key_of_its_own_sha256() {
    the_server_pushes_with_a_key_of_its_own("sha256");
}
