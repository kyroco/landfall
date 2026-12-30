// Agents hand work in on their own branches of the repository's remote, and
// the server, started with plain `start` in a clone, lands it and writes the
// answer back there (LAND-33, LAND-35, ADR-0024, ADR-0026). A local bare
// repository stands in for GitHub, and each agent is a plain clone that
// pushes with git.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use landfall_core::{CheckName, Known, ResultStore};
use landfall_door::remote::{CLAIM, HAND_IN, HandIn, RED, RELEASE, Reported};
use landfall_door::wire::{Ran, RedTold, Said, Told};
use pluck_rust::unlabeled;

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

/// What keeps a test's program to the test's own place: the folders it makes for agents go in place/tmp, not in the temporary folder of whoever runs the tests, and it asks no one whether a newer Landfall is out.
fn kept_here(place: &Path) -> [(&'static str, String); 2] {
    let tmp = place.join("tmp");
    fs::create_dir_all(&tmp).unwrap();
    [
        ("TMPDIR", tmp.display().to_string()),
        (
            "LANDFALL_RELEASES",
            format!("file://{}", place.join("no-releases").display()),
        ),
    ]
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

    /// The server's program: the one `install` put in place, else the one just built.
    fn program(&self) -> PathBuf {
        let installed = self.place.join("installed/landfall-server");
        if installed.exists() {
            installed
        } else {
            PathBuf::from(SERVER)
        }
    }

    /// Puts a landfall-server that says it is `version` in place of the one there, whole, as an install does. It runs the one just built, under the name it was started by.
    fn install(&self, version: &str) {
        let folder = self.place.join("installed");
        fs::create_dir_all(&folder).unwrap();
        let new = folder.join("new");
        tool(
            &new,
            &format!(
                "#!/bin/bash\n\
                 [ \"$1\" = --version ] && {{ echo 'landfall-server {version}'; exit 0; }}\n\
                 echo 'running {version}'\n\
                 exec -a \"$0\" '{SERVER}' \"$@\"\n"
            ),
        );
        fs::rename(new, folder.join("landfall-server")).unwrap();
    }

    fn start(&mut self) {
        self.start_with(&[]);
    }

    /// Starts the server with `envs` set and no flags of the owner's.
    /// The stand-in claude in place/bin comes first on its PATH, so it never finds the real one.
    fn start_with(&mut self, envs: &[(&str, &Path)]) {
        self.launch(envs, &[]);
    }

    /// Starts the server with `envs` set and the owner's `flags` after start, looking for work every 2 seconds, so no test waits longer than it must.
    fn launch(&mut self, envs: &[(&str, &Path)], flags: &[&str]) {
        self.launch_as_typed(envs, &[&["--check-github-every", "2s"], flags].concat());
    }

    /// Starts the server with `envs` set and only the `flags` given.
    fn launch_as_typed(&mut self, envs: &[(&str, &Path)], flags: &[&str]) {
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
        // With few files open at once, as macOS starts a program in the background.
        let serving = Command::new("sh")
            .args(["-c", "ulimit -S -n 256; exec \"$0\" \"$@\""])
            .arg(self.program())
            .arg("start")
            .args(flags)
            .current_dir(&self.server)
            // A home of its own, so no built copy is kept in the home of whoever runs the tests.
            .env("HOME", self.home())
            .envs(kept_here(&self.place))
            .envs(envs.iter().copied())
            .env("PATH", &path)
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        self.serving = Some(serving);
    }

    /// Makes the stand-in claude signed in and keeps each run's arguments and prompt, noting the first branch the prompt names; a run that takes its input as JSON lines prints at once what `on_message` writes to 4, and answers once per turn, and a message that arrives during a turn is taken into that turn, as the real claude does, while any other run runs `on_message` once after its whole prompt, which it can read as `$asked`.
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
                 printf '%s\\n' \"$@\" > '{learned}-args'\n\
                 echo learned >> '{learned}'\n\
                 n=$(wc -l < '{learned}' | tr -d ' ')\n\
                 answer=$(sed -n \"${{n}}p\" '{answers}' 2>/dev/null)\n\
                 [ -n \"$answer\" ] || answer=$(tail -n 1 '{answers}' 2>/dev/null)\n\
                 [ -n \"$answer\" ] || answer='{{\"setup\":\"\",\"read\":[]}}'\n\
                 echo \"{{\\\"type\\\":\\\"result\\\",\\\"subtype\\\":\\\"success\\\",\\\"is_error\\\":false,\\\"result\\\":\\\"done\\\",\\\"structured_output\\\":$answer,\\\"usage\\\":{{\\\"input_tokens\\\":1,\\\"output_tokens\\\":1,\\\"cache_creation_input_tokens\\\":0,\\\"cache_read_input_tokens\\\":0}}}}\"\n\
                 exit 0 ;;\n\
                 esac\n\
                 printf '%s\\n' \"$@\" > '{args}'\n\
                 if grep -qx -e --input-format '{args}'; then\n\
                 lines=$(mktemp)\n\
                 exec 3<&0 4>&1\n\
                 cat <&3 > \"$lines\" 4>&- &\n\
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

    /// The server's home by a short path, since the path of the socket it answers `watch` on may hold about 100 characters on a Mac and the build folder's path can be longer than that.
    fn home(&self) -> PathBuf {
        let short = self.short();
        if fs::symlink_metadata(&short).is_err() {
            std::os::unix::fs::symlink(&self.place, &short).unwrap();
        }
        short.join("home")
    }

    fn short(&self) -> PathBuf {
        Path::new("/tmp").join(format!(
            "lf-{}",
            self.place.file_name().unwrap().to_string_lossy()
        ))
    }

    /// What `landfall-server watch` prints, run in `folder` with its output in a pipe, where it prints once and ends.
    fn watched(&self, folder: &Path) -> String {
        let out = Command::new(SERVER)
            .args(["watch", "--last", "1h"])
            .current_dir(folder)
            .env("HOME", self.home())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// Waits until `landfall-server watch` shows a line that holds each of `parts`.
    fn shows(&self, parts: &[&str]) {
        let what = format!("watch shows {parts:?}");
        polled(&self.place.join("server.log"), &what, || {
            self.watched(&self.server)
                .lines()
                .any(|line| parts.iter().all(|part| line.contains(part)))
                .then_some(())
        });
    }

    fn stop(&mut self) {
        if let Some(mut serving) = self.serving.take() {
            let _ = serving.kill();
            let _ = serving.wait();
        }
    }

    /// Stops the server and starts one in a new clone of the remote, as when the owner moves it to another machine.
    fn start_in_new_clone(&mut self) {
        self.stop();
        fs::rename(&self.server, self.place.join("server-before")).unwrap();
        git(&self.place, &["clone", "-q", "github", "server"]);
        self.start();
    }

    /// Whether `folder` is under a .git folder of the test's own, wherever the tests themselves are run.
    fn under_git(&self, folder: &str) -> bool {
        let place = self.place.display().to_string();
        folder.replacen(&place, "", 1).contains("/.git/")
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
                // The answer's first parent is what it answers; a second is the answer before it.
                let parent = lines.next().unwrap().split(' ').next().unwrap();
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
                if answers_with(&shown, hand_in, "landfall: taken") {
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
        let _ = fs::remove_file(self.short());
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

/// How many seconds passed between the second and third times `remote`'s server asked the remote for `refs`, by the times git wrote in its `trace`. The first time is left out, since the first look for hand-ins has a whole fetch to do.
fn between_looks(remote: &Remote, trace: &Path, refs: &str) -> f64 {
    let refs = format!("\"{refs}\"");
    let looked = polled(&remote.place.join("server.log"), "three looks", || {
        let events = fs::read_to_string(trace).unwrap_or_default();
        let at: Vec<jiff::Timestamp> = events
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|event| {
                let argv = event["argv"].to_string();
                event["event"] == "start" && argv.contains("\"ls-remote\"") && argv.contains(&refs)
            })
            .map(|event| event["time"].as_str().unwrap().parse().unwrap())
            .collect();
        (at.len() >= 3).then_some(at)
    });
    looked[2].duration_since(looked[1]).as_secs_f64()
}

#[unlabeled(
    "landfall-server's serve and RemoteDoor::serve decide this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn land_157_s1_the_server_waits_the_time_its_owner_gave_between_two_looks() {
    let mut remote = Remote::new("sha1");
    let trace = remote.place.join("trace.json");
    // The remote is out of reach when the server starts, and comes back once the server has tried again.
    let away = remote.place.join("away");
    fs::rename(&remote.github, &away).unwrap();
    remote.launch_as_typed(
        &[("GIT_TRACE2_EVENT", &trace)],
        &["--branch", "main", "--check-github-every", "4s"],
    );
    let out_of_reach = between_looks(&remote, &trace, "HEAD");
    fs::rename(&away, &remote.github).unwrap();
    let in_reach = between_looks(&remote, &trace, "refs/landfall/*");
    // Without the option it would wait 10 seconds.
    for waited in [out_of_reach, in_reach] {
        assert!(
            (4.0..10.0).contains(&waited),
            "{out_of_reach} then {in_reach}"
        );
    }
}

#[unlabeled(
    "landfall-server's serve and RemoteDoor::serve decide this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn land_157_s2_a_server_given_no_time_waits_ten_seconds_between_two_looks() {
    let mut remote = Remote::new("sha1");
    let trace = remote.place.join("trace.json");
    remote.launch_as_typed(&[("GIT_TRACE2_EVENT", &trace)], &[]);
    let waited = between_looks(&remote, &trace, "refs/landfall/*");
    assert!((10.0..20.0).contains(&waited), "{waited}");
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
    // The agent joined a side branch of its own with a merge, whose subject says nothing of what the work did.
    git(&one, &["switch", "-q", "-c", "side"]);
    change(&one, "c.txt", "c\n");
    git(&one, &["switch", "-q", "-"]);
    git(
        &one,
        &[
            "merge",
            "-q",
            "--no-ff",
            "side",
            "-m",
            "Merge branch 'side' into claude/landing",
        ],
    );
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
    let handed = hand_in(&one, "claude/landing", vec![reported]);
    let commit = landed(remote.answer("claude/landing", &handed));
    // A look that began just before the hand-in was pushed can already see it, and is not counted.
    let (looked, landed_it) = looks(&trace, traced);
    assert!(looked <= 1 && landed_it, "{looked} looks");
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
    // LAND-49 S6 and LAND-152: the landing's title is the agent's branch and the longest subject of its own commits, the other subjects follow, and the work it landed is a trailer.
    let message = git(&remote.github, &["log", "-1", "--format=%B", &commit]);
    assert_eq!(
        message,
        format!(
            "claude/landing: change landfall.toml\n\n- change c.txt\n- change b.txt\n\nLandfall-Work: {work}"
        ),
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
    // LAND-111: once claude/landing is gone from the remote, a branch named inside it hands in and gets its answer, though the old branch's answer had that name's place.
    git(&one, &["push", "-q", "origin", ":claude/landing"]);
    let inside = remote.agent("claude/landing/tests");
    change(&inside, "f.txt", "inside\n");
    let handed = hand_in(&inside, "claude/landing/tests", vec![]);
    landed(remote.answer("claude/landing/tests", &handed));
    remote.told_once("claude/landing/tests", &handed, "landed");

    // LAND-122 (ADR-0026): once the remote has a branch named landing, a server started with no flags lands work there and leaves main as it was.
    remote.stop();
    git(&remote.github, &["branch", "landing", "main"]);
    let main = remote.at("main");
    remote.start();
    let late = remote.agent("claude/late");
    change(&late, "e.txt", "late\n");
    let late_landed = landed(remote.answer("claude/late", &hand_in(&late, "claude/late", vec![])));
    assert_eq!(remote.at("landing").as_deref(), Some(late_landed.as_str()));
    assert_eq!(remote.at("main"), main);
}

#[unlabeled(
    "RemoteDoor::round, with Flow::bring_in, decides this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn a_hand_in_lands_and_is_answered_on_the_remote_sha1() {
    lands_and_answers_on_the_remote("sha1");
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
            let shown = git(&remote.github, &["log", "-1", "--format=%P%n%s", id]);
            assert!(!answers_with(&shown, &handed, "landfall: taken"), "{shown}");
        }
    }
    // Work that changed the same line as the push that beat it is answered as a clash.
    let same_line = remote.agent("claude/same-line");
    let dropped = remote.agent("claude/dropped");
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

#[unlabeled(
    "Flow::tell_clash, with remote::Remote::make_way, decides this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn hand_ins_that_clash_sha1() {
    hand_ins_that_clash("sha1");
}

fn a_text_clash_is_combined_by_one_merge_agent(format: &str) {
    let mut remote = Remote::new(format);
    // The combined text breaks clash.sh, which passes on each side alone.
    remote.with_tests(&[
        (
            "landfall.toml",
            "[after_landing]\nlist = \"ls *.sh\"\nrun = 'for test in \"$@\"; do sh \"$test\" || exit 1; done'\n",
        ),
        (
            "clash.sh",
            "if grep -q 'TWO and 2' a.txt; then echo clash.sh broke; exit 1; fi\n",
        ),
        ("calm.sh", "exit 0\n"),
        (".gitignore", "*.log\n"),
    ]);
    // The stand-in agent waits for the go file, then writes the combined text into a.txt in its folder, runs calm.sh with the run command its message names, and answers that one test passed and two failed, once for each turn it takes.
    let go = remote.place.join("go");
    let ran = remote.place.join("ran-calm");
    remote.merge_agent(&format!(
        "echo '{{\"type\":\"assistant\",\"parent_tool_use_id\":null,\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"private words\"}},{{\"type\":\"tool_use\",\"id\":\"t1\",\"name\":\"Edit\",\"input\":{{\"file_path\":\"'\"$(pwd -P)\"'/a.txt\",\"new_string\":\"private words\"}}}}]}}}}' >&4\n\
         while [ ! -e '{}' ]; do sleep 0.1; done\n\
         printf 'one\\nTWO and 2 and II\\nthree\\n' > a.txt\n\
         run=$(grep -o '/[^` ]*/run NAME' \"$lines\" | head -n 1)\n\
         \"${{run% NAME}}\" calm.sh > /dev/null && touch '{}'\n\
         echo five > five.log; echo five > 13-five.txt\n\
         echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\",\"structured_output\":{{\"tests_run\":[{{\"command\":\"good\",\"passed\":true}},{{\"command\":\"sh clash.sh\",\"passed\":false,\"printed\":\"clash.sh broke\"}},{{\"command\":\"sh calm.sh\",\"passed\":false}}]}},\"usage\":{{\"input_tokens\":10,\"output_tokens\":5,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0}}}}'",
        go.display(),
        ran.display()
    ));
    // LAND-166: the owner lists a command for the fixing agent, and the merge agent is given none of it.
    remote.launch(&[], &["--fixing-agent-may-run", "sh owners.sh"]);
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
    // Five changes a.txt the way two and three do, so it clashes as text while the merge agent still waits. It also adds a file the repository ignores, and one that the agent gives another number.
    fs::write(five.join("a.txt"), "one\nII\nthree\n").unwrap();
    fs::write(five.join("five.log"), "five\n").unwrap();
    fs::write(five.join("12-five.txt"), "five\n").unwrap();
    git(&five, &["add", "-f", "-A", "."]);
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
    // LAND-65 S2: watch shows the merge agent with each work it combines, the file and its latest step, and nothing the agent wrote.
    remote.shows(&["Merge agents", " 1"]);
    remote.shows(&[
        "claude/three + claude/five + main",
        "a.txt, ",
        "changing a.txt",
    ]);
    assert!(!remote.watched(&remote.server).contains("private words"));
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
    // LAND-152: the merge agent's combined work is titled with each agent's branch, and the landing that merged it onto four's work keeps that title, whichever agent's thread landed it.
    let combined = git(
        &remote.github,
        &[
            "log",
            "--format=%s",
            "--fixed-strings",
            "--grep=Combined by Landfall's merge agent.",
            &commit,
        ],
    );
    assert_eq!(
        combined,
        "claude/three, claude/five: Spell two in Roman numerals"
    );
    assert_eq!(
        git(&remote.github, &["log", "-1", "--format=%s", &commit]),
        "claude/three, claude/five: Spell two in Roman numerals"
    );
    assert_eq!(
        git(&remote.github, &["show", &format!("{commit}:nine.txt")]),
        "nine"
    );
    // LAND-102: each file a work brings lands, under the name the agent gave it.
    let held = git(&remote.github, &["ls-tree", "--name-only", &commit]);
    for (file, there) in [
        ("five.log", true),
        ("13-five.txt", true),
        ("12-five.txt", false),
    ] {
        assert_eq!(held.lines().any(|held| held == file), there, "{held}");
    }
    // Two's and four's clean landings each get a note, with no agent started for them.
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
    // And it may do only what it is allowed by name, since nobody is there to say yes.
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--permission-mode", "dontAsk"]),
        "{args:?}"
    );
    // LAND-148 S1: what it is allowed is this list and nothing more: the files in its folder, looking at git history, taking files away or renaming them with git, and the tests the shared branch's landfall.toml names, which Landfall writes in a folder of its own. Git push, and git writing or reading a file elsewhere, are refused, and Claude Code's sandbox is on and hides the files that hold keys.
    let after = |flag: &str| {
        args.windows(2)
            .find(|pair| pair[0] == flag)
            .map(|pair| pair[1])
            .unwrap_or_default()
    };
    let allowed = after("--allowedTools");
    let prompt = fs::read_to_string(remote.place.join("prompt.txt")).unwrap();
    // LAND-159 S2: it may not commit, and is not told that it may.
    assert!(!prompt.contains("git add"), "{prompt}");
    assert!(!prompt.contains("git commit"), "{prompt}");
    assert!(!prompt.contains("owners.sh"), "{prompt}");
    let history = "Read(./**) Edit(./**) Write(./**) Bash(git log *) Bash(git show *) Bash(git status *) Bash(git rm *) Bash(git mv *) Bash(git clean *)";
    // LAND-148 S6: on a machine where the sandbox can't run, the server says so once, with the flag that allows the tests anyway, and by default the agent gets no command that runs the repository's code.
    let log = fs::read_to_string(&server_log).unwrap();
    if log.contains("Claude Code's sandbox can't run here") {
        assert_eq!(
            log.matches("--agents-run-tests-without-sandbox").count(),
            1,
            "{log}"
        );
        assert_eq!(allowed, history);
        assert!(
            prompt.contains("- none, since Claude Code's sandbox can't run on this machine"),
            "{prompt}"
        );
        assert!(!ran.exists());
    } else {
        let run = allowed
            .split(" Bash(")
            .find_map(|rule| rule.strip_suffix("/run *)"))
            .expect("the run command is allowed");
        assert!(run.contains(".commands/landfall-merge-"), "{run}");
        assert_eq!(
            allowed,
            format!("{history} Bash({run}/list *) Bash({run}/run *)")
        );
        // S2: the run command Landfall wrote runs the tests it is given, and is taken away after the agent.
        assert!(ran.exists());
        assert!(!Path::new(run).exists(), "{run}");
        assert!(prompt.contains(&format!("{run}/run NAME...")), "{prompt}");
    }
    assert_eq!(
        after("--disallowedTools"),
        "Bash(git push:*) Bash(git *--output*) Bash(git *--no-index*) Bash(git *--pathspec*)"
    );
    let settings: serde_json::Value = serde_json::from_str(after("--settings")).unwrap();
    assert_eq!(settings["sandbox"]["enabled"], true, "{settings}");
    assert_eq!(
        settings["sandbox"]["allowUnsandboxedCommands"], false,
        "{settings}"
    );
    assert!(
        settings["sandbox"].get("excludedCommands").is_none(),
        "{settings}"
    );
    assert!(
        settings["sandbox"]["credentials"]["files"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!({"path": "~/.ssh", "mode": "deny"})),
        "{settings}"
    );
    // LAND-154: Claude Code's own sign-in is hidden too, and the agent's commands may not write the commits, refs or HEAD of the store, which Landfall trusts later outside the sandbox.
    assert!(
        settings["sandbox"]["credentials"]["files"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!({"path": "~/.claude/.credentials.json", "mode": "deny"})),
        "{settings}"
    );
    let store = fs::canonicalize(remote.server.join(".git/landfall/merge.git")).unwrap();
    let kept = settings["sandbox"]["filesystem"]["denyWrite"]
        .as_array()
        .unwrap();
    for part in ["objects", "refs", "HEAD", "packed-refs"] {
        let path = store.join(part).display().to_string();
        assert!(kept.contains(&serde_json::json!(path)), "{settings}");
    }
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
    // LAND-99 S12: the combined landing is checked like any other, and the test it breaks is listed as failed and opens a red, though the work landed.
    let note = polled(&server_log, "the combined landing got its note", || {
        note_on(&remote.github, &commit)
    });
    assert!(note.contains("clash.sh (failed)"), "{note}");
    let onto = git(&remote.github, &["rev-parse", &format!("{commit}^1")]);
    let red = polled(&server_log, "the merge's failed test was announced", || {
        reds_on(&remote)
            .into_iter()
            .find(|red| red["check"] == "clash.sh")
    });
    assert_eq!(red["landings"], serde_json::json!([onto, commit]), "{red}");
    // One merge agent started for the clash, and nothing else started an agent.
    let starts = fs::read_to_string(remote.place.join("agent-starts")).unwrap_or_default();
    assert_eq!(starts, "claude/three\n");
}

#[unlabeled(
    "AgentMerge::combine decides this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn a_text_clash_is_combined_by_one_merge_agent_sha1() {
    a_text_clash_is_combined_by_one_merge_agent("sha1");
}

#[unlabeled(
    "AgentMerge::combine decides this in the server, and the test kills it, so Pluck cannot count it"
)]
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
    // LAND-86 S1: a landing nothing was run on gets a note saying it was not checked.
    let note = polled(
        &remote.place.join("server.log"),
        "two's note said it was not checked",
        || note_on(&remote.github, &two_landed),
    );
    assert!(
        note.starts_with(NOT_CHECKED) && note.contains("names nothing to run"),
        "{note}"
    );
    change(&three, "a.txt", "one\n2\nthree\n");
    let handed_three = hand_in(&three, "claude/three", vec![]);
    waited_for(&starts, "claude/three\nclaude/three");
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
    // Work that did not land is still on its branch.
    assert_eq!(remote.at("claude/three").unwrap(), handed_three);
    // The server starts the agent once more after the first failure, and five's clash joins that second try, so exactly two starts are seen, both for three.
    let started = fs::read_to_string(&starts).unwrap_or_default();
    assert_eq!(started, "claude/three\nclaude/three\n");
    let told = remote.told("claude/three", &handed_three);
    assert!(
        told.iter()
            .any(|line| line.contains("not landed, needs a person")),
        "{told:?}"
    );
}

#[unlabeled(
    "AgentMerge::run_merge decides this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn a_merge_agent_that_fails_twice_needs_a_person_sha1() {
    a_merge_agent_that_fails_twice_needs_a_person("sha1");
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
    // The server was stopped after it landed four's work, as Landfall and no one else, and before it wrote the answer.
    let four = git(&folders[0], &["rev-parse", "HEAD"]);
    git(
        &server,
        &["fetch", "-q", folders[0].to_str().unwrap(), "claude/four"],
    );
    let merged = git(
        &server,
        &[
            "-c",
            "committer.name=Landfall",
            "-c",
            "committer.email=landfall@localhost",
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
    // LAND-106: seven changes the line four changed, so it clashes and is not landed.
    let seven = remote.agent("claude/seven");
    change(&seven, "a.txt", "1\ntwo\nthree\n");
    let handed_seven = hand_in(&seven, "claude/seven", vec![]);
    remote.start();
    let landings_at: Vec<String> = handed
        .iter()
        .map(|(name, hand_in)| landed(remote.answer(name, hand_in)))
        .collect();
    assert!(matches!(
        remote.answer("claude/seven", &handed_seven),
        Told::Clash { .. }
    ));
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
    // LAND-106: someone puts a.txt back, so seven's work would now merge cleanly, and the owner serves the repository from another clone.
    let seven_answer = remote.at("refs/landfall/answers/claude/seven");
    let person = remote.agent("person");
    persons(&person, "a.txt", "one\ntwo\nthree\n");
    git(&person, &["push", "-q", "origin", "HEAD:main"]);
    let main = remote.at("main").unwrap();
    // Five's and six's landings each got a note there.
    let noted: Vec<(&String, String)> = landings_at[1..]
        .iter()
        .map(|landing| {
            let note = polled(&remote.place.join("server.log"), "a landing's note", || {
                note_on(&remote.github, landing)
            });
            (landing, note)
        })
        .collect();
    // The first clone's server also opened a red, which the remote's reds file lists with five's and six's kept results.
    let told = remote.said(
        "owner/report",
        RED,
        &format!(r#"{{"check":"t-old.sh","printed":"broken","landings":["{main}"]}}"#),
    );
    assert!(matches!(told, Told::Reported { .. }), "{told:?}");
    // Six's branch is taken away, so its answer in the first clone's server names a branch that is gone.
    git(&folders[2], &["push", "-q", "origin", ":claude/six"]);
    remote.stop();
    git(&remote.place, &["clone", "-q", "github", "other"]);
    remote.server = remote.place.join("other");
    remote.start();
    // Eight lands from the other clone; seven, never handed in again, does not land, and every answer and note the first clone's server wrote stays.
    let eight = remote.agent("claude/eight");
    change(&eight, "eight.txt", "eight\n");
    let eight_txt = format!("file:{}", git(&eight, &["rev-parse", "HEAD:eight.txt"]));
    let reported = Reported {
        check: "other".to_string(),
        ran: Ran {
            passed: true,
            inputs: vec![("eight.txt".to_string(), Some(eight_txt.clone()), false)],
            printed_last: String::new(),
        },
    };
    let handed_eight = hand_in(&eight, "claude/eight", vec![reported]);
    let eight_landed = landed(remote.answer("claude/eight", &handed_eight));
    let told = remote.said(
        "owner/report",
        RED,
        &format!(r#"{{"check":"t-new.sh","printed":"broken too","landings":["{eight_landed}"]}}"#),
    );
    assert!(matches!(told, Told::Reported { .. }), "{told:?}");
    polled(&remote.place.join("server.log"), "eight's note", || {
        any_note_on(&remote.github, &eight_landed)
    });
    std::thread::sleep(Duration::from_secs(5));
    assert_eq!(
        git(
            &remote.github,
            &["rev-list", "--first-parent", &format!("{main}..main")]
        ),
        eight_landed
    );
    assert_eq!(
        remote.at("refs/landfall/answers/claude/seven"),
        seven_answer
    );
    let kept: Vec<Option<String>> = handed
        .iter()
        .map(|(name, _)| remote.at(&format!("refs/landfall/answers/{name}")))
        .collect();
    assert_eq!(kept, answers);
    // The results the first clone's server kept are still there.
    let file = remote.place.join("kept.sqlite");
    let bytes = Command::new("git")
        .arg("--git-dir")
        .arg(&remote.github)
        .args(["show", "refs/landfall/results:results.sqlite"])
        .output()
        .unwrap()
        .stdout;
    fs::write(&file, bytes).unwrap();
    let results = landfall_results::SqliteResults::open(&file).unwrap();
    let known = results
        .lookup(&CheckName("good".to_string()), &mut |path| {
            Ok((path == "a.txt").then(|| a_txt.clone()))
        })
        .unwrap();
    assert!(matches!(known, Known::Passed { .. }), "{known:?}");
    // Both reds are listed, each with its own number.
    let reds = remote.reds();
    let mut checks: Vec<(&str, u64)> = reds
        .iter()
        .map(|red| (red.check.as_str(), red.red))
        .collect();
    checks.sort();
    assert!(
        checks.len() == 2
            && checks[0].0 == "t-new.sh"
            && checks[1].0 == "t-old.sh"
            && checks[0].1 != checks[1].1,
        "{checks:?}"
    );
    for (landing, note) in &noted {
        assert_eq!(note_on(&remote.github, landing).as_ref(), Some(note));
    }
    // A branch named inside six's clashes in the other clone, and the owner goes back to the first clone, whose server still holds six's answer.
    let inside = remote.agent("claude/six/tests");
    persons(&person, "a.txt", "one\ntwo\nTHREE\n");
    git(&person, &["push", "-q", "origin", "HEAD:main"]);
    change(&inside, "a.txt", "one\ntwo\n3\n");
    let handed_inside = hand_in(&inside, "claude/six/tests", vec![]);
    assert!(matches!(
        remote.answer("claude/six/tests", &handed_inside),
        Told::Clash { .. }
    ));
    // Its agent then commits on top, so its branch no longer ends in that hand-in.
    change(&inside, "later.txt", "later\n");
    git(&inside, &["push", "-q", "origin", "+HEAD:claude/six/tests"]);
    let inside_answer = remote.at("refs/landfall/answers/claude/six/tests");
    let main = remote.at("main").unwrap();
    remote.stop();
    remote.server = remote.place.join("server");
    remote.start();
    // Two rounds of asking pass, and the clashed work, never handed in again, neither lands nor loses its answer.
    std::thread::sleep(Duration::from_secs(5));
    assert_eq!(remote.at("main").unwrap(), main);
    assert_eq!(
        remote.at("refs/landfall/answers/claude/six/tests"),
        inside_answer
    );
    // And work handed in there lands.
    let nine = remote.agent("claude/nine");
    change(&nine, "nine.txt", "nine\n");
    let handed_nine = hand_in(&nine, "claude/nine", vec![]);
    let nine_landed = landed(remote.answer("claude/nine", &handed_nine));
    assert_eq!(
        git(
            &remote.github,
            &["rev-list", "--first-parent", &format!("{main}..main")]
        ),
        nine_landed
    );
    // The result eight reported in the other clone is still kept on the remote.
    let bytes = Command::new("git")
        .arg("--git-dir")
        .arg(&remote.github)
        .args(["show", "refs/landfall/results:results.sqlite"])
        .output()
        .unwrap()
        .stdout;
    let file = remote.place.join("kept-again.sqlite");
    fs::write(&file, bytes).unwrap();
    let results = landfall_results::SqliteResults::open(&file).unwrap();
    let known = results
        .lookup(&CheckName("other".to_string()), &mut |path| {
            Ok((path == "eight.txt").then(|| eight_txt.clone()))
        })
        .unwrap();
    assert!(matches!(known, Known::Passed { .. }), "{known:?}");
}

#[unlabeled(
    "RemoteDoor::round, with remote::Remote::catch_up, decides this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn hand_ins_while_stopped_are_answered_once_sha1() {
    hand_ins_while_stopped("sha1");
}

/// A list command: every test when it is given no commit, else each test file that changed since that commit, and t-lone.sh when a.txt changed to hold four.
const LIST: &str = "if [ -z \"$1\" ]; then ls t-*.sh; exit; fi\n\
    git diff --name-only \"$1\" HEAD | grep '^t-'\n\
    git diff --quiet \"$1\" HEAD -- a.txt || { grep -q four a.txt && echo t-lone.sh; }\n\
    exit 0\n";

fn landings_are_cleared_by_runners(format: &str) {
    let mut remote = Remote::new(format);
    let place = remote.place.clone();
    let hold = place.join("hold");
    // run.sh and types.sh wait while the hold file is there; run.sh then runs each test it is given; a test that cannot run here ends it with 77 only when none failed.
    // t-lone.sh breaks once a.txt says four, t-old.sh always fails, t-flaky.sh fails until its first run alone is over, and t-db.sh needs what this machine lacks.
    let run = format!(
        "while [ -e '{}' ]; do sleep 0.1; done\nended=0\nfor test in \"$@\"; do\nsh \"$test\"\ncase $? in 0) ;; 77) [ $ended = 0 ] && ended=77 ;; *) ended=1 ;; esac\ndone\nexit $ended\n",
        hold.display()
    );
    // The first time it is ever asked, the list command names one test and fails, as one cut short does.
    let list = format!(
        "[ -e '{once}' ] || {{ touch '{once}'; echo t-one.sh; exit 1; }}\n{LIST}",
        once = place.join("listed-once").display()
    );
    // types.sh waits for one more file of its own, so the first run's tests end before it does.
    let slow = place.join("slow-types");
    fs::write(&slow, "").unwrap();
    let types = format!(
        "while [ -e '{}' ] || [ -e '{}' ]; do sleep 0.1; done\n! grep -q untyped *.txt\n",
        hold.display(),
        slow.display()
    );
    let flaky = format!(
        "echo run >> '{f}'; [ $(wc -l < '{f}') -gt 4 ] || {{ echo flaky run $(wc -l < '{f}'); exit 1; }}\n",
        f = place.join("flaky-runs").display()
    );
    remote.with_tests(&[
        (
            "landfall.toml",
            "[after_landing]\nlist = 'sh list.sh \"$1\"'\nrun = 'sh run.sh \"$@\"'\ntogether = 8\n[after_landing.checks]\ntypes = \"sh types.sh\"\n",
        ),
        ("run.sh", &run),
        ("list.sh", &list),
        ("types.sh", &types),
        (
            "t-lone.sh",
            "if grep -q four a.txt; then echo lone broke; exit 1; fi\n",
        ),
        ("t-old.sh", "echo old was red before; exit 1\n"),
        ("t-flaky.sh", &flaky),
        (
            "t-db.sh",
            "echo no route to the shop database\necho 'landfall: cannot run here: needs a database'\nexit 77\n",
        ),
        ("t-one.sh", "exit 0\n"),
        ("t-two.sh", "exit 0\n"),
    ]);
    remote.merge_agent("exit 1");
    remote.start();
    let server_log = place.join("server.log");
    let github = remote.github.clone();
    let land = |remote: &Remote, name: &str, file: &str, text: &str| {
        let folder = remote.agent(name);
        change(&folder, file, text);
        landed(remote.answer(name, &hand_in(&folder, name, vec![])))
    };
    let noted = |commit: &str| {
        polled(&server_log, "the landing got its note", || {
            note_on(&github, commit)
        })
    };
    let red_of = |remote: &Remote, check: &str, open: bool| {
        polled(&server_log, "the red was announced", || {
            reds_on(remote)
                .into_iter()
                .find(|red| red["check"] == check && red["fixed"].is_null() == open)
        })
    };
    // The only red of `check` is still red `number`, saw its last failure on `landing`, and nobody holds it.
    let still_open = |remote: &Remote, check: &str, number: &serde_json::Value, landing: &str| {
        polled(&server_log, "the red was let go", || {
            let mut reds = reds_on(remote);
            reds.retain(|red| red["check"] == check);
            let seen = reds[0]["landings"].as_array().unwrap().last().unwrap() == landing;
            let open = reds[0]["claimed_by"].is_null() && reds[0]["fixed"].is_null();
            (reds.len() == 1 && reds[0]["red"] == *number && seen && open).then_some(())
        })
    };
    let runs = || {
        fs::read_to_string(&server_log)
            .unwrap_or_default()
            .matches("The runners started on")
            .count()
    };

    // LAND-99 S1, S4, S5 and S6: the first run ever runs every test, starts no agent, and blames no landing: a test that failed when Landfall first saw it was failing before, one that passes when run again is no break, and one that needs what the machine lacks is neither passed nor failed.
    let one = land(&remote, "claude/one", "one.txt", "one\n");
    // LAND-160: while the run goes on, a test that said it cannot run here is out of its count too: of 6 tests and a check, 5 are done and 1 is left.
    remote.shows(&["5 of 6 done, for 1 landing"]);
    fs::remove_file(&slow).unwrap();
    let note = noted(&one);
    assert!(
        note.starts_with("Checked by Landfall after claude/one landed."),
        "{note}"
    );
    assert!(note.contains("4 tests or checks (passed)"), "{note}");
    assert!(
        note.contains("t-old.sh (failing before this landing)"),
        "{note}"
    );
    assert!(
        note.contains("t-flaky.sh (failed, then passed when run again)"),
        "{note}"
    );
    assert!(note.contains("1 could not run here: t-db.sh"), "{note}");
    assert!(!note.contains("(failed)"), "{note}");
    assert!(reds_on(&remote).is_empty());
    // LAND-134 S1: the log names the test that failed and then passed, and the file on the server's machine that holds what it printed the first time, with the landing it was run on. Neither the log nor the note holds what it printed.
    let kept = remote.server.join(".git/landfall/merge.unreliable.txt");
    let names_it = |log: &str, named: &str| {
        log.lines().any(|line| {
            line.contains(named)
                && line.contains("unreliable")
                && line.contains(&kept.display().to_string())
        })
    };
    let log = polled(&server_log, "the log names the unreliable test", || {
        Some(fs::read_to_string(&server_log).unwrap()).filter(|log| names_it(log, "t-flaky.sh"))
    });
    assert!(!log.contains("flaky run"), "{log}");
    assert!(!note.contains("flaky run"), "{note}");
    let text = fs::read_to_string(&kept).unwrap();
    assert!(text.contains(&one), "{text}");
    assert!(text.contains("## t-flaky.sh\n\nflaky run 4\n"), "{text}");
    assert!(!place.join("agent-starts").exists());

    // LAND-65: a test that failed before Landfall first ran it has no red, and the branch is not shown green for that, nor after a restart where claude is signed out and no test can run.
    remote.shows(&["main has 1 failing test"]);
    remote.shows(&["t-old.sh", "no open red"]);
    // LAND-160 S1 and S3: the test that needs a database was given to one command with others, and is listed with its reason and in no count.
    remote.shows(&["Can't run here", " 1 "]);
    remote.shows(&["t-db.sh", "needs a database"]);
    remote.shows(&["1 failed, 5 passed on 1 landing"]);
    remote.stop();
    tool(&place.join("bin/claude"), "#!/bin/sh\nexit 1\n");
    remote.start();
    remote.shows(&["main has 1 failing test"]);
    remote.shows(&["t-old.sh", "no open red"]);
    // LAND-160 S8: a restart keeps it.
    remote.shows(&["t-db.sh", "needs a database"]);
    assert!(!remote.watched(&remote.server).contains("old was red"));
    // LAND-160: nor does the screen, the log or the note hold what a skipped test printed, and the note does not hold its reason either.
    assert!(!remote.watched(&remote.server).contains("no route"));
    let log = fs::read_to_string(&server_log).unwrap();
    assert!(!log.contains("no route"), "{log}");
    assert!(
        !log.contains("needs a database")
            && !note.contains("no route")
            && !note.contains("needs a database"),
        "{note}"
    );
    remote.stop();
    remote.merge_agent("exit 1");
    remote.start();

    // LAND-99 S2 and S3: three landings that arrive while a run is going are answered at once and share the next run, each gets its own note, and the red names the one of them that broke the test.
    fs::write(&hold, "").unwrap();
    let two = land(&remote, "claude/two", "two.txt", "two\n");
    polled(&server_log, "the second run started", || {
        (runs() == 2).then_some(())
    });
    let three = land(&remote, "claude/three", "three.txt", "three\n");
    let four = land(&remote, "claude/four", "a.txt", "one\ntwo\nthree\nfour\n");
    let five = land(&remote, "claude/five", "five.txt", "five\n");
    // Each says it is waiting from the moment it lands.
    polled(&server_log, "the last one waits", || {
        any_note_on(&github, &five).filter(|note| note.starts_with(UNFINISHED))
    });
    assert!(note_on(&github, &two).is_none());
    // LAND-65 S3: watch shows the runner with what it runs, and the landings that wait for the next run.
    remote.shows(&["Test runners", "0 of 2 done, for 1 landing"]);
    remote.shows(&["runner 1", "types, "]);
    remote.shows(&["Waiting", " 3 ", "landings not tested yet"]);
    remote.shows(&["claude/five", "landed in"]);
    fs::remove_file(&hold).unwrap();
    // No test changed, so only the check and the test that failed ran, and every line of the note is one Masthead reads as part of a finished check.
    let note = noted(&two);
    assert!(note.contains("1 test or check (passed)"), "{note}");
    assert!(
        note.lines().all(|line| {
            line.ends_with("(passed)")
                || line == "t-old.sh (failing before this landing)"
                || ["Checked by Landfall after ", "Work: ", "Ran "]
                    .iter()
                    .any(|opening| line.starts_with(opening))
        }),
        "{note}"
    );
    // LAND-163 S1, S3, S4 and S9: the test that failed at the first run, with no red then, was run again after a restart though the list left it out, and the red it has now names only the landing it was seen on, and nobody who broke it.
    let red = red_of(&remote, "t-old.sh", true);
    assert_eq!(red["landings"][0], two.as_str(), "{red}");
    assert!(red["broke_by"].is_null(), "{red}");
    let notes = [&three, &four, &five].map(|landing| noted(landing));
    assert_eq!(runs(), 3);
    assert!(!notes[0].contains("t-lone.sh"), "{}", notes[0]);
    assert!(notes[1].contains("t-lone.sh (failed)"), "{}", notes[1]);
    assert!(
        notes[2].contains("t-lone.sh (failing before this landing)"),
        "{}",
        notes[2]
    );
    // LAND-134 S2: a test that fails both times still opens a red.
    let red = red_of(&remote, "t-lone.sh", true);
    assert_eq!(red["landings"], serde_json::json!([three, four]), "{red}");
    assert!(
        red["printed"].as_str().unwrap().contains("lone broke"),
        "{red}"
    );

    // LAND-99 S8: a check that is no test is run whole at every run, and a landing that breaks it is named the same way.
    let six = land(&remote, "claude/six", "six.txt", "untyped\n");
    assert!(noted(&six).contains("types (failed)"));
    let red = red_of(&remote, "types", true);
    assert_eq!(red["landings"], serde_json::json!([five, six]), "{red}");

    // LAND-99 S7: a later landing on which the test passes marks its red fixed, whoever holds it, though the list leaves the test out.
    let mended = land(&remote, "claude/mender", "a.txt", "one\ntwo\nthree\n");
    noted(&mended);
    assert_eq!(
        red_of(&remote, "t-lone.sh", false)["fixed"],
        mended.as_str()
    );

    // LAND-94: a failing test the landing itself added is a break. LAND-164: a landing by the agent that holds its red ends nothing, and when the test still fails there the same red takes the failure and is open to anyone again.
    let added = land(
        &remote,
        "claude/adder",
        "t-new.sh",
        "echo new is wrong; exit 1\n",
    );
    assert!(noted(&added).contains("t-new.sh (failed)"));
    let number = red_of(&remote, "t-new.sh", true)["red"].clone();
    remote.said(
        "claude/holder",
        "landfall: claim",
        &format!("{{\"red\": {number}}}"),
    );
    let held = land(&remote, "claude/holder", "holder.txt", "not a fix\n");
    noted(&held);
    still_open(&remote, "t-new.sh", &number, &held);
    // The same holds for a test that was failing before Landfall ever ran it. And a test with an open red is run though it never failed here and the list leaves it out, so one that somebody reports is fixed once it passes.
    let told = remote.said(
        "owner/report",
        RED,
        &format!(r#"{{"check":"t-two.sh","printed":"broken","landings":["{held}"]}}"#),
    );
    assert!(matches!(told, Told::Reported { .. }), "{told:?}");
    let number = red_of(&remote, "t-old.sh", true)["red"].clone();
    remote.said(
        "claude/older",
        "landfall: claim",
        &format!("{{\"red\": {number}}}"),
    );
    let held = land(&remote, "claude/older", "older.txt", "not a fix\n");
    noted(&held);
    still_open(&remote, "t-old.sh", &number, &held);
    assert_eq!(red_of(&remote, "t-two.sh", false)["fixed"], held.as_str());
    // The runners only report, so the shared branch still ends at the last landing.
    assert_eq!(remote.at("refs/heads/main").as_deref(), Some(held.as_str()));

    // A repository that can no longer name its tests has a red for that, and its checks are still run.
    let lister = land(
        &remote,
        "claude/lister",
        "list.sh",
        "echo the list is lost >&2; exit 3\n",
    );
    let note = noted(&lister);
    assert!(
        note.contains("naming the tests in doubt (failed)")
            && note.contains("types (failing before this landing)"),
        "{note}"
    );
    let red = red_of(&remote, "naming the tests in doubt", true);
    assert!(
        red["printed"]
            .as_str()
            .unwrap()
            .contains("the list is lost"),
        "{red}"
    );
    // What changed meanwhile is still in doubt once the list works again.
    land(
        &remote,
        "claude/hidden",
        "t-one.sh",
        "echo one broke; exit 1\n",
    );
    let listed = land(&remote, "claude/listed", "list.sh", LIST);
    noted(&listed);
    red_of(&remote, "naming the tests in doubt", false);
    red_of(&remote, "t-one.sh", true);

    // LAND-134 S1, for tests run together: a group that fails once and passes when split is no break either, and the file holds its tests and what it printed the first time, while the log only counts them.
    let folder = remote.agent("claude/unsure");
    change(&folder, "t-fine.sh", "exit 0\n");
    let once = format!(
        "[ -e '{f}' ] || {{ touch '{f}'; echo once broke; exit 1; }}\n",
        f = place.join("once-ran").display()
    );
    change(&folder, "t-once.sh", &once);
    let unsure = landed(remote.answer("claude/unsure", &hand_in(&folder, "claude/unsure", vec![])));
    let note = noted(&unsure);
    assert!(
        note.contains("1 group of tests (failed, then passed when run again)"),
        "{note}"
    );
    assert!(!note.contains("once broke"), "{note}");
    assert!(
        reds_on(&remote)
            .iter()
            .all(|red| red["check"] != "t-once.sh")
    );
    let log = polled(&server_log, "the log counts the unreliable group", || {
        Some(fs::read_to_string(&server_log).unwrap())
            .filter(|log| names_it(log, "A group of 2 tests"))
    });
    assert!(!log.contains("once broke"), "{log}");
    let text = fs::read_to_string(&kept).unwrap();
    assert!(text.contains(&unsure), "{text}");
    assert!(
        text.contains("t-fine.sh\nt-once.sh\n") && text.contains("once broke"),
        "{text}"
    );

    // LAND-99 S10: settings that cannot be read are said on the landing by their line, with nothing quoted from the file.
    let wrong = land(
        &remote,
        "claude/wrong",
        "landfall.toml",
        "[after_landing]\nlist = \"ls\"\nsecretive = 1\n",
    );
    let note = noted(&wrong);
    assert!(note.starts_with(NOT_CHECKED), "{note}");
    assert!(
        note.contains("landfall.toml line 3") && !note.contains("secretive"),
        "{note}"
    );
    remote.shows(&["not run on 1 landing", "landfall.toml line 3"]);
    // LAND-99 S9, LAND-122: so is a repository whose landfall.toml is the one init writes, which names nothing to run until it is filled in.
    let folder = remote.agent("claude/bare");
    fs::remove_file(folder.join("landfall.toml")).unwrap();
    let init = Command::new(SERVER)
        .arg("init")
        .current_dir(&folder)
        .env("HOME", remote.place.join("home"))
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    git(&folder, &["add", "-A"]);
    git(&folder, &["commit", "-q", "-m", "init"]);
    let bare = landed(remote.answer("claude/bare", &hand_in(&folder, "claude/bare", vec![])));
    let note = noted(&bare);
    assert!(
        note.starts_with(NOT_CHECKED) && note.contains("names nothing to run after a landing"),
        "{note}"
    );
    // LAND-100: with no `helpers`, no agent takes a red on, however many were open.
    let log = fs::read_to_string(&server_log).unwrap();
    assert!(!log.contains("supervising agent"), "{log}");
}

#[unlabeled(
    "AgentMerge::clear, with the runners' reason and Memory::untested, decides this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn land_160_each_test_with_no_result_is_named_with_why() {
    let mut remote = Remote::new("sha1");
    let place = remote.place.clone();
    let names: Vec<String> = (10..50).map(|number| format!("t-{number}.sh")).collect();
    // Of 50 tests given to one command, 9 cannot run, more than its 48 splits could tell apart.
    let without: Vec<String> = (0..7)
        .map(|number| format!("t-{}-db.sh", 13 + number * 5))
        .collect();
    let gone = place.join("gone");
    let last = format!("[ ! -e '{}' ] && ! grep -q broken a.txt\n", gone.display());
    let long = "x".repeat(100);
    let needs = format!("printf 'landfall: cannot run here: needs \\033[1m{long}\\n'; exit 77\n");
    let mut tests = vec![
        (
            "landfall.toml",
            "[after_landing]\nlist = 'sh list.sh \"$1\"'\nrun = 'sh run.sh \"$@\"'\n",
        ),
        (
            "list.sh",
            "git diff --quiet \"${1:-HEAD}\" HEAD -- a.txt && [ -n \"$1\" ] || { ls t-*.sh; exit; }\ngit diff --name-only --diff-filter=d \"$1\" HEAD | grep '^t-'\nexit 0\n",
        ),
        (
            "run.sh",
            "ended=0\nfor test in \"$@\"; do\nsh \"$test\"\ncase $? in 0) ;; 77) [ $ended = 0 ] && ended=77 ;; *) ended=1 ;; esac\ndone\nexit $ended\n",
        ),
        ("t-long.sh", needs.as_str()),
        ("t-mute.sh", "echo no route to the shop database; exit 77\n"),
        ("t-99.sh", last.as_str()),
    ];
    tests.extend(
        names
            .iter()
            .map(|name| (name.as_str(), "! grep -q broken a.txt\n")),
    );
    tests.extend(without.iter().map(|name| {
        (
            name.as_str(),
            "echo 'landfall: cannot run here: needs a cache'; exit 77\n",
        )
    }));
    remote.with_tests(&tests);
    remote.merge_agent("exit 1");
    remote.start();
    let land = |remote: &Remote, name: &str, change: &dyn Fn(&Path)| {
        let folder = remote.agent(name);
        change(&folder);
        landed(remote.answer(name, &hand_in(&folder, name, vec![])));
    };

    // S2, S3 and S9: a test that gives no reason is listed too, with nothing else it printed, and a long reason is cut to 80 characters with its control characters taken out.
    land(&remote, "claude/one", &|folder| {
        change(folder, "one.txt", "one\n");
    });
    remote.shows(&["tests", " passed on 1 landing"]);
    remote.shows(&["Can't run here", " 9"]);
    for name in &without {
        remote.shows(&[name, "needs a cache"]);
    }
    remote.shows(&["t-mute.sh", "the test command gave no reason"]);
    let cut = format!("needs [1m{}", "x".repeat(71));
    assert!(
        remote
            .watched(&remote.server)
            .lines()
            .any(|line| line.contains("t-long.sh") && line.ends_with(&format!("  {cut}"))),
        "{}",
        remote.watched(&remote.server)
    );
    assert!(!remote.watched(&remote.server).contains("no route"));

    // S4: a run of nothing but such a test ran nothing.
    land(&remote, "claude/two", &|folder| {
        change(folder, "t-mute.sh", "echo still no route; exit 77\n");
    });
    remote.shows(&["nothing to run on 1 landing"]);
    remote.shows(&["t-mute.sh", "the test command gave no reason"]);

    // S8: a run that picks only one of them still lists the others, each with its reason. One known to be unable to run here is in the count at no time.
    let [hold, long] = ["hold", "hold-long"].map(|name| place.join(name));
    let wait = |on: &Path| format!("while [ -e '{}' ]; do sleep 0.1; done\n", on.display());
    for held in [&hold, &long] {
        fs::write(held, "").unwrap();
    }
    let waits = format!("{}! grep -q broken a.txt\n", wait(&hold));
    land(&remote, "claude/other", &|folder| {
        fs::write(folder.join("t-long.sh"), format!("{}{needs}", wait(&long))).unwrap();
        change(folder, "t-10.sh", &waits);
    });
    // Neither has ended yet, and then only t-long.sh has.
    remote.shows(&["0 of 1 done, for 1 landing"]);
    fs::remove_file(&long).unwrap();
    remote.shows(&["    runner", "  done"]);
    remote.shows(&["0 of 1 done, for 1 landing"]);
    fs::remove_file(&hold).unwrap();
    let drawn = polled(&place.join("server.log"), "that run ended", || {
        Some(remote.watched(&remote.server))
            .filter(|drawn| drawn.matches(" passed on 1 landing").count() == 2)
    });
    let listed = |name: &str, why: &str| {
        let mut lines = drawn.lines();
        lines.any(|line| line.contains(name) && line.contains(why))
    };
    assert!(
        without.iter().all(|name| listed(name, "needs a cache"))
            && listed("t-mute.sh", "the test command gave no reason"),
        "{drawn}"
    );

    // One that fails where it last passed too is broken by no landing.
    fs::write(&gone, "").unwrap();
    land(&remote, "claude/gone", &|folder| {
        change(folder, "t-99.sh", &format!("# changed\n{last}"));
    });
    remote.shows(&["t-99.sh", "no open red"]);

    // S5 and S6: of 40 tests that fail together, those never told apart and those not traced are each listed with why, and are what the count leaves out. The one that failed before needs no tracing, so it fails beside the 10 that were traced.
    land(&remote, "claude/three", &|folder| {
        change(folder, "a.txt", "broken\n");
    });
    remote.shows(&["11 failed, 0 passed, 30 with no result on 1 landing"]);
    remote.shows(&["No result", " 30"]);
    let drawn = remote.watched(&remote.server);
    let with = |why: &str| drawn.lines().filter(|line| line.contains(why)).count();
    let unsplit = with("too many tests failed together to tell apart, runs again next time");
    let untraced = with("failed, and the landing that broke it is looked for next time");
    assert!(
        unsplit > 0 && untraced > 0 && unsplit + untraced == 30,
        "{drawn}"
    );

    let row = |line: &&str| line.contains("t-99.sh") && !line.contains("failed on");
    let rows: Vec<&str> = drawn.lines().filter(row).collect();
    assert!(
        rows.len() == 1 && rows[0].contains("nobody has claimed it"),
        "{drawn}"
    );

    // S7: once they ran, and once the repository no longer has one, they are listed no more.
    fs::remove_file(&gone).unwrap();
    land(&remote, "claude/four", &|folder| {
        fs::remove_file(folder.join("t-mute.sh")).unwrap();
        change(folder, "a.txt", "mended\n");
    });
    remote.shows(&["Failing tests", " 0"]);
    remote.shows(&["Can't run here", " 8"]);
    let drawn = remote.watched(&remote.server);
    assert!(
        !drawn.contains("No result") && !drawn.contains("t-mute.sh"),
        "{drawn}"
    );

    // S10: a memory from before Landfall kept reasons is read, and its tests show without one.
    remote.stop();
    let kept = remote.server.join(".git/landfall/merge.passed.json");
    let mut memory: serde_json::Value = serde_json::from_slice(&fs::read(&kept).unwrap()).unwrap();
    memory.as_object_mut().unwrap().remove("why").unwrap();
    fs::write(&kept, memory.to_string()).unwrap();
    // Signed out, so that no run comes first.
    tool(&place.join("bin/claude"), "#!/bin/sh\nexit 1\n");
    remote.start();
    remote.shows(&["t-long.sh", "the test command gave no reason"]);
}

#[unlabeled(
    "AgentMerge::clear, with tell_reds, decides this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn land_163_a_test_that_failed_with_no_red_is_run_again_at_the_next_run() {
    let mut remote = Remote::new("sha1");
    let place = remote.place.clone();
    // Each test waits while the hold file is there, and ends with the code its own file on the machine holds, so what it does changes with no landing.
    let codes = ["false", "gone", "mends", "moves"];
    let hold = place.join("hold");
    let says = |test: &str, code: &str| fs::write(place.join(test), code).unwrap();
    let scripts: Vec<(String, String)> = codes
        .iter()
        .map(|test| {
            says(test, "1");
            let at = place.join(test);
            let ran = place.join(format!("{test}-ran"));
            (
                format!("t-{test}.sh"),
                format!(
                    "echo ran >> '{}'\nwhile [ -e '{}' ]; do sleep 0.1; done\nexit $(cat '{}')\n",
                    ran.display(),
                    hold.display(),
                    at.display()
                ),
            )
        })
        .collect();
    let mut tests = vec![
        (
            "landfall.toml",
            "[after_landing]\nlist = 'sh list.sh \"$1\"'\nrun = 'for test in \"$@\"; do sh \"$test\" || exit $?; done'\n",
        ),
        (
            "list.sh",
            "[ -n \"$1\" ] || { ls t-*.sh; exit; }\ngit diff --name-only --diff-filter=d \"$1\" HEAD | grep '^t-'\nexit 0\n",
        ),
    ];
    tests.extend(
        scripts
            .iter()
            .map(|(name, text)| (name.as_str(), text.as_str())),
    );
    remote.with_tests(&tests);
    remote.merge_agent("exit 1");
    remote.start();
    let server_log = place.join("server.log");
    let github = remote.github.clone();
    let land = |remote: &Remote, name: &str, change: &dyn Fn(&Path)| {
        let folder = remote.agent(name);
        change(&folder);
        let commit = landed(remote.answer(name, &hand_in(&folder, name, vec![])));
        polled(&server_log, "the landing got its note", || {
            note_on(&github, &commit)
        })
    };
    let runs = |test: &str| {
        let ran = fs::read_to_string(place.join(format!("{test}-ran"))).unwrap();
        ran.lines().count()
    };
    let checks = |remote: &Remote| -> Vec<String> {
        let reds = reds_on(remote);
        let checks = reds.iter().map(|red| red["check"].as_str().unwrap().into());
        checks.collect()
    };

    land(&remote, "claude/one", &|folder| {
        change(folder, "one.txt", "one\n");
    });
    remote.shows(&["Failing tests", " 4"]);
    assert!(checks(&remote).is_empty());

    // S2, S6 and S7: of the four, one passes now, one cannot run here any more and one is gone, so each leaves the list with no red, and only the one that still fails gets one.
    says("mends", "0");
    says("moves", "77");
    let note = land(&remote, "claude/two", &|folder| {
        fs::remove_file(folder.join("t-gone.sh")).unwrap();
        change(folder, "two.txt", "two\n");
    });
    assert!(note.contains("1 test or check (passed)"), "{note}");
    assert!(note.contains("1 could not run here: t-moves.sh"), "{note}");
    remote.shows(&["t-false.sh", "red 1, nobody has claimed it"]);
    remote.shows(&["Failing tests", " 1"]);
    // The note can reach the remote a round before the red does.
    let reds = polled(&server_log, "the red reached the remote", || {
        Some(checks(&remote)).filter(|checks| !checks.is_empty())
    });
    assert_eq!(reds, ["t-false.sh"]);

    // S5: once somebody closes that red as false, even while a run is going, the test is still run at each run, and opens no other red while it goes on failing.
    let close = |remote: &Remote, red: u64| {
        let told = remote.said(
            "claude/person",
            "landfall: close",
            &format!("{{\"red\": {red}, \"why\": \"it was no failure\"}}"),
        );
        assert!(matches!(told, Told::Closed { .. }), "{told:?}");
    };
    let before = runs("false");
    fs::write(&hold, "").unwrap();
    let folder = remote.agent("claude/three");
    change(&folder, "three.txt", "three\n");
    let handed = hand_in(&folder, "claude/three", vec![]);
    let three = landed(remote.answer("claude/three", &handed));
    polled(&server_log, "the test is running", || {
        (runs("false") > before).then_some(())
    });
    close(&remote, 1);
    fs::remove_file(&hold).unwrap();
    let during = polled(&server_log, "the landing got its note", || {
        note_on(&github, &three)
    });
    let after = land(&remote, "claude/four", &|folder| {
        change(folder, "four.txt", "four\n");
    });
    for note in [during, after] {
        assert!(
            note.contains("t-false.sh (failing before this landing)"),
            "{note}"
        );
    }
    assert!(runs("false") > before + 2);
    remote.shows(&["t-false.sh", "no open red"]);
    assert_eq!(checks(&remote), ["t-false.sh"]);
    // Once it has passed, it is a failing test like any other when it next fails: no red at first, and one at the run after. That holds though it could not run here for a while in between.
    says("false", "0");
    land(&remote, "claude/five", &|folder| {
        change(folder, "five.txt", "five\n");
    });
    remote.shows(&["Failing tests", " 0"]);
    // It next fails together with ten others, which is more than one run traces, so that run gives it no result.
    let all = place.join("all");
    let mut note = String::new();
    for (name, code, others) in [("claude/away", "77", "0"), ("claude/six", "1", "1")] {
        says("false", code);
        says("all", others);
        note = land(&remote, name, &|folder| {
            for n in 0..10 {
                let text = format!("# {name}\nexit $(cat '{}')\n", all.display());
                fs::write(folder.join(format!("t-all-{n}.sh")), text).unwrap();
            }
            let test = folder.join("t-false.sh");
            let text = fs::read_to_string(&test).unwrap();
            change(folder, "t-false.sh", &format!("# changed\n{text}"));
        });
    }
    assert!(
        note.contains("No answer from 1 test or check: t-false.sh"),
        "{note}"
    );
    says("all", "0");
    land(&remote, "claude/six-again", &|folder| {
        change(folder, "six.txt", "six\n");
    });
    remote.shows(&["t-false.sh", "no open red"]);
    land(&remote, "claude/seven", &|folder| {
        change(folder, "seven.txt", "seven\n");
    });
    remote.shows(&["t-false.sh", "red 2, nobody has claimed it"]);
    // An earlier red of it that was fixed does not open a closed one again.
    says("false", "0");
    land(&remote, "claude/eight", &|folder| {
        change(folder, "eight.txt", "eight\n");
    });
    remote.shows(&["red 2", "t-false.sh is fixed"]);
    land(&remote, "claude/nine", &|folder| {
        change(folder, "t-false.sh", "exit 1\n");
    });
    remote.shows(&["t-false.sh", "red 3, nobody has claimed it"]);
    close(&remote, 3);
    land(&remote, "claude/ten", &|folder| {
        change(folder, "ten.txt", "ten\n");
    });
    remote.shows(&["t-false.sh", "no open red"]);
    assert_eq!(checks(&remote).len(), 3);
}

#[unlabeled(
    "AgentMerge::clear, with LandingReds, decides this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn land_164_a_red_is_fixed_only_once_its_test_passes() {
    let mut remote = Remote::new("sha1");
    let place = remote.place.clone();
    let hold = place.join("hold");
    // What each test does is in its own file on the machine: the code it ends with, or `once` to fail and pass from then on.
    let says = |name: &str, what: &str| fs::write(place.join(name), what).unwrap();
    let tests = ["works", "breaks", "away", "later-good", "later-bad"];
    let run = format!(
        "while [ -e '{}' ]; do sleep 0.1; done\ncase $(cat \"$1\") in once) echo 0 > \"$1\"; exit 1 ;; *) exit $(cat \"$1\") ;; esac\n",
        hold.display()
    );
    let list = format!(
        "[ ! -e '{}' ] || exit 1\n[ -n \"$1\" ] || printf '%s\\n' {}\n",
        place.join("no-list").display(),
        tests
            .map(|test| place.join(test).display().to_string())
            .join(" ")
    );
    let settings =
        "[after_landing]\nlist = 'sh list.sh \"$1\"'\nrun = 'sh run.sh \"$@\"'\ntogether = 1\n";
    remote.with_tests(&[
        ("landfall.toml", settings),
        ("run.sh", &run),
        ("list.sh", &list),
    ]);
    remote.merge_agent("exit 1");
    // A folder can be made ready unless landfall.toml says it is broken.
    fs::write(
        place.join("setup-answers"),
        "{\"setup\":\"! grep -q broken landfall.toml\",\"read\":[]}\n",
    )
    .unwrap();
    for test in tests {
        says(test, "0");
    }
    remote.start();
    let server_log = place.join("server.log");
    let github = remote.github.clone();
    let land = |remote: &Remote, name: &str, file: &str, text: &str| {
        let folder = remote.agent(name);
        change(&folder, file, text);
        landed(remote.answer(name, &hand_in(&folder, name, vec![])))
    };
    let noted = |commit: &str| {
        polled(&server_log, "the landing got its note", || {
            note_on(&github, commit)
        })
    };
    let first = land(&remote, "claude/one", "one.txt", "one\n");
    noted(&first);

    // Ada holds a red of each test, and two of tests the repository does not name.
    let reds = [&tests[..], &["unnamed", "seen-again"]].concat();
    let ada = "claude/ada";
    let report = |remote: &Remote, test: &str, landing: &str| {
        let check = place.join(test).display().to_string();
        let red = serde_json::json!({"check": check, "printed": "broken", "landings": [landing]});
        let told = remote.said("owner/report", RED, &red.to_string());
        assert!(matches!(told, Told::Reported { .. }), "{told:?}");
    };
    for (at, test) in reds.iter().enumerate() {
        report(&remote, test, &first);
        let told = remote.said(ada, CLAIM, &format!("{{\"red\": {}}}", at + 1));
        assert!(matches!(told, Told::Claimed { .. }), "{told:?}");
    }
    let stands = |remote: &Remote, what: &str, wanted: [(Option<&str>, Option<&str>); 7]| {
        polled(&server_log, what, || {
            let reds = remote.reds();
            // Not the red of a folder that could not be made ready, which comes after hers.
            let now = reds
                .iter()
                .take(7)
                .map(|red| (red.claimed_by.as_deref(), red.fixed.as_deref()));
            now.eq(wanted).then_some(())
        })
    };

    // S1: her fix lands, and while its tests run every red is open and hers.
    for (test, does) in [
        ("breaks", "1"),
        ("away", "77"),
        ("later-good", "once"),
        ("later-bad", "once"),
    ] {
        says(test, does);
    }
    fs::write(&hold, "").unwrap();
    let running = |remote: &Remote| remote.shows(&["Test runners", "for 1 landing"]);
    let fix = land(&remote, ada, "fix.txt", "fix\n");
    running(&remote);
    // S10: the same holds when the server stops then, and starts again.
    remote.stop();
    remote.start();
    running(&remote);
    // S5: a release leaves each claim with the fix, also in the server that did not land it.
    let release = |remote: &Remote, by: &str| {
        let body = format!("{{\"holder\": \"{ada}\"}}");
        match remote.said(by, "landfall: release", &body) {
            Told::Released { reds, with_fix, .. } => (reds, with_fix),
            told => panic!("{told:?}"),
        }
    };
    let all = (vec![], vec![1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(release(&remote, "claude/cy"), all);
    let hers = (Some(ada), None);
    stands(&remote, "every red is ada's", [hers; 7]);
    // Somebody sees one of the two still fail with her fix in.
    report(&remote, "seen-again", &fix);
    assert!(!remote.watched(&remote.server).contains("is fixed"));
    // S2, S3, S6 and S9: the one that passes is fixed, the one that fails is let go, and those that fail once and then pass stay hers. No run can tell of one that cannot run here, or that the repository does not name, so her landing ends it, unless somebody saw it fail there, which lets it go.
    fs::remove_file(&hold).unwrap();
    noted(&fix);
    let fixed = (Some(ada), Some(fix.as_str()));
    let open = (None, None);
    let after = [fixed, open, fixed, hers, hers, fixed, open];
    stands(&remote, "the run settled what it could", after);
    remote.shows(&["red 1", "is fixed"]);

    // S10: the two stay with her fix in a server in a new clone too.
    remote.start_in_new_clone();
    assert_eq!(release(&remote, "claude/di"), (vec![], vec![4, 5]));
    // S7 and S8: a run that cannot name the tests, and a landing that cannot be tested, say nothing of the two.
    fs::write(place.join("no-list"), "").unwrap();
    noted(&land(&remote, "claude/two", "two.txt", "two\n"));
    fs::remove_file(place.join("no-list")).unwrap();
    // S8: nor does her next fix, after which no folder can be made ready, or a landing while that is so.
    let broken = format!("# broken\n{settings}");
    fs::rename(place.join("claude-ada"), place.join("ada-before")).unwrap();
    let second = land(&remote, ada, "landfall.toml", &broken);
    let note = noted(&second);
    assert!(note.contains("making a folder ready (failed)"), "{note}");
    stands(&remote, "the two are ada's with no folder", after);
    let note = noted(&land(&remote, "claude/still", "still.txt", "still\n"));
    assert!(note.contains("making a folder ready (failing"), "{note}");
    let wrong = land(&remote, "claude/three", "landfall.toml", "[after_landing\n");
    let note = noted(&wrong);
    assert!(note.starts_with(NOT_CHECKED), "{note}");
    stands(&remote, "the two are still ada's", after);
    // The next run that has a result settles both, though her landing is not among those it clears.
    says("later-bad", "1");
    noted(&land(&remote, "claude/four", "landfall.toml", settings));
    let later = (Some(ada), Some(second.as_str()));
    let after = [fixed, open, fixed, later, open, fixed, open];
    stands(&remote, "a later run settled the rest", after);
}

fn a_repository_is_set_up_once_and_every_run_starts_set_up(format: &str) {
    let mut remote = Remote::new(format);
    // The one check notes whether its folder was set up, and the environment the setup left.
    let seen = remote.place.join("seen");
    let ready = |line: &str| {
        format!(
            "{line}[after_landing.checks]\ngood = \"if [ -f ready.txt ]; then echo ready $SET_UP_BY; else echo bare; fi >> '{}'\"\n",
            seen.display()
        )
    };
    // LAND-138 S1: the setup leaves a program running that still holds what it printed, as a build server does.
    let held = remote.place.join("held");
    remote.with_tests(&[
        ("landfall.toml", &ready("")),
        (
            "ready.sh",
            &format!(
                "touch ready.txt\nsleep 120 &\necho $! >> '{}'\n",
                held.display()
            ),
        ),
    ]);
    remote.merge_agent("exit 1");
    // The stand-in setup agent reads landfall.toml and answers a working setup.
    fs::write(
        remote.place.join("setup-answers"),
        "{\"setup\":\"sh ready.sh && export SET_UP_BY=setup\",\"read\":[\"landfall.toml\"]}\n",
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
    let checked = |remote: &Remote, name: &str, file: &str, text: &str| {
        let folder = remote.agent(name);
        change(&folder, file, text);
        let landing = landed(remote.answer(name, &hand_in(&folder, name, vec![])));
        let note = polled(&server_log, "the landing got its note", || {
            note_on(&remote.github, &landing)
        });
        (landing, note)
    };
    let log = || fs::read_to_string(&server_log).unwrap_or_default();

    // LAND-74 S1 and S2: the server learns the setup once, and each run is in a folder it set up, with the tools the setup chose.
    // LAND-166: the owner lists a command for the fixing agent, and the setup agent is given none of it.
    remote.launch(&[], &["--fixing-agent-may-run", "sh owners.sh"]);
    checked(&remote, "claude/one", "one.txt", "one\n");
    checked(&remote, "claude/two", "two.txt", "two\n");
    // LAND-138 S1: and what it left running is ended, since a setup may start nothing that stays.
    for pid in fs::read_to_string(&held).unwrap().lines() {
        let alive = Command::new("kill")
            .args(["-0", pid])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(!alive, "what the setup left running is still running");
    }
    assert_eq!(learned(), 1, "{}", log());
    assert_eq!(
        fs::read_to_string(&seen).unwrap(),
        "ready setup\n".repeat(2)
    );
    // LAND-148 S5: the setup agent may only read, look at git history and find programs; it cannot build, run or write anything.
    let args = fs::read_to_string(remote.place.join("setups-learned-args")).unwrap();
    assert!(args.contains("--tools\nBash,Read,Glob,Grep\n"), "{args}");
    assert!(
        args.contains("--allowedTools\nRead(./**) Bash(git log *) Bash(git show *) Bash(git status *) Bash(ls *) Bash(which *) Bash(command -v *)\n"),
        "{args}"
    );

    // LAND-74 S3: after a restart, with nothing the setup agent read changed, the setup is kept and no setup agent starts.
    remote.stop();
    remote.start();
    checked(&remote, "claude/three", "three.txt", "three\n");
    assert_eq!(learned(), 1, "{}", log());

    // LAND-99: a setup saved by an earlier Landfall may bring a database up, so after a restart a setup agent is asked again.
    remote.stop();
    let saved = remote.server.join(".git/landfall/merge.setup.json");
    let before = fs::read_to_string(&saved).unwrap();
    assert!(before.contains("with_nothing_running"), "{before}");
    fs::write(
        &saved,
        before.replace("with_nothing_running", "with_services_apart"),
    )
    .unwrap();
    remote.start();
    let (four, _) = checked(&remote, "claude/four", "four.txt", "four\n");
    assert_eq!(learned(), 2, "{}", log());

    // LAND-74 S4: a file the setup agent read changed on the shared branch, so after a restart it is asked again.
    let (five, _) = checked(
        &remote,
        "claude/five",
        "landfall.toml",
        &ready("# changed\n"),
    );
    remote.stop();
    remote.start();
    polled(&server_log, "the setup was learned again", || {
        (learned() == 3).then_some(())
    });
    assert_eq!(
        fs::read_to_string(&seen).unwrap(),
        "ready setup\n".repeat(5)
    );

    // LAND-99 S11: a landing after which no folder can be made ready is one red, that names it, and nothing else is run.
    // LAND-119: what the setup printed stays in the server's log and goes nowhere on the remote, which is told only which command failed.
    let (six, note) = checked(
        &remote,
        "claude/six",
        "ready.sh",
        "echo not today; exit 3\n",
    );
    assert!(
        note.starts_with("Checked by Landfall after claude/six landed.")
            && note.contains("making a folder ready (failed)"),
        "{note} {four} {five}"
    );
    let reds = polled(&server_log, "the red was announced", || {
        Some(reds_on(&remote)).filter(|reds| !reds.is_empty())
    });
    assert_eq!(reds.len(), 1, "{reds:?}");
    assert_eq!(reds[0]["landings"], serde_json::json!([five, six]));
    let printed = reds[0]["printed"].as_str().unwrap();
    assert!(printed.contains("sh ready.sh"), "{printed}");
    assert!(!printed.contains("not today"), "{printed}");
    assert!(!note.contains("not today"), "{note}");
    assert!(log().contains("not today"), "{}", log());
    // A landing after that one did not break it, and is told so.
    let (_, note) = checked(&remote, "claude/after", "after.txt", "after\n");
    assert!(
        note.contains("making a folder ready (failing before this landing)"),
        "{note}"
    );
    // LAND-65 S5: watch lists a run that could test nothing, too.
    remote.shows(&["not run on 1 landing", "no folder could be made ready"]);
    // Once a landing mends it, the red ends and the checks run again.
    let (seven, note) = checked(&remote, "claude/seven", "ready.sh", "touch ready.txt\n");
    assert!(note.contains("(passed)"), "{note}");
    polled(&server_log, "the red ended", || {
        (reds_on(&remote)[0]["fixed"] == seven.as_str()).then_some(())
    });

    // A landing that makes folders ready another way breaks nothing: the line the server knew fails there, so a setup agent is asked again before anything is blamed.
    fs::write(
        remote.place.join("setup-answers"),
        "{\"setup\":\"sh prepare.sh && export SET_UP_BY=setup\",\"read\":[\"landfall.toml\"]}\n",
    )
    .unwrap();
    let eight = remote.agent("claude/eight");
    git(&eight, &["mv", "ready.sh", "prepare.sh"]);
    git(&eight, &["commit", "-q", "-m", "prepare, not ready"]);
    let landing = landed(remote.answer("claude/eight", &hand_in(&eight, "claude/eight", vec![])));
    let note = polled(&server_log, "the landing got its note", || {
        note_on(&remote.github, &landing)
    });
    assert!(note.contains("(passed)"), "{note}");
    assert_eq!(reds_on(&remote).len(), 1);
    assert_eq!(
        fs::read_to_string(&seen).unwrap(),
        "ready setup\n".repeat(7)
    );

    // One that changes how folders are made ready and breaks it is blamed: the landing before it is still made ready the way it knew.
    fs::write(
        remote.place.join("setup-answers"),
        "{\"setup\":\"sh last.sh && export SET_UP_BY=setup\",\"read\":[\"landfall.toml\"]}\n",
    )
    .unwrap();
    let nine = remote.agent("claude/nine");
    git(&nine, &["mv", "prepare.sh", "last.sh"]);
    change(&nine, "last.sh", "echo never; exit 4\n");
    let broke = landed(remote.answer("claude/nine", &hand_in(&nine, "claude/nine", vec![])));
    let red = polled(&server_log, "the second red was announced", || {
        reds_on(&remote)
            .into_iter()
            .find(|red| red["fixed"].is_null())
    });
    assert_eq!(
        red["landings"],
        serde_json::json!([landing, broke]),
        "{red}"
    );
    for pid in fs::read_to_string(&held).unwrap().lines() {
        let _ = Command::new("kill").arg(pid).status();
    }
}

#[unlabeled(
    "The merge part's learn_setup and run_setup decide this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn a_repository_is_set_up_once_and_every_run_starts_set_up_sha1() {
    a_repository_is_set_up_once_and_every_run_starts_set_up("sha1");
}

fn a_merge_agent_or_a_run_starts_in_a_copy_already_built(format: &str) {
    let mut remote = Remote::new(format);
    let seen = remote.place.join("seen");
    let builds = remote.place.join("builds");
    // Both the check and the stand-in merge agent note their folder, their commit, the commit each of two tags names there and the environment the setup left.
    let note = format!(
        "tagged() {{ git rev-parse -q --verify \"refs/tags/$1^{{commit}}\" || echo none; }}\n\
         echo \"$(pwd) $(git rev-parse HEAD) $(tagged old-tag) $(tagged new-tag) $SET_UP_BY\" >> '{}'\n",
        seen.display()
    );
    remote.with_tests(&[
        (
            "landfall.toml",
            "[after_landing.checks]\ngood = \"sh note.sh\"\n",
        ),
        ("note.sh", &note),
        ("lock.txt", "locked\n"),
    ]);
    remote.merge_agent(
        "sh note.sh\n\
         printf 'one\\nTWELVE\\nthree\\n' > a.txt\n\
         git add -f -A . >&2\n\
         echo '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\",\"structured_output\":{\"tests_run\":[]},\"usage\":{}}'",
    );
    // The stand-in merge agent stages all there is in its folder, as an agent may to say that a clash is settled.
    // The setup line builds only in a copy not built yet, into a folder git ignores, and counts each build; as a compiler does, it fails on a file with conflict markers. Once landfall.toml changes, the repository needs no setup.
    fs::write(
        remote.place.join("setup-answers"),
        format!(
            "{{\"setup\":\"if grep -q '^<<<<<<<' a.txt; then echo markers; exit 3; fi; [ ! -e broken ] || exit 4; mkdir built 2>/dev/null && touch built/out && echo built >> '{}'; echo made > made.txt; echo changed > lock.txt; export SET_UP_BY=setup\",\"read\":[\"landfall.toml\"]}}\n\
             {{\"setup\":\"\",\"read\":[\"landfall.toml\"]}}\n",
            builds.display()
        ),
    )
    .unwrap();
    let server_log = remote.place.join("server.log");
    let built = || {
        fs::read_to_string(&builds)
            .unwrap_or_default()
            .lines()
            .count()
    };
    let noted = |lines: usize| -> Vec<Vec<String>> {
        polled(&server_log, "each noted its folder", || {
            let said = fs::read_to_string(&seen).ok()?;
            let rows: Vec<Vec<String>> = said
                .lines()
                .map(|line| line.split_whitespace().map(str::to_string).collect())
                .collect();
            (rows.len() == lines).then_some(rows)
        })
    };
    // Lands and waits for the note, so the copy is handed back before the next landing.
    let land = |remote: &Remote, name: &str, file: &str, text: &str| {
        let folder = remote.agent(name);
        change(&folder, file, text);
        let landing = landed(remote.answer(name, &hand_in(&folder, name, vec![])));
        polled(&server_log, "the landing got its note", || {
            note_on(&remote.github, &landing)
        });
        landing
    };

    // LAND-88: the remote has a tag the owner's clone never fetched.
    let first = git(&remote.github, &["rev-parse", "main"]);
    git(&remote.github, &["tag", "old-tag", "main"]);

    // LAND-102: a Landfall before 1.0.0-rc7 kept its copies inside .git, and none is left there.
    let old_copies = remote.server.join(".git/landfall/merge.copies");
    fs::create_dir_all(old_copies.join("copy-1-0/built")).unwrap();

    // LAND-56 S1: the server makes a copy ready when it starts, and the first run starts in it without building first.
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
    // LAND-88 S1: the folder has the remote's tag, as a person's clone has after a fetch, and no tag the remote lacks.
    assert_eq!(rows[0][2..], [first.as_str(), "none", "setup"], "{rows:?}");

    // LAND-56 S3: the copy was handed back, so the next run uses it again, brought to the newest landing, with no build.
    let two_landed = land(&remote, "claude/two", "two.txt", "two\n");
    let rows = noted(2);
    assert_eq!(rows[0][0], rows[1][0], "{rows:?}");
    assert_eq!(rows[1][1], two_landed);
    assert_eq!(built(), 1, "{rows:?}");

    // LAND-56 S1 and S3 for a merge agent: a text clash is combined in a kept copy, brought to the newest landing, with no build.
    let twelve = remote.agent("claude/twelve");
    let eleven_landed = land(&remote, "claude/eleven", "a.txt", "one\nELEVEN\nthree\n");
    change(&twelve, "a.txt", "one\nTWELVE\nthree\n");
    let combined =
        landed(remote.answer("claude/twelve", &hand_in(&twelve, "claude/twelve", vec![])));
    let rows = noted(5);
    assert_eq!(rows[3][0], rows[0][0], "{rows:?}");
    assert_eq!(rows[3][1], eleven_landed);
    assert_eq!(rows[3][4], "setup");
    assert_eq!(rows[4][1], combined);
    // LAND-148: the copy the merge agent used is not kept, since what its commands left there would run outside the sandbox, so the next run builds another.
    assert_ne!(rows[4][0], rows[3][0], "{rows:?}");
    assert_eq!(built(), 2, "{rows:?}");
    // LAND-102: Claude Code refuses to change a file anywhere under a .git folder, so no agent starts in one.
    assert!(!old_copies.exists());
    assert!(
        rows.iter().all(|row| !remote.under_git(&row[0])),
        "{rows:?}"
    );
    // What the setup wrote or changed in the agent's folder is not in the landing.
    let holds = |commit: &str, file: &str| {
        let held = git(&remote.github, &["ls-tree", "-r", "--name-only", commit]);
        held.lines().any(|held| held == file)
    };
    let shows =
        |commit: &str, file: &str| git(&remote.github, &["show", &format!("{commit}:{file}")]);
    assert!(!holds(&combined, "made.txt"));
    assert_eq!(shows(&combined, "lock.txt"), "locked");

    // LAND-102: work that brings its own of what the setup wrote, and stops ignoring what it built, lands with its own files and nothing the setup made.
    let thirteen = remote.agent("claude/thirteen");
    land(
        &remote,
        "claude/fourteen",
        "a.txt",
        "one\nFOURTEEN\nthree\n",
    );
    for (file, text) in [
        ("made.txt", "the agent's own\n"),
        ("lock.txt", "locked again\n"),
        (".gitignore", "other/\n"),
    ] {
        fs::write(thirteen.join(file), text).unwrap();
    }
    change(&thirteen, "a.txt", "one\nTHIRTEEN\nthree\n");
    let handed = hand_in(&thirteen, "claude/thirteen", vec![]);
    let own = landed(remote.answer("claude/thirteen", &handed));
    assert_eq!(shows(&own, "made.txt"), "the agent's own");
    assert_eq!(shows(&own, "lock.txt"), "locked again");
    assert!(!holds(&own, "built/out"));
    noted(8);

    // LAND-102: the work that mends a broken setup lands though it clashes, since its agent starts in a folder that is not made ready.
    land(&remote, "claude/fifteen", "broken", "the setup fails\n");
    let sixteen = remote.agent("claude/sixteen");
    land(
        &remote,
        "claude/seventeen",
        "a.txt",
        "one\nSEVENTEEN\nthree\n",
    );
    git(&sixteen, &["rm", "-q", "broken"]);
    change(&sixteen, "a.txt", "one\nSIXTEEN\nthree\n");
    let handed = hand_in(&sixteen, "claude/sixteen", vec![]);
    let mended = landed(remote.answer("claude/sixteen", &handed));
    assert!(!holds(&mended, "broken"));
    assert_eq!(noted(10)[8].len(), 4, "the agent had a setup");

    // LAND-56 S4: the repository now needs no setup, so after a restart a run starts in a plain folder, and no built copy is left on the disk.
    land(
        &remote,
        "claude/eight",
        "landfall.toml",
        "# no setup\n[after_landing.checks]\ngood = \"sh note.sh\"\n",
    );
    remote.stop();
    // LAND-88 S2: a tag pushed to the remote while the server was stopped is in the folder once it starts again.
    let later = git(&remote.github, &["rev-parse", "main"]);
    git(&remote.github, &["tag", "new-tag", "main"]);
    remote.start();
    land(&remote, "claude/nine", "nine.txt", "nine\n");
    let rows = noted(12);
    assert!(rows[11][0].contains("landfall-check-"), "{rows:?}");
    assert_eq!(rows[11][2..], [first, later], "{rows:?}");
    let copies = Path::new(&rows[0][0]).parent().unwrap();
    let left = fs::read_dir(copies).map(|dir| dir.count()).unwrap_or(0);
    assert_eq!(left, 0, "{rows:?}");
}

#[unlabeled(
    "AgentMerge::ready_ahead decides this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn a_merge_agent_or_a_run_starts_in_a_copy_already_built_sha1() {
    a_merge_agent_or_a_run_starts_in_a_copy_already_built("sha1");
}

fn a_check_the_server_stopped_before_it_finished_is_run_again(format: &str) {
    let mut remote = Remote::new(format);
    let place = remote.place.clone();
    let hold = place.join("hold");
    let ran = place.join("ran");
    // The one check is one plain command, which takes its shell's place. It notes its process, then waits while the hold file is there.
    remote.with_tests(&[
        (
            "landfall.toml",
            "[after_landing.checks]\nslow = \"sh slow.sh\"\n",
        ),
        (
            "slow.sh",
            &format!(
                "echo $$ >> '{}'; while [ -e '{}' ]; do sleep 0.1; done\n",
                ran.display(),
                hold.display()
            ),
        ),
    ]);
    let merging = place.join("merging");
    let merged = place.join("merged");
    // The stand-in merge agent starts a command, as it does to run a test, which notes its process and folder, then waits while the merging file is there.
    remote.merge_agent(&format!(
        "sh -c \"echo \\$\\$ \\$(pwd) >> '{}'; while [ -e '{}' ]; do sleep 0.1; done\"; exit 1",
        merged.display(),
        merging.display()
    ));
    let server_log = place.join("server.log");
    let github = remote.github.clone();
    let started = |times: usize| {
        polled(&server_log, "the check started", || {
            let said = fs::read_to_string(&ran).ok()?;
            (said.lines().count() == times).then_some(())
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

    // LAND-86 S3: one is being checked and two waits when the server stops, so neither landing has a finished note.
    fs::write(&hold, "").unwrap();
    remote.start();
    let one_landed = land(&remote, "claude/one");
    started(1);
    let two_landed = land(&remote, "claude/two");
    unfinished(&one_landed);
    unfinished(&two_landed);
    remote.stop();
    assert!(note_on(&github, &one_landed).is_none());
    assert!(note_on(&github, &two_landed).is_none());

    // LAND-87: a server ended in the middle of writing a branch or a note leaves its lock files behind, in its own copy of the repository.
    // LAND-132: one ended while it pointed HEAD at the shared branch leaves HEAD on the branch the copy was cloned from, and HEAD.lock.
    let copy = remote.server.join(".git/landfall/repo.git");
    for lock in [
        "packed-refs.lock",
        "refs/notes/landfall.lock",
        "refs/heads/main.lock",
        "HEAD.lock",
    ] {
        fs::write(copy.join(lock), "").unwrap();
    }
    fs::write(copy.join("HEAD"), "ref: refs/heads/person\n").unwrap();

    // When it starts again, both are checked with no new hand-in, and each landing gets its finished note, since the locks a dead server left hold nothing back.
    // The command the stopped server left running holds on, and the next server ends it before it uses any folder.
    let left = fs::read_to_string(&ran).unwrap().trim().to_string();
    let alive = |id: &str| {
        Command::new("kill")
            .args(["-0", id])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    };
    assert!(alive(&left));
    remote.start();
    polled(&server_log, "the command left running was ended", || {
        (!alive(&left)).then_some(())
    });
    fs::remove_file(&hold).unwrap();
    for landing in [&one_landed, &two_landed] {
        let note = polled(&server_log, "the landing got its finished note", || {
            note_on(&github, landing)
        });
        assert!(note.starts_with("Checked by Landfall after "), "{note}");
    }

    // A check the server stopped during twice is not started a third time, and its landing's note says it was not checked.
    fs::write(&hold, "").unwrap();
    let before = fs::read_to_string(&ran).unwrap().lines().count();
    let three_landed = land(&remote, "claude/three");
    started(before + 1);
    unfinished(&three_landed);
    remote.stop();
    remote.start();
    started(before + 2);
    remote.stop();
    remote.start();
    let note = polled(&server_log, "three's note said it was not checked", || {
        note_on(&github, &three_landed)
    });
    assert!(
        note.starts_with(NOT_CHECKED) && note.contains("stopped"),
        "{note}"
    );
    started(before + 2);
    // The checks the stopped servers left behind are let go, so none outlives the test.
    fs::remove_file(&hold).unwrap();

    // LAND-120: a merge agent the server was stopped during is ended by the next server, with the commands it started, and its folder is taken away.
    fs::write(&merging, "").unwrap();
    let earlier = fs::read_to_string(&merged)
        .unwrap_or_default()
        .lines()
        .count();
    let four = remote.agent("claude/four");
    let five = remote.agent("claude/five");
    change(&four, "a.txt", "one\nFOUR\nthree\n");
    landed(remote.answer("claude/four", &hand_in(&four, "claude/four", vec![])));
    change(&five, "a.txt", "one\nFIVE\nthree\n");
    let _ = hand_in(&five, "claude/five", vec![]);
    let said = polled(&server_log, "the merge agent started", || {
        let said = fs::read_to_string(&merged).ok()?;
        said.lines().nth(earlier).map(str::to_string)
    });
    let (command, folder) = said.split_once(' ').unwrap();
    let folder = PathBuf::from(folder);
    remote.stop();
    assert!(folder.exists());
    assert!(alive(command));
    remote.start();
    polled(
        &server_log,
        "the merge agent's command was ended and its folder taken away",
        || (!alive(command) && !folder.exists()).then_some(()),
    );
    // The merge agents of five's hand-in are let go, so none outlives the test.
    fs::remove_file(&merging).unwrap();

    // LAND-138: a setup the server was stopped during is ended with what it started, though no server starts again, as after Ctrl-C.
    let setting_up = place.join("setting-up");
    let set_up = place.join("set-up");
    fs::write(&setting_up, "").unwrap();
    let six = remote.agent("claude/six");
    change(
        &six,
        "ready.sh",
        &format!(
            "sleep 120 &\necho $! >> '{}'\nwhile [ -e '{}' ]; do sleep 0.1; done\n",
            set_up.display(),
            setting_up.display()
        ),
    );
    landed(remote.answer("claude/six", &hand_in(&six, "claude/six", vec![])));
    remote.stop();
    let _ = fs::remove_file(remote.server.join(".git/landfall/merge.setup.json"));
    fs::write(
        place.join("setup-answers"),
        "{\"setup\":\"sh ready.sh\",\"read\":[\"landfall.toml\"]}\n",
    )
    .unwrap();
    remote.start();
    land(&remote, "claude/seven");
    let held = polled(&server_log, "the setup started", || {
        let said = fs::read_to_string(&set_up).ok()?;
        said.lines().next().map(str::to_string)
    });
    remote.stop();
    polled(&server_log, "what the setup started was ended", || {
        (!alive(&held)).then_some(())
    });
    remote.start();
    // The setups the later server runs are let go, and what they started ended, so none outlives the test.
    fs::remove_file(&setting_up).unwrap();

    // LAND-140: a check cut off by a stop, with no working claude when the server starts again, is noted as not checked, and why.
    fs::write(&hold, "").unwrap();
    let before = fs::read_to_string(&ran).unwrap().lines().count();
    let eight_landed = land(&remote, "claude/eight");
    started(before + 1);
    unfinished(&eight_landed);
    remote.stop();
    tool(&place.join("bin/claude"), "#!/bin/sh\nexit 1\n");
    remote.start();
    let note = polled(&server_log, "eight's note said it was not checked", || {
        note_on(&github, &eight_landed)
    });
    assert!(
        note.starts_with(NOT_CHECKED) && note.contains("claude"),
        "{note}"
    );
    // And the command the stopped server left running is ended, though no agent can start.
    let left = fs::read_to_string(&ran).unwrap();
    let left = left.lines().last().unwrap();
    polled(&server_log, "the command left running was ended", || {
        (!alive(left)).then_some(())
    });
    fs::remove_file(&hold).unwrap();
    remote.stop();
    for pid in fs::read_to_string(&set_up).unwrap().lines() {
        let _ = Command::new("kill").arg(pid).status();
    }
}

#[unlabeled(
    "Flow::check_unfinished, with landfall_merge::end_left_running, run_setup's record of a running setup and NoAgent::unfinished, decides this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn a_check_the_server_stopped_before_it_finished_is_run_again_sha1() {
    a_check_the_server_stopped_before_it_finished_is_run_again("sha1");
}

fn a_command_past_its_limit_is_asked_to_stop_and_cleans_up_first(format: &str) {
    let mut remote = Remote::new(format);
    let cleaned = remote.place.join("cleaned");
    // LAND-76 S1: t-hang.sh, once it hangs, cleans up in its folder when it is asked to stop, as a test script that takes down what it started does.
    let hang = format!(
        "echo got this far\ntrap 'sleep 1; [ -f a.txt ] && pwd > {}; kill $holder; exit 143' TERM\nsleep 30 & holder=$!\nwait $holder\n",
        cleaned.display()
    );
    remote.with_tests(&[
        (
            "landfall.toml",
            "[after_landing]\nlist = \"ls t-*.sh\"\nrun = 'for test in \"$@\"; do sh \"$test\" || exit 1; done'\n",
        ),
        ("t-calm.sh", "exit 0\n"),
        ("t-hang.sh", "exit 0\n"),
        ("t-late.sh", "exit 0\n"),
    ]);
    remote.merge_agent("exit 1");
    remote.launch(&[], &["--agent-limit", "2s"]);
    let server_log = remote.place.join("server.log");
    let land = |remote: &Remote, name: &str, files: &[(&str, &str)]| {
        let folder = remote.agent(name);
        for (file, text) in files {
            change(&folder, file, text);
        }
        let landing = landed(remote.answer(name, &hand_in(&folder, name, vec![])));
        let note = polled(&server_log, "the landing got its note", || {
            note_on(&remote.github, &landing)
        });
        (landing, note)
    };
    let (first, note) = land(&remote, "claude/first", &[("first.txt", "first\n")]);
    assert!(note.contains("3 tests or checks (passed)"), "{note}");

    // LAND-99: a test that never ends is a break like any other, and silences none of the tests run together with it.
    let (second, note) = land(
        &remote,
        "claude/second",
        &[
            ("t-hang.sh", &hang),
            (
                "t-late.sh",
                "head -c 100000 /dev/zero | tr '\\0' x; echo; echo late broke; exit 1\n",
            ),
        ],
    );
    assert!(note.contains("1 test or check (passed)"), "{note}");
    assert!(note.contains("t-hang.sh (failed)"), "{note}");
    assert!(note.contains("t-late.sh (failed)"), "{note}");
    let reds = polled(&server_log, "the reds were announced", || {
        Some(reds_on(&remote)).filter(|reds| reds.len() == 2)
    });
    for red in &reds {
        assert_eq!(red["landings"], serde_json::json!([first, second]), "{red}");
    }
    // Of a test that prints a lot, only the end is kept.
    assert!(
        reds.iter().any(|red| {
            let printed = red["printed"].as_str().unwrap();
            printed.ends_with("x\nlate broke\n") && printed.len() == 16 * 1024
        }),
        "{reds:?}"
    );
    // What it printed before it was stopped is kept, with why it was stopped at the end.
    assert!(
        reds.iter().any(|red| {
            let printed = red["printed"].as_str().unwrap();
            printed.starts_with("got this far\n")
                && printed.ends_with("\nIt ran past 2 seconds and was stopped.")
        }),
        "{reds:?}"
    );
    // The note is written after the folder is taken away, so it is gone now.
    let at = fs::read_to_string(&cleaned).unwrap_or_default();
    assert!(at.contains("landfall-check-"), "{at}");
    assert!(!Path::new(at.trim()).exists(), "{at}");

    // LAND-138 S2: a setup past its limit is stopped with what it started.
    let started = remote.place.join("started");
    let hold = format!("sleep 120 &\necho $! > '{}'\nwait\n", started.display());
    land(&remote, "claude/third", &[("ready.sh", &hold)]);
    remote.stop();
    let _ = fs::remove_file(remote.server.join(".git/landfall/merge.setup.json"));
    fs::write(
        remote.place.join("setup-answers"),
        "{\"setup\":\"sh ready.sh\",\"read\":[\"landfall.toml\"]}\n",
    )
    .unwrap();
    remote.launch(&[], &["--agent-limit", "2s"]);
    let (_, note) = land(&remote, "claude/fourth", &[("fourth.txt", "fourth\n")]);
    assert!(note.contains("did not finish"), "{note}");
    // LAND-65: watch says the tests did not run, without the line the setup agent wrote.
    remote.shows(&["not run on 1 landing"]);
    let shown = remote.watched(&remote.server);
    assert!(!shown.contains("ready.sh"), "{shown}");
    let pid = fs::read_to_string(&started).unwrap();
    let alive = Command::new("kill")
        .args(["-0", pid.trim()])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success();
    let _ = Command::new("kill").arg(pid.trim()).status();
    assert!(!alive, "what the setup started is still running");
}

#[unlabeled(
    "The runners' run and the merge part's run_setup, under AgentMerge::with_limit, decide this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn a_command_past_its_limit_is_asked_to_stop_and_cleans_up_first_sha1() {
    a_command_past_its_limit_is_asked_to_stop_and_cleans_up_first("sha1");
}

#[unlabeled(
    "AgentMerge::check, through the runners' clear, decides this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn landings_are_cleared_by_runners_sha1() {
    landings_are_cleared_by_runners("sha1");
}

fn a_check_that_already_failed_can_be_read(format: &str) {
    let mut remote = Remote::new(format);
    remote.with_tests(&[
        (
            "landfall.toml",
            "[after_landing.checks]\nfiles = '[ \"$(ulimit -n)\" -ge 5000 ]'\nold = \"sh old.sh\"\n",
        ),
        ("old.sh", "echo the words it printed; exit 1\n"),
    ]);
    remote.merge_agent("exit 1");
    remote.start();
    let server_log = remote.place.join("server.log");
    let github = remote.github.clone();
    let land = |remote: &Remote, name: &str, file: &str, text: &str| {
        let folder = remote.agent(name);
        change(&folder, file, text);
        let commit = landed(remote.answer(name, &hand_in(&folder, name, vec![])));
        polled(&server_log, "the landing got its note", || {
            note_on(&github, &commit)
        })
    };

    // LAND-101 S1: a server started with room for 256 open files gives what it runs room for thousands.
    let note = land(&remote, "claude/one", "one.txt", "one\n");
    assert!(note.contains("1 test or check (passed)"), "{note}");
    // S2: a check that failed before Landfall first ran it opens no red, and what it printed is in the file the log names, never in the log.
    assert!(note.contains("old (failing before this landing)"), "{note}");
    assert!(reds_on(&remote).is_empty());
    let kept = remote.server.join(".git/landfall/merge.failing.txt");
    polled(&server_log, "the log says where to read it", || {
        fs::read_to_string(&server_log)
            .unwrap()
            .contains("merge.failing.txt")
            .then_some(())
    });
    let text = fs::read_to_string(&kept).unwrap();
    assert!(text.contains("## old\n\nthe words it printed\n"), "{text}");
    let log = fs::read_to_string(&server_log).unwrap();
    assert!(!log.contains("the words it printed"), "{log}");
    // At a later run too, neither a check that never passed nor one named for the first time blames the landing. LAND-163 S8: the one that failed at the run before gets a red, and the new one does not yet.
    let note = land(
        &remote,
        "claude/names-another",
        "landfall.toml",
        "[after_landing.checks]\nold = \"sh old.sh\"\nolder = \"sh old.sh; exit 1\"\n",
    );
    for check in ["old", "older"] {
        let line = format!("{check} (failing before this landing)");
        assert!(note.contains(&line), "{note}");
    }
    let reds = polled(&server_log, "the old check got its red", || {
        Some(reds_on(&remote)).filter(|reds| !reds.is_empty())
    });
    assert!(reds.len() == 1 && reds[0]["check"] == "old", "{reds:?}");
    // Once nothing fails, there is nothing to read.
    land(
        &remote,
        "claude/mends",
        "landfall.toml",
        "[after_landing.checks]\nold = \"exit 0\"\n",
    );
    assert!(!kept.exists());
    remote.stop();
}

#[unlabeled(
    "The runners' clear decides this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn a_check_that_already_failed_can_be_read_sha1() {
    a_check_that_already_failed_can_be_read("sha1");
}

fn what_nobody_took_on_is_fixed_by_one_supervising_agent(format: &str) {
    let mut remote = Remote::new(format);
    let place = remote.place.clone();
    let [gate, starts, script] = ["gate", "fixes-started", "fix.sh"].map(|name| place.join(name));
    let looks = |file: &str| format!("grep -q good {file} || {{ echo {file} broke; exit 1; }}\n");
    remote.with_tests(&[
        (
            "landfall.toml",
            "[after_landing]\nlist = \"ls t-*.sh\"\nrun = 'for test in \"$@\"; do sh \"$test\" || exit 1; done'\nhelpers = 2\n",
        ),
        ("one.txt", "good\n"),
        ("two.txt", "good\n"),
        ("t-one.sh", &looks("one.txt")),
        ("t-two.sh", &looks("two.txt")),
    ]);
    // It starts two helpers, one of which reads a file and the other ends, as Claude Code says it.
    let helps = r#"echo '{"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"tool_use","id":"h1","name":"Agent","input":{"prompt":"private words"}},{"type":"tool_use","id":"h2","name":"Agent","input":{"prompt":"private words"}}]}}'
echo '{"type":"assistant","parent_tool_use_id":"h1","message":{"content":[{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"'"$(pwd -P)"'/one.txt"}}]}}'
echo '{"type":"user","parent_tool_use_id":null,"message":{"content":[{"type":"tool_result","tool_use_id":"h2","content":"private words"}]}}'"#;
    // The stand-in agent notes that it started, waits while the gate is there, does what the test says next in its folder, commits, and says it fixed everything.
    let agent_does = |work: &str| {
        fs::write(
            &script,
            format!(
                "{helps}\necho started >> '{}'\nwhile [ -e '{}' ]; do sleep 0.1; done\n{work}\ngit add -A && git commit -q -m 'Mend what broke' >&2\n\
                 echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\",\"structured_output\":{{\"fixed\":[1,2],\"left\":[]}},\"usage\":{{\"input_tokens\":10,\"output_tokens\":5,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0}}}}'\n",
                starts.display(),
                gate.display()
            ),
        )
        .unwrap();
    };
    let mends = "echo good > one.txt; echo good > two.txt";
    let group = place.join("group");
    // It sees the first break fail and then pass with the command its prompt gives for it.
    let [failed, passed] = ["saw-fail", "saw-pass"].map(|name| place.join(name));
    agent_does(&format!(
        "ps -o pgid= -p $$ > '{}'; pwd > '{}'\n\
         see=$(grep \"/run 't-one.sh'$\" '{}' | head -n 1)\n\
         sh -c \"$see\" > /dev/null 2>&1 || touch '{}'\n\
         {mends}\n\
         sh -c \"$see\" > /dev/null 2>&1 && touch '{}'",
        group.display(),
        place.join("fixed-in").display(),
        place.join("prompt.txt").display(),
        failed.display(),
        passed.display()
    ));
    // Run in the stand-in's own place, since the real agent is one program too.
    remote.merge_agent(&format!("exec sh '{}'", script.display()));
    // The repository has a setup line, so the agent works in a built copy.
    fs::write(
        place.join("setup-answers"),
        "{\"setup\":\"true\",\"read\":[]}\n",
    )
    .unwrap();
    // The owner of the machine signs every commit, with a key nobody can unlock here.
    let owner = place.join("owner.gitconfig");
    fs::write(
        &owner,
        "[user]\nname = Owner\nemail = owner@localhost\n[commit]\ngpgSign = true\n[gpg]\nprogram = false\n",
    )
    .unwrap();
    let envs = [("GIT_CONFIG_GLOBAL", owner.as_path())];
    // The agent is let run the tests on a machine with no sandbox too, since what it sees run is part of what this checks.
    remote.launch(&envs, &["--agents-run-tests-without-sandbox"]);
    let server_log = place.join("server.log");
    let github = remote.github.clone();
    let started = || {
        fs::read_to_string(&starts)
            .unwrap_or_default()
            .lines()
            .count()
    };
    let land = |remote: &Remote, name: &str, files: &[(&str, &str)]| {
        let folder = remote.agent(name);
        for (file, text) in files {
            change(&folder, file, text);
        }
        landed(remote.answer(name, &hand_in(&folder, name, vec![])))
    };
    let noted = |commit: &str| {
        polled(&server_log, "the landing got its note", || {
            note_on(&github, commit)
        })
    };
    let when = |remote: &Remote, what: &str, all: &dyn Fn(&[serde_json::Value]) -> bool| {
        polled(&server_log, what, || {
            Some(reds_on(remote)).filter(|reds| all(reds))
        })
    };
    let by = "Landfall's supervising agent";

    noted(&land(&remote, "claude/first", &[("first.txt", "first\n")]));
    assert_eq!(started(), 0);

    // LAND-100 S1 and S2: two breaks nobody holds are both given to one agent, which holds them from the start.
    fs::write(&gate, "").unwrap();
    land(
        &remote,
        "claude/breaks",
        &[("one.txt", "bad\n"), ("two.txt", "bad\n")],
    );
    let reds = when(&remote, "both breaks were taken on", &|reds| {
        reds.len() == 2 && reds.iter().all(|red| red["claimed_by"] == by)
    });
    // S3: the first claim wins, so a worker that comes later is told who holds it.
    let told = remote.said(
        "claude/late",
        "landfall: claim",
        &format!("{{\"red\": {}}}", reds[0]["red"]),
    );
    assert!(
        matches!(&told, Told::Taken { by: holder, .. } if holder == by),
        "{told:?}"
    );
    polled(&server_log, "the agent started", || {
        (started() == 1).then_some(())
    });
    // LAND-65 S4: watch shows the fixing agent with its reds, and the helper still at work with its latest step.
    remote.shows(&[
        "Fixing agent",
        " 1 ",
        "reds 1, 2",
        "waiting for its helpers",
    ]);
    remote.shows(&["helper 1", "reading one.txt"]);
    remote.shows(&["t-one.sh", "red 1, held by the fixing agent"]);
    let shown = remote.watched(&remote.server);
    assert!(
        !shown.contains("helper 2") && !shown.contains("private words"),
        "{shown}"
    );
    fs::remove_file(&gate).unwrap();
    // Its commit lands as any other work, and the runners say what it fixed.
    let reds = when(&remote, "both breaks were fixed", &|reds| {
        reds.iter().all(|red| !red["fixed"].is_null())
    });
    let tip = remote.at("refs/heads/main").unwrap();
    assert!(
        reds.iter().all(|red| red["fixed"] == tip.as_str()),
        "{reds:?}"
    );
    let note = noted(&tip);
    assert!(note.contains("2 tests or checks (passed)"), "{note}");
    assert_eq!(started(), 1);
    // LAND-65 S5: what was done is listed, and each red names the landing that broke it.
    remote.shows(&["red 1", "t-one.sh failed on claude/breaks"]);
    remote.shows(&["fixing agent", "handed in a fix for reds 1, 2"]);
    remote.shows(&["fixing agent", "landed in"]);
    remote.shows(&["red 1", "t-one.sh is fixed"]);
    let out = Command::new("git")
        .arg("--git-dir")
        .arg(&github)
        .args(["log", "--format=%an %s", "-3", "main"])
        .output()
        .unwrap();
    let log = String::from_utf8(out.stdout).unwrap();
    assert!(log.contains("Landfall Mend what broke"), "{log}");
    // LAND-152: the landing of the fix is titled with what the fix did.
    assert!(
        log.contains("Landfall Landfall's supervising agent: Mend what broke"),
        "{log}"
    );
    // The agent is in the server's own group, so Ctrl-C in the owner's terminal reaches both.
    let server = remote.serving.as_ref().unwrap().id().to_string();
    let servers = Command::new("ps")
        .args(["-o", "pgid=", "-p", &server])
        .output()
        .unwrap();
    assert_eq!(
        fs::read_to_string(&group).unwrap().trim(),
        String::from_utf8(servers.stdout).unwrap().trim()
    );
    let prompt = fs::read_to_string(place.join("prompt.txt")).unwrap();
    for said in [
        "up to 2 helpers",
        "t-one.sh",
        "t-two.sh",
        "one.txt broke",
        "change two.txt",
    ] {
        assert!(prompt.contains(said), "no {said:?} in {prompt}");
    }
    let args = fs::read_to_string(place.join("args.txt")).unwrap();
    // LAND-148 S3: beside what a merge agent may run, it may start helpers, write the file they share, and commit with a message given on the line, and nothing more, and it saw the break fail and pass with the command it was given.
    assert!(args.contains("Agent,Bash"), "{args}");
    let allowed = args
        .lines()
        .skip_while(|arg| *arg != "--allowedTools")
        .nth(1)
        .expect("it is given a list");
    let between = |start: &str, end: &str| {
        let from = allowed.find(start).expect("the rule is there") + start.len();
        let to = allowed[from..].find(end).expect("the rule ends") + from;
        &allowed[from..to]
    };
    let shared = between(" Read(//", ")");
    assert!(shared.ends_with(".taken"), "{allowed}");
    let commands = between(" Bash(/", "/list *)");
    // LAND-166 S4: with nothing listed by the server's owner, the list ends with the tests.
    assert_eq!(
        allowed,
        format!(
            "Read(./**) Edit(./**) Write(./**) Bash(git log *) Bash(git show *) Bash(git status *) Bash(git rm *) Bash(git mv *) Bash(git clean *) Bash(git add *) Bash(git commit -m *) Agent Read(//{shared}) Edit(//{shared}) Write(//{shared}) Bash(/{commands}/list *) Bash(/{commands}/run *)"
        )
    );
    // Its prompt tells it to commit in the one form that rule allows, and the list of the only commands it may run names both commands that save a fix (LAND-159 S1).
    assert!(prompt.contains("`git commit -m '<message>'"), "{prompt}");
    let only = prompt
        .lines()
        .find(|line| line.contains("the only commands you can run"))
        .expect("the prompt lists what it may run");
    for saves in ["git add", "git commit -m"] {
        assert!(only.contains(saves), "no {saves:?} in {only}");
    }
    assert!(failed.exists() && passed.exists());
    assert!(args.contains("Bash(git push:*)"), "{args}");
    assert!(args.contains("--permission-mode\ndontAsk\n"), "{args}");
    // LAND-102: it works in a built copy, and in no folder under .git, where Claude Code lets no agent change a file.
    let fixed_in = fs::read_to_string(place.join("fixed-in")).unwrap();
    assert!(
        fixed_in.contains("/home/.landfall/copies/") && !remote.under_git(&fixed_in),
        "{fixed_in}"
    );
    assert!(
        args.contains(r#""attribution":{"commit":"","pr":""}"#),
        "{args}"
    );

    // S6 and S4: a fix that does not work ends no red, whatever the agent says. The break is tried once more, and is then left, open and unclaimed, for somebody else.
    agent_does("date >> tried.txt; echo $$ >> tried.txt");
    land(&remote, "claude/again", &[("one.txt", "bad again\n")]);
    let left = |reds: &[serde_json::Value]| {
        started() == 3
            && reds
                .iter()
                .any(|red| red["fixed"].is_null() && red["claimed_by"].is_null())
    };
    let reds = when(&remote, "the break was left", &left);
    let open = reds.iter().find(|red| red["fixed"].is_null()).unwrap()["red"].clone();
    noted(&land(&remote, "claude/other", &[("other.txt", "other\n")]));
    assert!(left(&reds_on(&remote)));

    // S5: a worker claims it, so no agent starts on it, and its fix ends it as before.
    let told = remote.said(
        "claude/mends",
        "landfall: claim",
        &format!("{{\"red\": {open}}}"),
    );
    assert!(matches!(told, Told::Claimed { .. }), "{told:?}");
    // A red for something the runners do not run could never be seen to end, so the agent leaves it alone.
    remote.said(
        "claude/by-hand",
        "landfall: red",
        &format!("{{\"check\": \"by hand\", \"printed\": \"broke\", \"landings\": [\"{tip}\"]}}"),
    );
    let ended = |reds: &[serde_json::Value]| {
        reds.len() == 4
            && reds
                .iter()
                .all(|red| red["fixed"].is_null() == (red["check"] == "by hand"))
    };
    noted(&land(&remote, "claude/more", &[("more.txt", "more\n")]));
    noted(&land(&remote, "claude/mends", &[("one.txt", "good\n")]));
    when(&remote, "the worker's fix ended it", &ended);
    assert_eq!(started(), 3);

    // An agent that fails after it committed a fix loses nothing it committed.
    agent_does(&format!("{mends}; git commit -q -a -m Mended >&2; exit 1"));
    land(&remote, "claude/two", &[("two.txt", "bad\n")]);
    when(&remote, "the failed agent's fix ended it", &|reds| {
        reds.len() == 5
            && reds
                .iter()
                .all(|red| red["fixed"].is_null() == (red["check"] == "by hand"))
    });
    assert_eq!(started(), 4);

    // Having passed, it is taken on again when it next breaks. A server that starts after one that was killed ends the agent it left, lets the claim go and starts another.
    agent_does(&format!(
        "echo $$ >> '{}'; {mends}",
        place.join("late").display()
    ));
    fs::write(&gate, "").unwrap();
    land(&remote, "claude/later", &[("one.txt", "bad once more\n")]);
    let reds = when(&remote, "the break was taken on", &|reds| {
        reds.iter()
            .any(|red| red["fixed"].is_null() && red["claimed_by"] == by)
    });
    // LAND-161: only the red it is on can be taken over, and not one it fixed before.
    for red in &reds {
        assert_eq!(
            red["fixer_on"] == true,
            red["fixed"].is_null() && red["claimed_by"] == by,
            "{red}"
        );
    }
    polled(&server_log, "the agent started", || {
        (started() == 5).then_some(())
    });
    remote.stop();
    remote.start_with(&envs);
    polled(&server_log, "another agent started", || {
        (started() == 6).then_some(())
    });
    fs::remove_file(&gate).unwrap();
    when(&remote, "the break was fixed", &|reds| {
        reds.len() == 6
            && reds
                .iter()
                .all(|red| red["fixed"].is_null() == (red["check"] == "by hand"))
    });
    // Only the second agent went on once the gate was gone.
    let late = fs::read_to_string(place.join("late")).unwrap();
    assert_eq!(late.lines().count(), 1, "{late}");
    remote.stop();
}

#[unlabeled(
    "Flow::fix_what_is_left, with AgentMerge::fix, decides this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn what_nobody_took_on_is_fixed_by_one_supervising_agent_sha1() {
    what_nobody_took_on_is_fixed_by_one_supervising_agent("sha1");
}

fn land_161_s5_the_agent_whose_landing_broke_a_test_takes_it_over(format: &str) {
    let mut remote = Remote::new(format);
    let place = remote.place.clone();
    let starts = place.join("fixes-started");
    remote.with_tests(&[
        (
            "landfall.toml",
            "[after_landing]\nlist = \"ls t-*.sh\"\nrun = 'for test in \"$@\"; do sh \"$test\" || exit 1; done'\nhelpers = 1\n",
        ),
        ("one.txt", "good\n"),
        ("two.txt", "good\n"),
        ("t-one.sh", "grep -q good one.txt\n"),
        ("t-two.sh", "grep -q good two.txt\n"),
    ]);
    // The stand-in agent notes its process, commits a fix that works on its second start only, and then waits while the gate of that start is there.
    let script = place.join("fix.sh");
    fs::write(
        &script,
        format!(
            "echo $$ >> '{starts}'\nat=$(wc -l < '{starts}' | tr -d ' ')\n\
             if [ \"$at\" = 2 ]; then echo good > one.txt; git add -A && git commit -q -m 'Mend it' >&2; touch '{place}/committed'; fi\n\
             while [ -e \"{place}/gate-$at\" ]; do sleep 0.1; done\n\
             echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\",\"structured_output\":{{\"fixed\":[],\"left\":[]}}}}'\n",
            starts = starts.display(),
            place = place.display()
        ),
    )
    .unwrap();
    remote.merge_agent(&format!("exec sh '{}'", script.display()));
    let gate = |start: u32| place.join(format!("gate-{start}"));
    fs::write(gate(1), "").unwrap();
    fs::write(gate(2), "").unwrap();
    fs::write(
        place.join("setup-answers"),
        "{\"setup\":\"true\",\"read\":[]}\n",
    )
    .unwrap();
    remote.start();
    let server_log = place.join("server.log");
    let github = remote.github.clone();
    let pids = || -> Vec<String> {
        let started = fs::read_to_string(&starts).unwrap_or_default();
        started.lines().map(str::to_string).collect()
    };
    let land = |remote: &Remote, name: &str, file: &str, text: &str| {
        let folder = remote.agent(name);
        change(&folder, file, text);
        let commit = landed(remote.answer(name, &hand_in(&folder, name, vec![])));
        polled(&server_log, "the landing got its note", || {
            note_on(&github, &commit)
        });
    };
    let open = |remote: &Remote, number: u64| {
        reds_on(remote).iter().any(|red| {
            red["red"] == number && red["fixed"].is_null() && red["claimed_by"].is_null()
        })
    };
    let ran = |count: usize| {
        polled(&server_log, "the agent started", || {
            (pids().len() == count).then_some(())
        });
    };

    land(&remote, "claude/first", "first.txt", "first\n");
    // Ada's break is taken on, bob's comes meanwhile, and the next start is on both.
    land(&remote, "claude/ada", "one.txt", "bad\n");
    ran(1);
    land(&remote, "claude/bob", "two.txt", "bad\n");
    let broken = remote.at("refs/heads/main").unwrap();
    fs::remove_file(gate(1)).unwrap();
    polled(&server_log, "the second start committed", || {
        place.join("committed").exists().then_some(())
    });
    // S2: bob's landing did not break red 1.
    let claim = "{\"red\": 1}";
    let told = remote.said("claude/bob", "landfall: claim", claim);
    assert!(matches!(told, Told::Taken { .. }), "{told:?}");
    // S1: ada's did, so ada holds it and the agent is stopped.
    let told = remote.said("claude/ada", "landfall: claim", claim);
    assert!(matches!(told, Told::Claimed { red: 1, .. }), "{told:?}");
    // S5: the fixer starts again on red 2 alone, twice, since the start that was stopped is no try.
    ran(4);
    polled(&server_log, "red 2 was left", || {
        open(&remote, 2).then_some(())
    });
    let stopped = Command::new("kill")
        .args(["-0", &pids()[1]])
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(!stopped.success(), "the agent that was stopped still runs");
    assert_eq!(remote.at("refs/heads/main").unwrap(), broken);
    // S11: once ada lets go, the fixer has the one try at red 1 it had left.
    let told = remote.said(
        "claude/ada",
        "landfall: release",
        "{\"holder\": \"claude/ada\"}",
    );
    assert!(
        matches!(&told, Told::Released { reds, .. } if *reds == [1]),
        "{told:?}"
    );
    land(&remote, "claude/second", "second.txt", "second\n");
    ran(5);
    polled(&server_log, "red 1 was left", || {
        open(&remote, 1).then_some(())
    });
    // Once bob's break is fixed, carol breaks that test again, and a worker that holds the red lands work that does not fix it. That red is let go under its number (LAND-164), and is still carol's to take over, and not bob's.
    land(&remote, "claude/mends", "two.txt", "good\n");
    land(&remote, "claude/carol", "two.txt", "bad again\n");
    ran(7);
    polled(&server_log, "red 3 was left", || {
        open(&remote, 3).then_some(())
    });
    let broke = |remote: &Remote, number: usize| reds_on(remote)[number - 1]["broke_by"].clone();
    assert_eq!(broke(&remote, 2), serde_json::json!(["claude/bob"]));
    assert_eq!(broke(&remote, 3), serde_json::json!(["claude/carol"]));
    let told = remote.said("claude/holder", "landfall: claim", "{\"red\": 3}");
    assert!(matches!(told, Told::Claimed { red: 3, .. }), "{told:?}");
    land(&remote, "claude/holder", "third.txt", "third\n");
    polled(&server_log, "red 3 was let go", || {
        open(&remote, 3).then_some(())
    });
    assert_eq!(broke(&remote, 3), serde_json::json!(["claude/carol"]));
    assert_eq!(reds_on(&remote).len(), 3);
    remote.stop();
    let log = fs::read_to_string(&server_log).unwrap();
    let on: Vec<&str> = log
        .lines()
        .filter_map(|line| line.split_once("A supervising agent started on "))
        .filter_map(|(_, rest)| rest.strip_suffix(", which nobody had taken on."))
        .collect();
    assert_eq!(
        on,
        [
            "red 1",
            "reds 1, 2",
            "red 2",
            "red 2",
            "red 1",
            "red 3",
            "red 3"
        ]
    );
    assert!(
        log.contains("The supervising agent on reds 1, 2 was stopped, and nothing it made lands: claude/ada took over red 1"),
        "{log}"
    );
}

#[unlabeled(
    "Flow::claim_red, AgentMerge::fix and AgentMerge::let_off decide this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn land_161_s5_the_agent_whose_landing_broke_a_test_takes_it_over_sha1() {
    land_161_s5_the_agent_whose_landing_broke_a_test_takes_it_over("sha1");
}

// LAND-162: why each try did not fix a red goes on the remote with it, and the next try starts from it.
fn land_162_why_the_agent_left_a_red_is_kept_with_it(format: &str) {
    let mut remote = Remote::new(format);
    let place = remote.place.clone();
    remote.with_tests(&[
        (
            "landfall.toml",
            "[after_landing]\nlist = \"ls t-*.sh\"\nrun = 'for test in \"$@\"; do sh \"$test\" || exit 1; done'\nhelpers = 0\n",
        ),
        ("one.txt", "good\n"),
        ("two.txt", "good\n"),
        ("t-one.sh", "grep -q good one.txt\n"),
        ("t-two.sh", "grep -q good two.txt\n"),
    ]);
    // Its first try leaves both, the second of them without saying why, and its second try never ends. Once the tests broke again, it says it fixed the first and says nothing of the second, and then it is gone.
    let long = format!("It is \\u001b[31mwrong\\nin pool.ex. {}", "x".repeat(2000));
    let answer = place.join("answer.json");
    fs::write(
        &answer,
        format!("{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\",\"structured_output\":{{\"fixed\":[],\"left\":[{{\"red\":1,\"why\":\"{long}\"}},{{\"red\":2,\"why\":\" \"}}]}}}}\n"),
    )
    .unwrap();
    remote.merge_agent(&format!(
        "pwd >> '{place}/fixed-in'\n\
         if [ -e '{place}/mended' ]; then\n\
         rm '{place}/bin/claude'\n\
         echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\",\"structured_output\":{{\"fixed\":[3],\"left\":[]}}}}'; exit\n\
         fi\n\
         [ -e '{place}/again' ] && exec sleep 600; touch '{place}/again'; cat '{}'",
        answer.display(),
        place = place.display()
    ));
    // No folder that can hold the owner's real claude is on the PATH, so it is never started once the stand-in is gone.
    let path = [("PATH", Path::new("/usr/bin:/bin"))];
    remote.launch(&path, &["--agent-limit", "8s"]);
    let server_log = place.join("server.log");
    let github = remote.github.clone();
    let land = |remote: &Remote, name: &str, text: &str| {
        let folder = remote.agent(name);
        change(&folder, "one.txt", text);
        change(&folder, "two.txt", text);
        let commit = landed(remote.answer(name, &hand_in(&folder, name, vec![])));
        polled(&server_log, "the landing got its note", || {
            note_on(&github, &commit)
        });
    };
    // The reasons of the two reds from number `from` on, once each has two and nobody holds it.
    let left = |remote: &Remote, from: usize| -> Vec<serde_json::Value> {
        polled(&server_log, "both tries left both reds", || {
            let reds = reds_on(remote).split_off(from.min(reds_on(remote).len()));
            let done = |red: &serde_json::Value| {
                red["claimed_by"].is_null()
                    && red["why_left"].as_array().is_some_and(|all| all.len() == 2)
            };
            (reds.len() == 2 && reds.iter().all(done))
                .then(|| reds.iter().map(|red| red["why_left"].clone()).collect())
        })
    };

    // The runners blame a landing only from their second run on.
    land(&remote, "claude/first", "good first\n");
    land(&remote, "claude/breaks", "bad\n");
    let whys = left(&remote, 0);
    // S1: on one line, with nothing a terminal acts on, and cut to 1,000 characters.
    let first = whys[0][0].as_str().unwrap();
    assert!(
        first.starts_with("It is [31mwrong in pool.ex. xxx"),
        "{first}"
    );
    assert_eq!(first.len(), 1000);
    // S8, and S5 for both.
    let late = "It ran out of time after 8 seconds.";
    assert_eq!(whys[0][1], late);
    assert_eq!(whys[1], serde_json::json!(["It gave no reason.", late]));
    // S2: the second try was given what the first said, and the first was given nothing.
    let prompts = fs::read_to_string(place.join("prompt.txt")).unwrap();
    let told = "An earlier try did not fix this. It said:";
    assert_eq!(prompts.matches(told).count(), 2, "{prompts}");
    assert!(
        prompts.contains(&format!("{told}\n\n{first}\n")),
        "{prompts}"
    );
    // What an agent wrote is on neither the owner's screen nor in the server's log.
    let shown = remote.watched(&remote.server);
    let log = fs::read_to_string(&server_log).unwrap();
    for said in [&shown, &log] {
        assert!(!said.contains("pool.ex"), "{said}");
    }
    let kept = "Why the supervising agent did not fix red 1 is kept with the red.";
    assert_eq!(log.matches(kept).count(), 2, "{log}");

    // S10, S4 and the other half of S5: the tests are fixed and break again, and the reds that open hold only what comes now.
    land(&remote, "claude/mends", "good\n");
    fs::write(place.join("mended"), "").unwrap();
    land(&remote, "claude/again", "worse\n");
    let never = "It could not start: claude: No such file or directory (os error 2).";
    let saved_none = "It said it fixed this, but saved no commit.";
    let whys = left(&remote, 2);
    assert_eq!(whys[0], serde_json::json!([saved_none, never]));
    assert_eq!(whys[1], serde_json::json!(["It gave no reason.", never]));
    // LAND-165 S6: this repository has no setup line, so each try had a fresh folder, taken away after it, and nothing was built ahead.
    let fixed_in = fs::read_to_string(place.join("fixed-in")).unwrap();
    let folders: std::collections::BTreeSet<&str> = fixed_in.lines().collect();
    assert_eq!((folders.len(), fixed_in.lines().count()), (3, 3));
    for folder in folders {
        assert!(folder.contains("landfall-fix-"), "{fixed_in}");
        assert!(!Path::new(folder).exists(), "{folder} was kept");
    }
    let copies = remote.home().join(".landfall/copies");
    let built = fs::read_dir(&copies).map(|dir| dir.flatten().count());
    assert_eq!(built.unwrap_or(0), 0);
    let log = fs::read_to_string(&server_log).unwrap();
    assert!(!log.contains("ahead of need"), "{log}");
    // A server takes in the reds it finds on the remote, where anyone who can push can have written, and cleans their reasons too.
    let mut told = remote.reds().remove(0);
    told.why_left = vec![format!("two\n\u{1b}lines {}", "x".repeat(2000))];
    let taken = landfall_core::KeptRed::from(told);
    assert!(taken.why_left[0].starts_with("two lines xxx"));
    assert_eq!(taken.why_left[0].len(), 1000);
    remote.stop();
}

#[unlabeled(
    "Flow::fix_once and AgentMerge::fix decide this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn land_162_why_the_agent_left_a_red_is_kept_with_it_sha1() {
    land_162_why_the_agent_left_a_red_is_kept_with_it("sha1");
}

// LAND-165: a folder a fixing try uses up is replaced at once, so the next run finds as many ready as before.
/// The commands with no name of their own that the prompt `asked` tells an agent it may run, each the file Landfall wrote and the line about it.
fn listed_in(asked: &str) -> Vec<(String, String)> {
    let lines = asked.lines().filter(|line| line.starts_with("- `/"));
    lines
        .filter_map(|line| {
            let path = line.split('`').nth(1)?;
            path.contains("/command-")
                .then(|| (path.to_string(), line.to_string()))
        })
        .collect()
}

#[unlabeled(
    "Commands::write, Commands::told and args decide this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn land_166_s1_to_s7_the_fixing_agent_may_run_what_the_owner_listed_and_nothing_more() {
    let mut remote = Remote::new("sha1");
    let place = remote.place.clone();
    // The test passes only with what the repository's own build works out.
    remote.with_tests(&[
        (
            "landfall.toml",
            "[after_landing]\nlist = \"ls t-*.sh\"\nrun = 'for test in \"$@\"; do sh \"$test\" || exit 1; done'\nhelpers = 0\n",
        ),
        ("source.txt", "one\n"),
        ("built.txt", "built from one\n"),
        ("build.sh", "echo \"built from $(cat source.txt)$*\" > built.txt\n"),
        (
            "t-built.sh",
            "[ \"$(cat built.txt)\" = \"built from $(cat source.txt)\" ] || { echo built.txt is old; exit 1; }\n",
        ),
    ]);
    // The stand-in agent runs the first command it was told of, and works the answer out by itself when there is none.
    remote.merge_agent(&format!(
        "command=$(printf '%s\\n' \"$asked\" | sed -n 's/^- `\\([^`]*command-1\\)`.*/\\1/p')\n\
         if [ -n \"$command\" ]; then \"$command\" >&2; echo ran >> '{}'\n\
         else echo \"built from $(cat source.txt)\" > built.txt; fi\n\
         git add -A && git commit -q -m 'Build again' >&2\n\
         echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\",\"structured_output\":{{\"fixed\":[1],\"left\":[]}}}}'",
        place.join("ran").display()
    ));
    // Whether Claude Code's sandbox can run is told from these two on Linux, and a Mac always has it.
    let sandbox = |works: bool| {
        for program in ["socat", "bwrap"] {
            tool(
                &place.join("bin").join(program),
                &format!("#!/bin/sh\nexit {}\n", i32::from(!works)),
            );
        }
    };
    let log = place.join("server.log");
    let github = remote.github.clone();
    // Breaks the test by landing `files`, and hands back the rules the fixing agent got, its prompt and its settings, once its fix landed and the test passed.
    let fixed = |remote: &Remote, name: &str, files: &[(&str, &str)]| {
        for old in ["args.txt", "prompt.txt"] {
            let _ = fs::remove_file(place.join(old));
        }
        let folder = remote.agent(name);
        for (file, text) in files {
            change(&folder, file, text);
        }
        let before = reds_on(remote).len();
        landed(remote.answer(name, &hand_in(&folder, name, vec![])));
        polled(&log, "the break was fixed", || {
            let reds = reds_on(remote);
            (reds.len() > before && reds.iter().all(|red| !red["fixed"].is_null())).then_some(())
        });
        let args = fs::read_to_string(place.join("args.txt")).unwrap();
        let after = |flag: &str| {
            let mut lines = args.lines().skip_while(|arg| *arg != flag);
            lines.nth(1).unwrap_or_default().to_string()
        };
        assert_eq!(after("--permission-mode"), "dontAsk", "{args}");
        let settings: serde_json::Value = serde_json::from_str(&after("--settings")).unwrap();
        let prompt = fs::read_to_string(place.join("prompt.txt")).unwrap();
        (after("--allowedTools"), prompt, settings)
    };
    let ran = || {
        let ran = fs::read_to_string(place.join("ran")).unwrap_or_default();
        ran.lines().count()
    };
    // Every rule after those for git, helpers and the shared file, by the names of the files Landfall wrote: a star lets anything follow.
    let own_rules = |allowed: &str| -> Vec<String> {
        let rules = allowed.split(" Bash(/").skip(1);
        rules
            .map(|rule| rule.rsplit('/').next().unwrap().to_string())
            .collect()
    };

    // S5: with no sandbox it gets none of them, as it gets no tests.
    sandbox(false);
    let build = "sh build.sh";
    let second = "echo 'a  b' > \"second.txt\"";
    remote.launch(
        &[],
        &[
            "--fixing-agent-may-run",
            build,
            "--fixing-agent-may-run",
            second,
        ],
    );
    waited_for(&log, "taking work in");
    let first = remote.lands("claude/first");
    polled(&log, "the first landing got its note", || {
        note_on(&github, &first)
    });
    let (allowed, prompt, _) = fixed(&remote, "claude/two", &[("source.txt", "two\n")]);
    if !cfg!(target_os = "macos") {
        assert!(own_rules(&allowed).is_empty(), "{allowed}");
        assert!(listed_in(&prompt).is_empty(), "{prompt}");
        assert!(!prompt.contains(build), "{prompt}");
        assert_eq!(ran(), 0);
    }
    remote.stop();

    // S1 and S3: with the sandbox it is told of each by what it runs, also by a server started again with nothing typed, and is allowed these and no other command.
    sandbox(true);
    remote.start();
    // S7: the change that breaks the test also tries to add a command to the list.
    let wants = "fixing_agent_may_run = [\"node evil.mjs\"]\n";
    let toml = format!(
        "{wants}{}[server]\n{wants}",
        git(&github, &["show", "main:landfall.toml"]) + "\n"
    );
    let before = ran();
    let files = [("landfall.toml", toml.as_str()), ("source.txt", "three\n")];
    let (allowed, prompt, settings) = fixed(&remote, "claude/three", &files);
    let whole = ["list *)", "run *)", "command-1)", "command-2)"];
    let told = listed_in(&prompt);
    assert_eq!(told.len(), 2, "{prompt}");
    for ((path, line), command) in told.iter().zip([build, second]) {
        assert!(line.contains(&format!("runs `{command}`")), "{line}");
        assert!(!Path::new(path).exists(), "{path} was kept");
    }
    assert!(!prompt.contains("evil"), "{prompt}");
    // S2: the rules for the owner's commands hold the file alone, with no star that lets something follow it.
    let commands = told[0].0.strip_suffix("/command-1").unwrap();
    let from = allowed.find(" Read(//").expect("it shares a file") + " Read(//".len();
    let shared = &allowed[from..from + allowed[from..].find(')').unwrap()];
    assert_eq!(
        allowed,
        format!(
            "Read(./**) Edit(./**) Write(./**) Bash(git log *) Bash(git show *) Bash(git status *) Bash(git rm *) Bash(git mv *) Bash(git clean *) Bash(git add *) Bash(git commit -m *) Agent Read(//{shared}) Edit(//{shared}) Write(//{shared}) Bash({commands}/list *) Bash({commands}/run *) Bash({commands}/command-1) Bash({commands}/command-2)"
        )
    );
    // S2: it ran as listed, and what it changed landed and passed.
    assert_eq!(ran(), before + 1);
    assert_eq!(
        git(&github, &["show", "main:built.txt"]),
        "built from three"
    );
    // S6: what it runs is in the sandbox, which is given no way to the network and lets no command out.
    assert_eq!(
        settings["sandbox"]["network"],
        serde_json::json!({"allowLocalBinding": true}),
        "{settings}"
    );
    assert_eq!(settings["sandbox"]["enabled"], true, "{settings}");
    assert_eq!(settings["sandbox"]["allowUnsandboxedCommands"], false);
    assert!(settings["sandbox"].get("excludedCommands").is_none());
    remote.stop();

    // S5: with no sandbox, the owner's leave to run the tests gives these too.
    sandbox(false);
    remote.launch(&[], &["--agents-run-tests-without-sandbox"]);
    let (allowed, _, _) = fixed(&remote, "claude/four", &[("source.txt", "four\n")]);
    assert_eq!(own_rules(&allowed), whole, "{allowed}");
    assert_eq!(ran(), before + 2);
    remote.stop();
}

fn land_165_a_folder_a_fixing_try_uses_up_is_replaced(format: &str) {
    let mut remote = Remote::new(format);
    let place = remote.place.clone();
    let file = |name: &str| place.join(name);
    let lines = |name: &str| -> Vec<String> {
        let said = fs::read_to_string(file(name)).unwrap_or_default();
        said.lines().map(str::to_string).collect()
    };
    // Two checks for two runners, so a run uses two folders. Each notes the folder it runs in.
    remote.with_tests(&[
        (".gitignore", "built/\n"),
        ("one.txt", "good\n"),
        ("two.txt", "good\n"),
        (
            "look.sh",
            &format!("pwd -P >> '{}'; grep -q good $1\n", file("ran").display()),
        ),
        (
            "landfall.toml",
            "[after_landing]\nrunners = 2\nhelpers = 0\n[after_landing.checks]\none = \"sh look.sh one.txt\"\ntwo = \"sh look.sh two.txt\"\n",
        ),
    ]);
    // The setup line builds only in a folder not built yet, notes each build as it begins, waits while the hold file is there, and fails while the fail file is.
    fs::write(
        file("setup-answers"),
        format!(
            "{{\"setup\":\"[ -e built/out ] || {{ pwd -P >> '{place}/builds'; while [ -e '{place}/hold' ]; do sleep 0.1; done; [ ! -e '{place}/fail' ] && mkdir -p built && touch built/out; }}\",\"read\":[]}}\n",
            place = place.display()
        ),
    )
    .unwrap();
    // The stand-in fixing agent notes its folder, waits while the gate of its start is there, commits a fix when it is told to, and otherwise leaves the break.
    remote.merge_agent(&format!(
        "pwd -P >> '{place}/fixes'\n\
         at=$(wc -l < '{place}/fixes' | tr -d ' ')\n\
         while [ -e \"{place}/gate-$at\" ]; do sleep 0.1; done\n\
         if [ -e '{place}/mend' ]; then echo good > one.txt; git commit -q -a -m 'Mend it' >&2; fi\n\
         echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\",\"structured_output\":{{\"fixed\":[],\"left\":[]}}}}'",
        place = place.display()
    ));
    for gate in 1..=4 {
        fs::write(file(&format!("gate-{gate}")), "").unwrap();
    }
    let server_log = file("server.log");
    let github = remote.github.clone();
    let land = |remote: &Remote, name: &str, changed: &str, text: &str| {
        let folder = remote.agent(name);
        change(&folder, changed, text);
        landed(remote.answer(name, &hand_in(&folder, name, vec![])))
    };
    let noted = |landing: &str| {
        polled(&server_log, "the landing got its note", || {
            note_on(&github, landing)
        })
    };
    let reach = |name: &str, count: usize| -> Vec<String> {
        polled(&server_log, &format!("{name} had {count} lines"), || {
            Some(lines(name)).filter(|all| all.len() >= count)
        })
    };
    let logged = |said: &str| {
        let log = fs::read_to_string(&server_log).unwrap();
        log.matches(said).count()
    };
    let ahead = "A copy of the repository was made ready ahead of need, in ";
    let one_more = "so one more is made ready";

    // One folder is made ready at the start, and the first run builds a second for its other runner.
    remote.start();
    polled(&server_log, "a copy was made ready at start", || {
        (logged(ahead) == 1).then_some(())
    });
    noted(&land(&remote, "claude/first", "first.txt", "first\n"));
    let ready = lines("builds");
    assert_eq!(ready.len(), 2, "{ready:?}");
    let asked = logged(one_more);

    // S1: a try takes one of the two, and another starts to build while the agent works.
    fs::write(file("hold"), "").unwrap();
    noted(&land(&remote, "claude/breaks", "one.txt", "bad\n"));
    let first_try = reach("fixes", 1).remove(0);
    let first_new = reach("builds", 3).remove(2);
    assert!(ready.contains(&first_try), "{first_try} was not ready");

    // S3: a run that starts meanwhile uses the folder that is ready, and ends with the replacement still not built.
    let before = lines("ran").len();
    noted(&land(&remote, "claude/meanwhile", "other.txt", "other\n"));
    let other = ready.iter().find(|folder| **folder != first_try).unwrap();
    let ran = lines("ran").split_off(before);
    assert!(
        !ran.is_empty() && ran.iter().all(|folder| folder == other),
        "{ran:?}"
    );
    assert_eq!((lines("builds").len(), logged(ahead)), (3, 1));

    // S2: the second try, right after the first failed, takes the other folder. Its replacement waits for the first one.
    fs::remove_file(file("gate-1")).unwrap();
    assert_eq!(reach("fixes", 2)[1], *other);

    // S4: no folder is ready now, so a run waits for the one being built.
    let before = lines("ran").len();
    let waits = land(&remote, "claude/waits", "third.txt", "third\n");
    remote.shows(&["runner 1", "making its folder ready"]);
    assert_eq!((lines("ran").len(), lines("builds").len()), (before, 3));
    fs::remove_file(file("hold")).unwrap();
    noted(&waits);
    assert_eq!(lines("ran")[before], first_new);
    // S2: the second replacement is built once the first one is.
    polled(&server_log, "both replacements were made ready", || {
        (logged(ahead) == 3).then_some(())
    });
    let builds = lines("builds");
    assert_eq!(builds.len(), 4, "{builds:?}");
    assert_eq!(logged(one_more), asked, "a run built its own");
    // Once the second try has ended, the two folders kept are the two replacements, as many as before the first.
    fs::remove_file(file("gate-2")).unwrap();
    let copies = Path::new(&first_new).parent().unwrap();
    let kept = || {
        let mut kept: Vec<String> = fs::read_dir(copies)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .map(|path| path.display().to_string())
            .collect();
        kept.sort();
        kept
    };
    let mut both = builds[2..].to_vec();
    both.sort();
    polled(&server_log, "only the replacements were left", || {
        (kept() == both).then_some(())
    });

    // S5: a replacement that cannot be built is said in the log, and is tried again only when a run needs a folder.
    noted(&land(&remote, "claude/mends", "one.txt", "good\n"));
    fs::write(file("fail"), "").unwrap();
    noted(&land(&remote, "claude/breaks-again", "one.txt", "worse\n"));
    assert!(both.contains(&reach("fixes", 3)[2]));
    polled(&server_log, "the log said why none was made", || {
        (logged("No copy was made ready ahead of need, since its setup ") == 1).then_some(())
    });
    fs::remove_file(file("fail")).unwrap();
    let asked = logged(one_more);
    fs::write(file("mend"), "").unwrap();
    fs::remove_file(file("gate-3")).unwrap();
    polled(&server_log, "the fix was checked", || {
        reds_on(&remote)
            .iter()
            .all(|red| !red["fixed"].is_null())
            .then_some(())
    });
    noted(&remote.at("refs/heads/main").unwrap());
    assert_eq!((lines("builds").len(), logged(one_more)), (6, asked + 1));

    // S7: the server stops while a replacement is being built, and the next one does not use what was built of it.
    fs::write(file("hold"), "").unwrap();
    noted(&land(&remote, "claude/breaks-more", "one.txt", "worst\n"));
    reach("fixes", 4);
    let half = reach("builds", 7).remove(6);
    remote.stop();
    assert!(Path::new(&half).exists());
    fs::remove_file(file("hold")).unwrap();
    fs::remove_file(file("gate-4")).unwrap();
    let (ran, fixed) = (lines("ran").len(), lines("fixes").len());
    remote.start();
    noted(&land(&remote, "claude/after", "fourth.txt", "fourth\n"));
    reach("fixes", fixed + 1);
    let used = [lines("ran").split_off(ran), lines("fixes").split_off(fixed)].concat();
    assert!(!used.contains(&half), "{half} was used: {used:?}");
    assert!(!Path::new(&half).exists());
    remote.stop();
}

#[unlabeled(
    "AgentMerge::free_copy and AgentMerge::replace_used_up decide this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn land_165_a_folder_a_fixing_try_uses_up_is_replaced_sha1() {
    land_165_a_folder_a_fixing_try_uses_up_is_replaced("sha1");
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
    // Only one server runs for a repository, so the one in the terminal is stopped first.
    remote.stop();
    let owner = |args: &[&str]| {
        let out = Command::new(SERVER)
            .envs(kept_here(&remote.place))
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
    // The setups for clones whose folders are named server, each with what it runs.
    let setups = || {
        fs::read_dir(&agents)
            .unwrap()
            .flatten()
            .filter(|file| {
                file.file_name()
                    .to_string_lossy()
                    .starts_with("landfall-server.server")
            })
            .map(|file| fs::read_to_string(file.path()).unwrap())
            .collect::<Vec<_>>()
    };
    owner(&["start", "--stay-up"]);
    let runs = setups();
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert!(runs[0].contains("<string>start</string>"), "{runs:?}");
    let asked = fs::read_to_string(remote.place.join("launchctl.txt")).unwrap();
    assert!(
        asked
            .lines()
            .any(|line| line.starts_with("bootstrap gui/")
                && line.contains("/landfall-server.server")),
        "{asked}"
    );
    // LAND-109: a clone of another repository whose folder has the same name gets a setup of its own, and stop in the first clone leaves it.
    let other = Remote::new(format);
    let out = Command::new(SERVER)
        .args(["start", "--stay-up"])
        .current_dir(&other.server)
        .env("HOME", &home)
        .env("PATH", &path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(setups().len(), 2, "{:?}", setups());
    owner(&["stop"]);
    let left = setups();
    let theirs = other
        .place
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(left.len() == 1 && left[0].contains(&theirs), "{left:?}");
    // A setup Landfall 1.0.3 or older wrote, named by the folder alone, is stopped too, with the clone's path given another way than start wrote it.
    let old = agents.join("landfall-server.server.plist");
    fs::write(&old, &runs[0]).unwrap();
    let stopped = Command::new(SERVER)
        .args(["stop", "--repo", "server"])
        .current_dir(&remote.place)
        .env("HOME", &home)
        .env("PATH", &path)
        .output()
        .unwrap();
    assert!(stopped.status.success());
    assert!(!old.exists());
    assert_eq!(setups().len(), 1);
    let asked = fs::read_to_string(remote.place.join("launchctl.txt")).unwrap();
    assert!(
        asked.lines().last().is_some_and(
            |line| line.starts_with("bootout gui/") && line.contains("/landfall-server.server")
        ),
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

#[unlabeled(
    "stay_up::retire_old_setup, stay_up::start and stay_up::stop decide this in landfall-server, a program, whose functions a test in tests/ cannot name"
)]
#[test]
fn an_old_setup_is_taken_away_sha1() {
    an_old_setup_is_taken_away("sha1");
}

/// What start says once, where it was typed, about how work lands and what tests it. LAND-150: work lands on the default branch, unless the owner chose it with --branch; nothing is tested after a landing, while landfall.toml names nothing to run after one. LAND-131: a repository that runs checks after a landing and leaves fixing off is told that Landfall can fix what breaks; one that sets helpers is told nothing. A start at login says none of it. Settings land through Landfall, as agents land them, so the owner's clone never fetches them.
#[unlabeled(
    "landfall-server's serve, about_settings and last_seen_settings, with landfall_merge::tests_nothing and fixes_nothing, decide this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn says_once_at_start_how_work_lands_and_what_tests_it() {
    let mut remote = Remote::new("sha1");
    // A stand-in launchctl, so start --stay-up hands the server to nothing.
    let tools = remote.place.join("tools");
    fs::create_dir_all(&tools).unwrap();
    tool(&tools.join("launchctl"), "#!/bin/sh\nexit 0\n");
    let path = std::env::join_paths([tools, remote.place.join("bin")].into_iter().chain(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
    ))
    .unwrap();
    let log = remote.place.join("server.log");
    // How often `said` holds each sentence, by the command each gives: the landing branch to push, the table to name tests in, and the line that turns fixing on.
    let told = |said: &str| {
        let count = |command: &str| said.lines().filter(|line| line.contains(command)).count();
        [
            count("refs/heads/landing"),
            count("[after_landing.checks]"),
            count("helpers = 3"),
        ]
    };
    let (landing, tests, fixing) = ([1, 0, 0], [0, 1, 0], [0, 0, 1]);
    let and = |one: [usize; 3], other: [usize; 3]| [0, 1, 2].map(|at| one[at] + other[at]);
    // The owner runs start --stay-up with `flags` in their clone; hands back what it said.
    let stay_up = |remote: &Remote, flags: &[&str]| {
        let out = Command::new(SERVER)
            .args(["start", "--stay-up"])
            .args(flags)
            .current_dir(&remote.server)
            .envs(kept_here(&remote.place))
            .env("HOME", remote.place.join("home"))
            .env("PATH", &path)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        told(&String::from_utf8_lossy(&out.stderr))
    };
    // The repository starts with no landfall.toml at all, as one that has never named its tests.
    git(&remote.server, &["rm", "-q", "landfall.toml"]);
    git(&remote.server, &["commit", "-q", "-m", "no settings"]);
    git(&remote.server, &["push", "-q", "origin", "HEAD:main"]);
    // LAND-150: a start at login, by the launch agent, says nothing, though nothing is tested after a landing yet.
    remote.launch(&[], &["--in-background"]);
    assert_eq!(
        told(&waited_for(&log, "Landfall is taking work in")),
        [0, 0, 0]
    );
    remote.stop();
    // The owner's first start --stay-up, from the copy that start made, says where work lands and that nothing is tested.
    assert_eq!(stay_up(&remote, &[]), and(landing, tests));
    // Lands `settings` as landfall.toml through the server, then has the owner start it with --stay-up, and hands back what each start said.
    let lands = |remote: &mut Remote, branch: &str, settings: &str| {
        let _ = fs::remove_file(&log);
        remote.start();
        let typed = told(&waited_for(&log, "Landfall is taking work in"));
        let agent = remote.agent(branch);
        change(&agent, "landfall.toml", settings);
        landed(remote.answer(branch, &hand_in(&agent, branch, vec![])));
        remote.stop();
        (typed, stay_up(remote, &[]))
    };
    assert_eq!(
        lands(
            &mut remote,
            "claude/checks",
            "[after_landing.checks]\ngood = \"exit 0\"\n"
        ),
        (and(landing, tests), and(landing, fixing))
    );
    // With no copy of the server's, the clone's last fetch is older than the remote and holds the landfall.toml from before the checks landed, so start --stay-up says nothing of what is tested.
    fs::remove_dir_all(remote.server.join(".git/landfall/repo.git")).unwrap();
    assert_eq!(stay_up(&remote, &[]), landing);
    // Once the owner fetches, the clone holds the remote's tip, and its landfall.toml is read.
    git(&remote.server, &["fetch", "-q"]);
    assert_eq!(stay_up(&remote, &[]), and(landing, fixing));
    // The owner sets helpers in their own clone and pushes it while no server runs, so the server's copy has not seen it: start --stay-up says nothing of fixing, and, given --branch, nothing of where work lands either.
    let helpers = "[after_landing]\nhelpers = 2\n[after_landing.checks]\ngood = \"exit 0\"\n";
    git(&remote.server, &["pull", "-q"]);
    fs::write(remote.server.join("landfall.toml"), helpers).unwrap();
    git(&remote.server, &["commit", "-q", "-am", "helpers"]);
    git(&remote.server, &["push", "-q", "origin", "HEAD:main"]);
    assert_eq!(stay_up(&remote, &["--branch", "main"]), [0, 0, 0]);
    // A start in the terminal brings the copy level first, and says nothing of fixing either, nor of where work lands, since the branch given above is remembered (LAND-158).
    let more = helpers.replace("helpers = 2", "helpers = 1");
    assert_eq!(
        lands(&mut remote, "claude/helpers", &more),
        ([0; 3], [0; 3])
    );
}

/// Starts the server with `releases` as the address of Landfall's newest release, and hands back what it said before it served.
fn said_at_start(remote: &mut Remote, releases: &str) -> String {
    remote.stop();
    let log = remote.place.join("server.log");
    let _ = fs::remove_file(&log);
    // A signed-in claude, so the only thing said at start can be about releases.
    remote.merge_agent("exit 1");
    // The owner names the shared branch, so start does not say where work lands.
    remote.launch(
        &[("LANDFALL_RELEASES", Path::new(releases))],
        &["--branch", "main"],
    );
    let serving = "Landfall is taking work in";
    let started = Instant::now();
    loop {
        let said = fs::read_to_string(&log).unwrap_or_default();
        if let Some(at) = said.find(serving) {
            // The opening line starts with the time, so what was said before it ends at that line's start.
            let line = said[..at].rfind('\n').map_or(0, |end| end + 1);
            // The setup is checked at start too, on a thread of its own, and a check the server stopped is run again, so their lines are left out, as is the line saying no checks run after a landing.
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

#[unlabeled(
    "notice::newer decides this in landfall-server, a program, whose functions a test in tests/ cannot name"
)]
#[test]
fn says_when_a_newer_landfall_is_out_sha1() {
    says_when_a_newer_landfall_is_out("sha1");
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
    /// Hands back the folder of stand-in tools, first on the PATH it also gives.
    fn over_ssh(&self) -> (PathBuf, std::ffi::OsString) {
        let tools = self.place.join("tools");
        fs::create_dir_all(&tools).unwrap();
        let down = self.place.join("down");
        let refused = self.place.join("refused");
        let at = |name: &str| self.place.join(name).display().to_string();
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
                 \x20 fi;;\n\
                 esac\n\
                 exec sh -c \"git ${{last#git-}}\"\n",
                down.display(),
                refused.display(),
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
    // LAND-80: the stand-in claude is signed in, so each landing goes to the runners, which say of this repository that it names nothing to run.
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

    // LAND-80 S4: a push that cannot reach the remote marks no red fixed and starts no check; once a later round's push gets the landing there, its red shows fixed by it and it is checked once.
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
    assert!(remote.checked().is_empty());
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
    assert_eq!(remote.checked(), ["claude/four"]);
}

#[unlabeled(
    "Flow::published, with remote::Reach::failed, decides this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn says_once_why_the_remote_cannot_be_reached_sha1() {
    says_once_why_the_remote_cannot_be_reached("sha1");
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
    // A stand-in for the Mac's launchctl, which starts the launch agent as launchd does: with only the settings its file names, and the test's own place.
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
             env -i HOME=\"$HOME\" TMPDIR=\"$TMPDIR\" LANDFALL_RELEASES=\"$LANDFALL_RELEASES\" \"$@\" < /dev/null >> \"$log\" 2>&1 &\n\
             echo $! > \"$pid\"\n",
            pid = pid.display()
        ),
    );
    let home = remote.place.join("home");
    fs::create_dir_all(&home).unwrap();
    let stay_up = |agent: Option<&str>, more: &[&str]| {
        let mut command = Command::new(SERVER);
        command.envs(kept_here(&remote.place));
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
    // LAND-157 S5: it also says how long the server waits before it tries again. The time the owner gave is kept, and with none given none is kept, so the server follows the default of its version.
    let kept = || remote.saved().expect("the options are saved");
    for (given, waits) in [
        (&["--branch", "main"][..], "10 seconds"),
        (
            &["--branch", "main", "--check-github-every", "30s"][..],
            "30 seconds",
        ),
    ] {
        let out = stay_up(None, given);
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{said}");
        assert!(said.contains(REFUSED), "{said}");
        assert!(said.contains(waits), "{said}");
        let kept = kept();
        assert_eq!(kept["branch"], "main", "{kept}");
        assert_eq!(
            kept["check_github_every"].is_string(),
            given.contains(&"--check-github-every"),
            "{kept}"
        );
        // The background server still runs, trying to reach the remote, and only one may run, so it is stopped before the next.
        let stopped = Command::new(SERVER)
            .arg("stop")
            .current_dir(&remote.server)
            .env("HOME", &home)
            .env("PATH", &path)
            .output()
            .unwrap();
        assert!(stopped.status.success());
    }

    // LAND-44 S2: the terminal signs in through an SSH agent, and the background server does too: work lands.
    // LAND-76 S3 and LAND-78 S5: the time limit and the key the owner gives are kept by the server started at each login, and so are LAND-148's leave for the agents to run tests with no sandbox and how often it checks GitHub (LAND-157 S1).
    let key = remote.place.join("landfall-key");
    fs::write(&key, KEY).unwrap();
    // The server keeps the key's real path, which differs where a folder above it is a link, as /tmp is on a Mac.
    let key = fs::canonicalize(&key).unwrap().display().to_string();
    let out = stay_up(
        Some(SSH_AGENT),
        &[
            "--agent-limit",
            "20m",
            "--check-github-every",
            "2s",
            "--ssh-key",
            key.as_str(),
            "--agents-run-tests-without-sandbox",
            "--fixing-agent-may-run",
            "node site/build.mjs",
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let kept = kept();
    assert_eq!(kept["agent_limit"], "20m", "{kept}");
    assert_eq!(kept["check_github_every"], "2s", "{kept}");
    assert_eq!(kept["ssh_key"], key.as_str(), "{kept}");
    assert_eq!(kept["agents_run_tests_without_sandbox"], true, "{kept}");
    // LAND-166: so is what the fixing agent may run.
    assert_eq!(
        kept["fixing_agent_may_run"],
        serde_json::json!(["node site/build.mjs"]),
        "{kept}"
    );
    let one = remote.agent("claude/background");
    change(&one, "b.txt", "new\n");
    landed(remote.answer(
        "claude/background",
        &hand_in(&one, "claude/background", vec![]),
    ));
}

#[unlabeled(
    "stay_up::start decides this in landfall-server, a program, whose functions a test in tests/ cannot name"
)]
#[test]
fn the_background_server_signs_in_as_the_terminal_does_sha1() {
    the_background_server_signs_in_as_the_terminal_does("sha1");
}

#[unlabeled(
    "update::follow decides this in landfall-server, a program, whose functions a test in tests/ cannot name"
)]
#[test]
fn land_155_s1_a_server_goes_on_as_the_newly_installed_version_with_its_options() {
    let mut remote = Remote::new("sha1");
    git(&remote.github, &["branch", "release", "main"]);
    remote.install("7.0.0");
    remote.launch(&[], &["--branch", "release"]);
    let log = remote.place.join("server.log");
    waited_for(&log, "Landfall is taking work in");

    remote.install("7.0.1");
    waited_for(&log, "running 7.0.1");

    // --branch is still the owner's: the work lands on release, and main stays as it was.
    let main = remote.at("refs/heads/main");
    let one = remote.agent("claude/after-update");
    change(&one, "b.txt", "new\n");
    let landing = landed(remote.answer(
        "claude/after-update",
        &hand_in(&one, "claude/after-update", vec![]),
    ));
    assert_eq!(remote.at("refs/heads/release"), Some(landing));
    assert_eq!(remote.at("refs/heads/main"), main);
}

#[unlabeled(
    "update::follow decides this in landfall-server, a program, whose functions a test in tests/ cannot name"
)]
#[test]
fn land_155_s2_a_server_testing_a_landing_finishes_before_it_goes_on_as_the_new_version() {
    let mut remote = Remote::new("sha1");
    let hold = remote.place.join("hold");
    let runs = remote.place.join("runs");
    let slow = format!(
        "echo run >> '{}'\nwhile [ -e '{}' ]; do sleep 0.1; done\n",
        runs.display(),
        hold.display()
    );
    remote.with_tests(&[
        (
            "landfall.toml",
            "[after_landing.checks]\nslow = \"sh slow.sh\"\n",
        ),
        ("slow.sh", &slow),
    ]);
    remote.merge_agent("exit 1");
    remote.install("7.0.0");
    remote.start();
    let log = remote.place.join("server.log");
    fs::write(&hold, "").unwrap();
    let one = remote.agent("claude/one");
    change(&one, "b.txt", "new\n");
    let landing = landed(remote.answer("claude/one", &hand_in(&one, "claude/one", vec![])));
    waited_for(&runs, "run");

    remote.install("7.0.1");
    waited_for(&log, "once the work in hand is done");
    assert!(!fs::read_to_string(&log).unwrap().contains("running 7.0.1"));
    fs::remove_file(&hold).unwrap();
    waited_for(&log, "running 7.0.1");

    // The check it was in finished, and the new version did not run it again.
    let note = polled(&log, "the landing got its note", || {
        note_on(&remote.github, &landing)
    });
    assert!(note.contains("1 test or check (passed)"), "{note}");
    assert_eq!(fs::read_to_string(&runs).unwrap(), "run\n");
}

impl Remote {
    /// Stand-ins for loginctl, and for systemctl, which is not reached unless told where the person's systemd is, and runs the command its service file names with only the settings it names. Hands back the file that names the running service's process, and the PATH that finds them first.
    fn services(&self) -> (PathBuf, std::ffi::OsString) {
        let pid = self.place.join("background.pid");
        let tools = self.place.join("tools");
        fs::create_dir_all(&tools).unwrap();
        tool(&tools.join("loginctl"), "#!/bin/sh\nexit 0\n");
        tool(
            &tools.join("systemctl"),
            &format!(
                "#!/bin/bash\n\
                 [ -n \"$XDG_RUNTIME_DIR\" ] || exit 1\n\
                 pid='{pid}'\n\
                 file=\"$HOME/.config/systemd/user/$3\"\n\
                 case \"$2\" in\n\
                 stop) kill \"$(cat \"$pid\")\"; rm -f \"$pid\" ;;\n\
                 restart)\n\
                 eval \"envs=($(sed -n 's/^Environment=//p' \"$file\"))\"\n\
                 eval \"run=($(sed -n 's/^ExecStart=//p' \"$file\"))\"\n\
                 log=$(sed -n 's/^StandardOutput=append://p' \"$file\")\n\
                 env -i HOME=\"$HOME\" LANDFALL_RELEASES=\"$LANDFALL_RELEASES\" \"${{envs[@]}}\" \"${{run[@]}}\" < /dev/null >> \"$log\" 2>&1 &\n\
                 echo $! > \"$pid\" ;;\n\
                 esac\n",
                pid = pid.display()
            ),
        );
        let path = std::env::join_paths([tools, self.place.join("bin")].into_iter().chain(
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
        ))
        .unwrap();
        fs::create_dir_all(self.place.join("home")).unwrap();
        (pid, path)
    }

    /// The options the server's owner chose, as they are saved in the clone.
    fn saved(&self) -> Option<serde_json::Value> {
        let file = self.server.join(".git/landfall/server.json");
        let text = fs::read_to_string(file).ok()?;
        Some(serde_json::from_str(&text).unwrap())
    }
}

#[cfg(target_os = "linux")]
#[unlabeled(
    "stay_up::start and stay_up::stop decide this in landfall-server, a program, whose functions a test in tests/ cannot name"
)]
#[test]
fn land_155_s3_stay_up_runs_the_server_as_a_service_on_linux() {
    let remote = Remote::new("sha1");
    git(&remote.github, &["branch", "release", "main"]);
    git(&remote.server, &["remote", "rename", "origin", "upstream"]);
    let (pid, path) = remote.services();
    let _background = Background(pid.clone());
    let owner = |args: &[&str]| {
        let out = Command::new(SERVER)
            .args(args)
            .current_dir(&remote.server)
            .envs(kept_here(&remote.place))
            .env("HOME", remote.home())
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_RUNTIME_DIR")
            .env("PATH", &path)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };

    owner(&[
        "start",
        "--stay-up",
        "--remote",
        "upstream",
        "--branch",
        "release",
        "--check-github-every",
        "2s",
    ]);
    let one = remote.agent("claude/service");
    change(&one, "b.txt", "new\n");
    let landing = landed(remote.answer("claude/service", &hand_in(&one, "claude/service", vec![])));
    assert_eq!(remote.at("refs/heads/release"), Some(landing));

    owner(&["stop"]);
    assert!(!pid.exists());
    let left = fs::read_dir(remote.place.join("home/.config/systemd/user"))
        .unwrap()
        .count();
    assert_eq!(left, 0);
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

    /// The branches whose landing went to the runners, once for each time, in order: this repository names nothing to run, and the log says so of each.
    fn checked(&self) -> Vec<String> {
        fs::read_to_string(self.place.join("server.log"))
            .unwrap_or_default()
            .lines()
            .filter(|line| line.contains(" was not checked: "))
            .filter_map(|line| line.split_once("  ")?.1.split_once(": "))
            .map(|(branch, _)| branch.to_string())
            .collect()
    }

    /// The branches each merge agent was started for, one line each, in the order they started.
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
    let missing_at = missing.to_str().unwrap();
    // LAND-110: a key given as --ssh-key=<file> is the same key, and a flag the server does not know is refused, not passed over. Each is given with a remote out of reach, so a server that passes over the flag stops too.
    let joined = format!("--ssh-key={missing_at}");
    for (given, named) in [
        (vec!["--ssh-key", missing_at], missing_at),
        (vec!["--ssh-key", locked_at], locked_at),
        (vec!["--ssh-key", not_taken_at], not_taken_at),
        (vec!["--remote", "web", "--ssh-key", key_at], key_at),
        (vec!["--ssh-key"], "--ssh-key"),
        (vec!["--remote", "web", joined.as_str()], missing_at),
        (vec!["--remote", "web", "--brnch", "release"], "--brnch"),
        // LAND-157 S3: a time that is not allowed stops the start too, in the sentence the owner reads.
        (
            vec!["--remote", "web", "--check-github-every", "5m"],
            "--check-github-every takes a time from 2s to 1m, such as 10s, not \"5m\".",
        ),
    ] {
        let out = Command::new(SERVER)
            .envs(kept_here(&remote.place))
            .arg("start")
            .args(&given)
            .current_dir(&remote.server)
            .env("HOME", remote.place.join("home"))
            .env("PATH", &path)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{said}");
        assert!(said.contains(named), "{said}");
    }

    // LAND-80: the stand-in claude is signed in, so each landing goes to the runners, which say of this repository that it names nothing to run, and a merge agent combines a clash in a.txt.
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
    remote.shows(&[
        "claude/one",
        "not landed: the remote refused the push to main",
    ]);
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

    // LAND-80 S1 and S5: the agent refused before hands in again and it lands, its red shows fixed by that landing, and it is checked and noted.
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

    // LAND-80 S7: three clashes with two in a.txt, a merge agent combines the two, and the remote refuses the combined landing, so three is refused and its red is not marked fixed. The key given above is remembered (LAND-158), so what the server saved is removed first.
    fs::remove_file(remote.server.join(".git/landfall/server.json")).unwrap();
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

    // LAND-80 S2, S3, S5 and S7: only the two landings the remote took were checked, once each, and a merge agent started for three's clash; nothing ran for a refused landing.
    assert_eq!(remote.checked(), ["claude/two", "claude/one"]);
    assert_eq!(remote.agents_started(), ["claude/three"]);

    // LAND-78 S6: the key's secret is never written to the log.
    let said = fs::read_to_string(&log).unwrap();
    assert!(!said.contains("landfall-test-secret"), "{said}");
}

#[unlabeled(
    "landfall-server's ssh_key refuses a bad key and its check_every a bad time, in a program whose functions a test in tests/ cannot name, and remote::Remote::push_all with Flow::published decides the rest in the server, which the test kills"
)]
#[test]
fn the_server_pushes_with_a_key_of_its_own_sha1() {
    the_server_pushes_with_a_key_of_its_own("sha1");
}

#[unlabeled(
    "landfall-server's lock, names and serve decide this in landfall-server, a program, whose functions a test in tests/ cannot name"
)]
#[test]
fn a_second_server_for_one_repository_is_refused_and_told_how_to_stop_the_first() {
    let mut remote = Remote::new("sha1");
    let log = remote.place.join("server.log");
    let home = remote.place.join("home");
    let serving = || {
        fs::read_to_string(&log)
            .unwrap_or_default()
            .contains("Landfall is taking work in")
            .then_some(())
    };
    // A worktree of the clone is the same repository, so a server started there is refused too.
    let worktree = remote.place.join("worktree");
    git(
        &remote.server,
        &["worktree", "add", "-q", worktree.to_str().unwrap()],
    );
    let kept = kept_here(&remote.place);
    let second = |folder: &Path| {
        Command::new(SERVER)
            .envs(kept.clone())
            .arg("start")
            .current_dir(folder)
            .env("HOME", &home)
            .output()
            .unwrap()
    };
    // Another clone of the same repository is the same repository too, even with its remote spelled another way.
    let other = remote.place.join("other");
    git(&remote.place, &["clone", "-q", "github", "other"]);
    let spelled = format!("file://{}/", remote.github.display());
    git(&other, &["remote", "set-url", "origin", &spelled]);
    let folder = fs::canonicalize(&remote.server).unwrap();

    // The first server was started by the launch agent, so the way to stop it is landfall-server stop for its clone.
    remote.launch(&[], &["--in-background"]);
    polled(&log, "served", serving);
    let pid = remote.serving.as_ref().unwrap().id();
    for at in [&remote.server, &worktree, &other] {
        let out = second(at);
        let said = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{said}");
        assert!(said.contains("already running"), "{said}");
        assert!(said.contains(&format!("process {pid}")), "{said}");
        assert!(
            said.contains(&format!("landfall-server stop --repo {}", folder.display())),
            "{said}"
        );
    }

    // LAND-115: the other clone kept a setup of its own from before only one server could run, and its server, started by launchd, takes that setup away and says so once, so it is not started again every ten seconds.
    use std::os::unix::fs::PermissionsExt;
    let agents = home.join("Library/LaunchAgents");
    fs::create_dir_all(&agents).unwrap();
    let plist = agents.join("landfall-server.other.plist");
    fs::write(
        &plist,
        format!(
            "<plist><array><string>start</string><string>--repo</string><string>{}</string></array></plist>\n",
            other.display()
        ),
    )
    .unwrap();
    let tools = remote.place.join("tools");
    fs::create_dir_all(&tools).unwrap();
    let asked = remote.place.join("asked.txt");
    for tool in ["launchctl", "osascript"] {
        let at = tools.join(tool);
        fs::write(
            &at,
            format!("#!/bin/sh\necho \"{tool} $*\" >> '{}'\n", asked.display()),
        )
        .unwrap();
        fs::set_permissions(&at, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = std::env::join_paths(std::iter::once(tools).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .unwrap();
    let out = Command::new(SERVER)
        .args(["start", "--repo", other.to_str().unwrap()])
        .args(["--data", other.join(".git/landfall").to_str().unwrap()])
        .arg("--in-background")
        .current_dir(&remote.place)
        .env("HOME", &home)
        .env("PATH", &path)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(!plist.exists());
    let said = fs::read_to_string(&asked).unwrap();
    assert!(
        said.lines()
            .any(|line| line.starts_with("osascript")
                && line.contains(&folder.display().to_string())),
        "{said}"
    );
    assert!(
        said.lines()
            .any(|line| line.starts_with("launchctl bootout gui/")
                && line.ends_with("/landfall-server.other")),
        "{said}"
    );

    // Started in a terminal, it is stopped there or by its process number.
    remote.stop();
    fs::remove_file(&log).unwrap();
    remote.start();
    polled(&log, "served", serving);
    let pid = remote.serving.as_ref().unwrap().id();
    let said = String::from_utf8_lossy(&second(&worktree).stderr).into_owned();
    assert!(said.contains(&format!("kill {pid}")), "{said}");
    // A server in a terminal is no leftover setup, so the other clone's setup stays while it runs.
    fs::write(
        &plist,
        format!(
            "<plist><array><string>start</string><string>--repo</string><string>{}</string></array></plist>\n",
            other.display()
        ),
    )
    .unwrap();
    let out = Command::new(SERVER)
        .args(["start", "--repo", other.to_str().unwrap()])
        .args(["--data", other.join(".git/landfall").to_str().unwrap()])
        .arg("--in-background")
        .current_dir(&remote.place)
        .env("HOME", &home)
        .env("PATH", &path)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(plist.exists());

    // Once the first has stopped, however it stopped, a new one starts and work lands on it.
    remote.stop();
    remote.start();
    let one = remote.agent("claude/after-the-first");
    change(&one, "b.txt", "new\n");
    landed(remote.answer(
        "claude/after-the-first",
        &hand_in(&one, "claude/after-the-first", vec![]),
    ));

    // LAND-114: a clone that reaches the repository through a nickname for the host in the SSH settings, such as github-work, is the same repository too.
    remote.stop();
    let ssh = remote.place.join("tools/ssh");
    fs::write(
        &ssh,
        "#!/bin/sh\n[ \"$1\" = -G ] || exit 255\ncase \"$2\" in github-work) echo 'hostname github.com' ;; *) echo \"hostname $2\" ;; esac\n",
    )
    .unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).unwrap();
    let mut first = None;
    for (name, url) in [
        ("work-a", "git@github.com:owner/repo.git"),
        ("work-b", "git@github-work:owner/repo.git"),
    ] {
        git(&remote.place, &["clone", "-q", "github", name]);
        let clone = remote.place.join(name);
        git(&clone, &["remote", "set-url", "origin", url]);
        let said_at = remote.place.join(format!("{name}.log"));
        let mut start = Command::new(SERVER);
        start
            .args(["start", "--branch", "main"])
            .current_dir(&clone)
            .env("HOME", &home)
            .env("PATH", &path)
            .stdout(Stdio::null())
            .stderr(fs::File::create(&said_at).unwrap());
        match first {
            // The first is running once it tries to reach the remote, which it cannot.
            None => {
                first = Some(start.spawn().unwrap());
                waited_for(&said_at, landfall_door::remote::UNREACHED);
            }
            Some(ref mut first) => {
                // A refused server ends at once; one that is not is stopped, with the first, before the test fails.
                let mut second = start.spawn().unwrap();
                let waited = Instant::now();
                let ended = loop {
                    match second.try_wait().unwrap() {
                        Some(ended) => break Some(ended),
                        None if waited.elapsed() > Duration::from_secs(30) => break None,
                        None => std::thread::sleep(Duration::from_millis(100)),
                    }
                };
                for server in [&mut second, first] {
                    let _ = server.kill();
                    let _ = server.wait();
                }
                let said = fs::read_to_string(&said_at).unwrap();
                assert_eq!(ended.and_then(|ended| ended.code()), Some(2), "{said}");
            }
        }
    }
}

#[unlabeled(
    "landfall-server's serve, with stay_up::clone_gone, decides this in landfall-server, a program, whose functions a test in tests/ cannot name"
)]
#[test]
fn a_background_server_whose_clone_is_gone_takes_its_setup_away_and_says_so_once() {
    use std::os::unix::fs::PermissionsExt;
    let remote = Remote::new("sha1");
    let home = remote.place.join("home");
    let agents = home.join("Library/LaunchAgents");
    fs::create_dir_all(&agents).unwrap();
    // The clone was moved away; launchd made its log's folders again when it started the server.
    let gone = remote.place.join("projects/kyroco");
    let data = gone.join(".git/landfall");
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("server.log"), "").unwrap();
    // A file of the person's own, left where the clone was.
    fs::write(gone.join("notes.txt"), "mine\n").unwrap();
    let setup = |repo: &Path| {
        format!(
            "<plist><dict><key>ProgramArguments</key><array><string>start</string><string>--repo</string><string>{}</string></array></dict></plist>\n",
            repo.display()
        )
    };
    let plist = agents.join("landfall-server.kyroco.plist");
    fs::write(&plist, setup(&gone)).unwrap();
    // Stand-ins for the Mac's launchctl and osascript, which note what they are asked.
    let tools = remote.place.join("tools");
    fs::create_dir_all(&tools).unwrap();
    let asked = remote.place.join("asked.txt");
    for tool in ["launchctl", "osascript"] {
        let at = tools.join(tool);
        fs::write(
            &at,
            format!("#!/bin/sh\necho \"{tool} $*\" >> '{}'\n", asked.display()),
        )
        .unwrap();
        fs::set_permissions(&at, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = std::env::join_paths(std::iter::once(tools.clone()).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .unwrap();
    let start = |repo: &Path| {
        Command::new(SERVER)
            .envs(kept_here(&remote.place))
            .args(["start", "--repo", repo.to_str().unwrap()])
            .args(["--data", repo.join(".git/landfall").to_str().unwrap()])
            .arg("--in-background")
            .current_dir(&remote.place)
            .env("HOME", &home)
            .env("PATH", &path)
            .output()
            .unwrap()
    };

    let out = start(&gone);
    assert!(!out.status.success());
    // Its setup and the folders made for its log are gone, and nothing else under the old place is touched.
    assert!(!plist.exists());
    assert!(!gone.join(".git").exists());
    assert_eq!(
        fs::read_to_string(gone.join("notes.txt")).unwrap(),
        "mine\n"
    );
    let said = fs::read_to_string(&asked).unwrap();
    assert!(
        said.lines()
            .any(|line| line.starts_with("launchctl bootout gui/")
                && line.ends_with("/landfall-server.kyroco")),
        "{said}"
    );
    assert!(
        said.lines().any(|line| line.starts_with("osascript")
            && line.contains(&format!("{} is gone", gone.display()))),
        "{said}"
    );

    // A setup of the same name written for another folder is not this clone's, so it stays.
    let elsewhere = remote.place.join("elsewhere/kyroco");
    fs::write(&plist, setup(&elsewhere)).unwrap();
    fs::remove_file(&asked).unwrap();
    assert!(!start(&gone).status.success());
    assert!(plist.exists());
    assert!(!asked.exists());

    // A worktree whose clone was deleted is gone too, though its own folder stays.
    let main = remote.place.join("projects/main");
    fs::create_dir_all(&main).unwrap();
    git(&main, &["init", "--quiet"]);
    git(
        &main,
        &["commit", "--quiet", "--allow-empty", "-m", "first"],
    );
    let worktree = remote.place.join("projects/wt");
    git(
        &main,
        &["worktree", "add", "--quiet", worktree.to_str().unwrap()],
    );
    let plist = agents.join("landfall-server.wt.plist");
    fs::write(&plist, setup(&worktree)).unwrap();
    fs::remove_dir_all(&main).unwrap();
    assert!(!start(&worktree).status.success());
    assert!(!plist.exists());
    fs::remove_file(&asked).unwrap();

    // A clone still in its place that cannot be opened for now keeps its setup, and says why, so the next start can serve it once that passes.
    let here = remote.place.join("projects/app");
    fs::create_dir_all(&here).unwrap();
    git(&here, &["init", "--quiet"]);
    let plist = agents.join("landfall-server.app.plist");
    fs::write(&plist, setup(&here)).unwrap();
    let config = here.join(".git/config");
    let written = fs::read_to_string(&config).unwrap();
    fs::write(&config, format!("{written}[core\n")).unwrap();
    let out = start(&here);
    assert!(!out.status.success());
    assert!(plist.exists());
    assert!(!asked.exists());
    fs::write(&config, &written).unwrap();
    let dot_git = here.join(".git");
    fs::set_permissions(&dot_git, fs::Permissions::from_mode(0o000)).unwrap();
    let out = start(&here);
    fs::set_permissions(&dot_git, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!out.status.success());
    assert!(plist.exists());
    assert!(!asked.exists());
}

/// Whether `shown`, a commit's parents and subject on two lines, is a commit with `subject` whose first parent is `hand_in`;
/// a second parent is the answer before it.
fn answers_with(shown: &str, hand_in: &str, subject: &str) -> bool {
    shown.split_once('\n').is_some_and(|(parents, said)| {
        parents.split(' ').next() == Some(hand_in) && said == subject
    })
}

/// LAND-65 S1, S6, S7 and S8: watch shows a server with nothing to do as all zeros, from a worktree and from another clone of the same repository too, and says that a server that ended is not answering. None of it is in color where it is no terminal.
#[unlabeled(
    "watch::watch prints this in a program of its own, and the test kills the server that answers it, so Pluck cannot count it"
)]
#[test]
fn watch_finds_the_server_of_the_repository_and_says_when_none_answers() {
    let mut remote = Remote::new("sha1");
    let none = remote.watched(&remote.server);
    assert!(none.contains("not answering"), "{none}");
    remote.start();
    remote.shows(&["main green", "looked at"]);
    let worktree = remote.place.join("worktree");
    git(
        &remote.server,
        &["worktree", "add", "-q", &worktree.display().to_string()],
    );
    let clone = remote.agent("claude/other");
    for folder in [&remote.server, &worktree, &clone] {
        let shown = remote.watched(folder);
        for row in [
            "Landing",
            "Merge agents",
            "Test runners",
            "Fixing agent",
            "Waiting",
            "Failing tests",
        ] {
            assert!(
                shown
                    .lines()
                    .any(|line| line.trim_start().strip_prefix(row).map(str::trim) == Some("0")),
                "{row} in {shown}"
            );
        }
        assert!(!shown.contains('\x1b'), "{shown}");
    }
    remote.stop();
    let ended = remote.watched(&remote.server);
    assert!(ended.contains("not answering"), "{ended}");
}

/// `landfall-server config` in a terminal of its own, tall enough for every row and wide enough for every sentence.
struct Config {
    child: Child,
    terminal: fs::File,
    drawn: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
}

impl Drop for Config {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Remote {
    /// Opens the screen in the server's clone, and waits until it shows the settings.
    fn config(&self) -> Config {
        let path = std::env::var_os("PATH").unwrap_or_default();
        self.config_with(&path, &self.server, &["config"])
    }

    fn config_with(&self, path: &std::ffi::OsStr, folder: &Path, args: &[&str]) -> Config {
        use std::os::fd::FromRawFd;
        let (mut ours, mut theirs) = (0, 0);
        let mut size = libc::winsize {
            ws_row: 45,
            ws_col: 300,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: openpty writes two open files into the numbers it is given, and each becomes one File that closes it.
        let (terminal, theirs) = unsafe {
            let opened = libc::openpty(
                &mut ours,
                &mut theirs,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &raw mut size,
            );
            assert_eq!(opened, 0);
            (fs::File::from_raw_fd(ours), fs::File::from_raw_fd(theirs))
        };
        let child = Command::new(SERVER)
            .args(args)
            .current_dir(folder)
            .envs(kept_here(&self.place))
            .env("HOME", self.home())
            .env("PATH", path)
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_RUNTIME_DIR")
            .env_remove("GIT_EDITOR")
            .stdin(theirs.try_clone().unwrap())
            .stdout(theirs.try_clone().unwrap())
            .stderr(theirs)
            .spawn()
            .unwrap();
        let drawn = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
        let (mut from, to) = (terminal.try_clone().unwrap(), drawn.clone());
        std::thread::spawn(move || {
            let mut some = [0; 4096];
            while let Ok(read @ 1..) = std::io::Read::read(&mut from, &mut some) {
                to.lock().unwrap().extend_from_slice(&some[..read]);
            }
        });
        let screen = Config {
            child,
            terminal,
            drawn,
        };
        screen.waits("shows the settings", |shown| shown.contains("Esc leave"));
        screen
    }
}

/// Whether the row named `name` shows `value`.
fn has(shown: &str, name: &str, value: &str) -> bool {
    shown
        .lines()
        .any(|line| line.contains(name) && line.contains(value))
}

impl Config {
    /// The screen as it was last drawn whole, without its colors.
    fn shown(&self) -> String {
        let drawn = String::from_utf8_lossy(&self.drawn.lock().unwrap()).into_owned();
        let whole = &drawn[..drawn.rfind("\x1b[J").unwrap_or(0)];
        let last = &whole[whole.rfind("\x1b[H").map_or(0, |at| at + 3)..];
        let mut shown = String::new();
        let mut code = false;
        for letter in last.chars() {
            match letter {
                '\x1b' => code = true,
                _ if code => code = !letter.is_ascii_alphabetic(),
                _ => shown.push(letter),
            }
        }
        shown
    }

    fn waits(&self, what: &str, there: impl Fn(&str) -> bool) {
        let started = Instant::now();
        while !there(&self.shown()) {
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "never {what}: {}",
                self.shown()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn waits_for(&self, name: &str, value: &str) {
        self.waits(&format!("shows {name} {value}"), |shown| {
            has(shown, name, value)
        });
    }

    fn types(&mut self, typed: &str) {
        std::io::Write::write_all(&mut self.terminal, typed.as_bytes()).unwrap();
    }

    /// Goes to the row named `name`, from the first one down.
    fn choose(&mut self, name: &str) {
        let chosen = |shown: &str| {
            let line = shown.lines().find(|line| line.starts_with('>'));
            line.unwrap_or_default().to_string()
        };
        self.types("\x1b[H");
        self.waits_for("> ", "Land work on branch");
        while !chosen(&self.shown()).contains(name) {
            let before = chosen(&self.shown());
            self.types("\x1b[B");
            self.waits(&format!("goes down to {name}"), |shown| {
                chosen(shown) != before
            });
        }
    }

    /// Types `value` over the setting named `name`, and Enter.
    fn enters(&mut self, name: &str, value: &str) {
        self.choose(name);
        self.types("\r");
        self.waits("lets it be edited", |shown| shown.contains("Enter keep"));
        self.types(&format!("{}{value}\r", "\x7f".repeat(40)));
    }

    /// The same for a value that is taken.
    fn sets(&mut self, name: &str, value: &str) {
        self.enters(name, value);
        self.waits("takes it", |shown| {
            has(shown, name, value) && shown.contains("Esc leave")
        });
    }

    fn ticks(&mut self, name: &str) {
        self.choose(name);
        let before = has(&self.shown(), name, "[x]");
        self.types(" ");
        self.waits("ticks it", |shown| has(shown, name, "[x]") != before);
    }

    /// Saves, and waits until the screen says what became of it.
    fn saves(&mut self) {
        self.types("s");
        self.waits("saves", |shown| shown.to_lowercase().contains("saved"));
    }

    /// Leaves by typing `typed`, and waits until the program ends.
    fn leaves(mut self, typed: &str) {
        self.types(typed);
        let started = Instant::now();
        while self.child.try_wait().unwrap().is_none() {
            assert!(started.elapsed() < Duration::from_secs(10), "never left");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Remote {
    /// Puts `text` in landfall.toml on the shared branch, or takes the file away, as a person's push does.
    fn settings(&self, text: Option<&str>) {
        let folder = self.agent("claude/settings");
        if let Some(text) = text {
            change(&folder, "landfall.toml", text);
        } else {
            git(&folder, &["rm", "-q", "landfall.toml"]);
            git(&folder, &["commit", "-q", "-m", "none"]);
        }
        git(&folder, &["push", "-q", "origin", "HEAD:main"]);
        fs::remove_dir_all(folder).unwrap();
    }

    /// landfall.toml on the shared branch.
    fn settings_now(&self) -> String {
        git(&self.github, &["show", "main:landfall.toml"])
    }

    /// Hands a new file in on `branch` and says which commit landed it.
    fn lands(&self, branch: &str) -> String {
        let agent = self.agent(branch);
        change(
            &agent,
            &format!("{}.txt", branch.replace('/', "-")),
            "new\n",
        );
        landed(self.answer(branch, &hand_in(&agent, branch, vec![])))
    }
}

#[unlabeled(
    "update::follow and Screen::still decide this in landfall-server, a program, whose functions a test in tests/ cannot name"
)]
#[test]
fn land_158_s1_a_running_server_takes_a_saved_setting_once_it_is_idle() {
    let mut remote = Remote::new("sha1");
    let hold = remote.place.join("hold");
    let runs = remote.place.join("runs");
    let slow = format!(
        "echo run >> '{}'\nwhile [ -e '{}' ]; do sleep 0.1; done\n",
        runs.display(),
        hold.display()
    );
    remote.with_tests(&[
        (
            "landfall.toml",
            "[after_landing.checks]\nslow = \"sh slow.sh\"\n",
        ),
        ("slow.sh", &slow),
    ]);
    git(&remote.github, &["branch", "release", "main"]);
    // The owner's clone has a release of its own, with a commit nobody handed in.
    git(&remote.server, &["switch", "-q", "-c", "release"]);
    change(&remote.server, "mine.txt", "mine\n");
    git(&remote.server, &["switch", "-q", "main"]);
    remote.merge_agent("exit 1");
    remote.start();
    let log = remote.place.join("server.log");
    waited_for(&log, "taking work in");

    // A server that takes its new settings while the remote is out of reach waits for it.
    let mut screen = remote.config();
    let away = remote.place.join("away");
    fs::rename(&remote.github, &away).unwrap();
    screen.sets("Check GitHub every", "3s");
    screen.saves();
    waited_for(&log, "with its new settings");
    std::thread::sleep(Duration::from_secs(1));
    fs::rename(&away, &remote.github).unwrap();

    fs::write(&hold, "").unwrap();
    remote.lands("claude/one");
    waited_for(&runs, "run");
    screen.sets("Land work on branch", "release");
    screen.saves();
    // The server is testing the landing, so work still lands on main, and the screen says so.
    screen.waits_for("Land work on branch", "main until");
    let main = remote.lands("claude/two");
    assert_eq!(remote.at("refs/heads/main"), Some(main.clone()));

    fs::remove_file(&hold).unwrap();
    screen.waits("uses the new branch", |shown| {
        !has(shown, "Land work on branch", "until")
    });
    let released = remote.lands("claude/three");
    assert_eq!(remote.at("refs/heads/release"), Some(released));
    assert_eq!(remote.at("refs/heads/main"), Some(main));
    let files = git(&remote.github, &["ls-tree", "--name-only", "release"]);
    assert!(!files.contains("mine.txt"), "{files}");
}

#[unlabeled(
    "Screen::save_server and place decide this in landfall-server, a program, whose functions a test in tests/ cannot name"
)]
#[test]
fn land_158_s2_a_server_started_later_uses_what_was_saved() {
    let mut remote = Remote::new("sha1");
    git(&remote.github, &["branch", "release", "main"]);
    // The owner's clone, which the server's copy was made from, holds a commit on release that nobody handed in.
    git(&remote.server, &["switch", "-q", "-c", "release"]);
    change(&remote.server, "mine.txt", "mine\n");
    git(&remote.server, &["switch", "-q", "main"]);
    remote.launch_as_typed(&[], &[]);
    waited_for(&remote.place.join("server.log"), "taking work in");
    remote.stop();
    let mut screen = remote.config();
    screen.sets("Land work on branch", "release");
    screen.sets("Check GitHub every", "2s");
    screen.saves();
    screen.leaves("\x1b");

    remote.launch_as_typed(&[], &[]);
    let released = remote.lands("claude/one");
    assert_eq!(remote.at("refs/heads/release"), Some(released));
    let files = git(&remote.github, &["ls-tree", "--name-only", "release"]);
    assert!(!files.contains("mine.txt"), "{files}");

    // The clone knows a second remote, which another clone on this machine serves.
    let mut remote = Remote::new("sha1");
    git(
        &remote.place,
        &["clone", "-q", "--bare", "source", "second"],
    );
    git(&remote.place.join("second"), &["branch", "landing", "main"]);
    git(&remote.place, &["clone", "-q", "second", "other"]);
    let second = remote.place.join("second").display().to_string();
    git(&remote.server, &["remote", "add", "second", &second]);
    let other = remote.place.join("other");
    let mine = std::mem::replace(&mut remote.server, other);
    remote.launch_as_typed(&[], &[]);
    waited_for(&remote.place.join("server.log"), "taking work in");
    remote.server = mine;
    let mut screen = remote.config();
    remote.stop();
    // The branch nobody chose is the one a start would pick on the new remote.
    screen.sets("Git remote", "second");
    screen.saves();
    screen.waits_for("Land work on branch", "landing");
    // A background server lands there too, though its setup names the branch it found on the old remote.
    let folder = remote.server.display().to_string();
    let setup = ["--repo", &folder, "--branch", "main", "--in-background"];
    let log = remote.place.join("server.log");
    fs::remove_file(&log).unwrap();
    remote.launch_as_typed(&[], &setup);
    let said = waited_for(&log, "taking work in");
    assert!(said.contains("on landing"), "{said}");
    remote.stop();

    // What landed on one remote, and what its tests printed, never goes out to the other: also from the data of an older Landfall, which names no remote, and when the other takes the first one's name.
    git(&remote.github, &["branch", "landing", "main"]);
    let own = remote.server.join(".git/landfall");
    fs::remove_dir_all(&own).unwrap();
    let other = Path::new(&second);
    let agent = remote.place.join("agent-of-second");
    git(
        &remote.place,
        &["clone", "-q", "-b", "landing", &second, "agent-of-second"],
    );
    for older in [false, true] {
        remote.launch_as_typed(&[], &["--remote", "origin"]);
        let landed_there = remote.lands(&format!("claude/there-{older}"));
        let red = r#"{"check":"unit","printed":"broken there","landings":[]}"#
            .replace("[]", &format!("[\"{landed_there}\"]"));
        let told = remote.said("owner/report", RED, &red);
        assert!(matches!(told, Told::Reported { .. }), "{told:?}");
        remote.reds();
        remote.stop();
        if older {
            for kept in ["remote", "server.json", "server.data"] {
                let _ = fs::remove_file(own.join(kept));
            }
            git(&remote.server, &["remote", "rename", "origin", "first"]);
            git(&remote.server, &["remote", "rename", "second", "origin"]);
        }
        fs::remove_file(&log).unwrap();
        let named = if older { "origin" } else { "second" };
        remote.launch_as_typed(&[], &["--remote", named]);
        waited_for(&log, "taking work in");
        let branch = format!("claude/here-{older}");
        let file = format!("here-{older}.txt");
        git(&agent, &["fetch", "-q"]);
        git(&agent, &["switch", "-q", "-c", &branch, "origin/landing"]);
        change(&agent, &file, "here\n");
        git(
            &agent,
            &["commit", "-q", "--allow-empty", "-m", "landfall: hand in"],
        );
        git(&agent, &["push", "-q", "origin", &branch]);
        polled(&log, "the other remote's branch took the work", || {
            git(other, &["ls-tree", "--name-only", "landing"])
                .contains(&file)
                .then_some(())
        });
        remote.stop();
        let files = git(other, &["ls-tree", "--name-only", "landing"]);
        assert!(!files.contains("claude-there"), "{files}");
        let kept = git(other, &["log", "-p", "--all", "--format=%s"]);
        assert!(!kept.contains("broken there"), "{kept}");
    }
}

#[unlabeled(
    "Options::over decides this in landfall-server, a program, whose functions a test in tests/ cannot name"
)]
#[test]
fn land_158_s3_an_option_typed_at_start_takes_the_place_of_the_saved_one() {
    let mut remote = Remote::new("sha1");
    git(&remote.github, &["branch", "release", "main"]);
    // Started as the setup of a Landfall that saved nothing does it.
    let folder = remote.server.display().to_string();
    remote.launch_as_typed(
        &[],
        &[
            "--repo",
            &folder,
            "--branch",
            "release",
            "--check-github-every",
            "2s",
            "--in-background",
        ],
    );
    let landing = remote.lands("claude/setup");
    assert_eq!(remote.at("refs/heads/release"), Some(landing));
    remote.stop();

    // A branch that setup names only because the server found it is not taken for the owner's choice.
    let mut found = Remote::new("sha1");
    let folder = found.server.display().to_string();
    let setup = ["--repo", &folder, "--branch", "main", "--in-background"];
    found.launch_as_typed(&[], &setup);
    waited_for(&found.place.join("server.log"), "taking work in");
    found.stop();
    git(&found.github, &["branch", "landing", "main"]);
    found.launch_as_typed(&[], &[]);
    waited_for(&found.place.join("server.log"), "on landing");
    found.stop();

    // The setup of an older Landfall whose branch is gone is refused each time, and nothing of it is saved. One whose remote is out of reach is, so the screen can mend it.
    let mut gone = Remote::new("sha1");
    let folder = gone.server.display().to_string();
    let saved = gone.server.join(".git/landfall/server.json");
    let mut setup = ["--repo", &folder, "--branch", "gone", "--in-background"];
    gone.launch_as_typed(&[], &setup);
    assert!(!gone.serving.take().unwrap().wait().unwrap().success());
    assert!(!saved.exists());
    fs::rename(&gone.github, gone.place.join("away")).unwrap();
    setup[3] = "main";
    gone.launch_as_typed(&[], &setup);
    polled(
        &gone.place.join("server.log"),
        "the options were saved",
        || saved.exists().then_some(()),
    );
    gone.stop();
    // Until the server has asked the remote, the screen shows the branch it goes on landing on.
    fs::rename(gone.place.join("away"), &gone.github).unwrap();
    git(&gone.github, &["branch", "landing", "main"]);
    let shown = gone.config().shown();
    assert!(has(&shown, "Land work on branch", "main"), "{shown}");
    git(&gone.github, &["branch", "-D", "landing"]);
    // Once the remote answers, that setup's branch is still the one the server found.
    fs::remove_file(gone.place.join("server.log")).unwrap();
    for branch in ["main", "landing"] {
        gone.launch_as_typed(&[], &[]);
        waited_for(&gone.place.join("server.log"), &format!("on {branch}"));
        gone.stop();
        if branch == "main" {
            git(&gone.github, &["branch", "landing", "main"]);
        }
    }

    // A start that is refused changes nothing.
    let file = remote.place.join("a-file");
    fs::write(&file, "").unwrap();
    let file = file.join("data").display().to_string();
    for refused in [["--branch", "relase"], ["--data", &file]] {
        remote.launch_as_typed(&[], &refused);
        let ended = remote.serving.take().unwrap().wait().unwrap();
        assert!(!ended.success());
    }
    remote.launch_as_typed(&[], &[]);
    let landing = remote.lands("claude/plain");
    assert_eq!(remote.at("refs/heads/release"), Some(landing));
    remote.stop();

    remote.launch_as_typed(&[], &["--branch", "main"]);
    let landing = remote.lands("claude/one");
    assert_eq!(remote.at("refs/heads/main"), Some(landing));
    remote.stop();
    let shown = remote.config().shown();
    assert!(has(&shown, "Land work on branch", "main"), "{shown}");
    // What was not typed again stays as it was saved.
    assert!(has(&shown, "Check GitHub every", "2s"), "{shown}");
}

#[unlabeled(
    "toml_file::changed decides this in landfall-server, a program, whose functions a test in tests/ cannot name"
)]
#[test]
fn land_158_s4_only_the_changed_settings_of_landfall_toml_change() {
    let remote = Remote::new("sha1");
    remote.settings(Some(
        "# Ours.\n\n[after_landing]\n# Two at a time.\nrunners = 2 # for now\nhelpers = 3\n\n# The checks.\n[after_landing.checks]\nlint   =   'cargo clippy'\n\n# For agents.\n[checks]\ntest = \"cargo test\"\n",
    ));
    let mut screen = remote.config();
    screen.sets("Test runners", "4");
    screen.ticks("Fix broken tests");
    screen.saves();
    screen.leaves("\x1b");
    assert_eq!(
        remote.settings_now(),
        "# Ours.\n\n[after_landing]\n# Two at a time.\nrunners = 4 # for now\n\n# The checks.\n[after_landing.checks]\nlint   =   'cargo clippy'\n\n# For agents.\n[checks]\ntest = \"cargo test\""
    );
    let changed = ["diff", "--name-only", "main^", "main"];
    assert_eq!(git(&remote.github, &changed), "landfall.toml");

    // Saved with a new branch, a setting lands on that branch and not on the one that is left.
    git(&remote.github, &["branch", "release", "main"]);
    let main = remote.at("refs/heads/main");
    let mut screen = remote.config();
    screen.sets("Land work on branch", "release");
    screen.sets("Test runners", "5");
    screen.saves();
    screen.waits_for("Test runners", "5");
    let released = git(&remote.github, &["show", "release:landfall.toml"]);
    assert!(released.contains("runners = 5"), "{released}");
    assert_eq!(remote.at("refs/heads/main"), main);
    screen.sets("Land work on branch", "main");
    screen.saves();
    screen.leaves("\x1b");

    // A repository with no landfall.toml gets one that holds that setting alone.
    remote.settings(None);
    let mut screen = remote.config();
    screen.sets("Test runners", "4");
    screen.saves();
    assert_eq!(remote.settings_now(), "[after_landing]\nrunners = 4");
}

#[unlabeled(
    "Screen::land decides this in landfall-server, a program, whose functions a test in tests/ cannot name"
)]
#[test]
fn land_158_s5_what_somebody_else_changed_meanwhile_is_kept() {
    let remote = Remote::new("sha1");
    remote.settings(Some("[after_landing]\nrunners = 2\ntogether = 50\n"));
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut screen = remote.config_with(&path, &remote.place, &["config", "--repo", "server"]);
    screen.sets("Test runners", "4");
    remote.settings(Some(
        "# Theirs.\n[after_landing]\nrunners = 2\ntogether = 9\n",
    ));
    screen.saves();
    assert_eq!(
        remote.settings_now(),
        "# Theirs.\n[after_landing]\nrunners = 4\ntogether = 9"
    );
    screen.waits_for("Tests given to one command", "9");
}

#[unlabeled(
    "Screen::save_repository decides this in landfall-server, a program, whose functions a test in tests/ cannot name"
)]
#[test]
fn land_158_s6_a_change_that_cannot_land_stays_on_the_screen() {
    let remote = Remote::new("sha1");
    let main = remote.at("refs/heads/main");
    let mut screen = remote.config();
    screen.sets("Test runners", "4");

    // The remote cannot be reached.
    let away = remote.place.join("away");
    fs::rename(&remote.github, &away).unwrap();
    screen.saves();
    screen.waits_for("Test runners", "4");
    fs::rename(&away, &remote.github).unwrap();
    assert_eq!(remote.at("refs/heads/main"), main);

    // The remote refuses the change, and git's reason is shown.
    let refuses = remote.github.join("hooks/pre-receive");
    fs::create_dir_all(remote.github.join("hooks")).unwrap();
    tool(
        &refuses,
        "#!/bin/sh\necho 'main is protected' >&2\nexit 1\n",
    );
    screen.types("s");
    screen.waits_for("", "main is protected");
    screen.waits_for("Test runners", "4");
    assert_eq!(remote.at("refs/heads/main"), main);

    // What was typed is still there to save once the remote takes it.
    fs::remove_file(&refuses).unwrap();
    screen.types("s");
    screen.waits("lands", |_| remote.at("refs/heads/main") != main);
    assert!(remote.settings_now().contains("runners = 4"));
}

#[unlabeled(
    "Screen::allowed decides this in landfall-server, a program, whose functions a test in tests/ cannot name"
)]
#[test]
fn land_158_s7_a_value_that_is_not_allowed_is_not_taken() {
    let remote = Remote::new("sha1");
    let start = Command::new(SERVER)
        .args(["start", "--check-github-every", "5m"])
        .current_dir(&remote.server)
        .env("HOME", remote.home())
        .output()
        .unwrap();
    let sentence = String::from_utf8(start.stderr).unwrap();
    remote.settings(Some("[checks]\nlong = \"one\\ntwo\"\n"));
    let empties = remote.place.join("empties");
    tool(&empties, "#!/bin/sh\n: > \"$1\"\n");
    git(
        &remote.server,
        &["config", "core.editor", empties.to_str().unwrap()],
    );
    let mut screen = remote.config();
    // A command of several lines is changed in the owner's editor, which here leaves nothing of it.
    screen.choose("Checks agents run");
    screen.types("\r");
    screen.waits("shows the checks", |shown| shown.contains("Esc back"));
    screen.types("\r");
    screen.waits_for("", "A check needs a command");
    screen.types("\x1b");
    screen.waits("goes back", |shown| shown.contains("Esc leave"));
    screen.enters("Check GitHub every", "5m");
    screen.waits_for("", sentence.trim());
    screen.types("\x1b");
    screen.waits("goes back", |shown| {
        has(shown, "Check GitHub every", "10s") && shown.contains("Esc leave")
    });
    // Nothing was taken, so there is nothing to save, and Esc leaves at once.
    screen.leaves("\x1b");
    assert_eq!(remote.saved(), None);
}

#[unlabeled(
    "Screen::read decides this in landfall-server, a program, whose functions a test in tests/ cannot name"
)]
#[test]
fn land_158_s8_a_mistake_in_landfall_toml_leaves_the_server_s_half_working() {
    let remote = Remote::new("sha1");
    remote.settings(Some("[after_landing]\nrunners = 0\n"));
    let mut screen = remote.config();
    screen.waits_for("landfall.toml", "line 2");
    assert!(!screen.shown().contains("Test runners"));
    screen.sets("Check GitHub every", "3s");
    screen.saves();
    screen.leaves("\x1b");
    let kept = remote.saved().unwrap();
    assert_eq!(kept["check_github_every"], "3s", "{kept}");
}

#[cfg(target_os = "linux")]
#[unlabeled(
    "Screen::save_server decides this in landfall-server, a program, whose functions a test in tests/ cannot name"
)]
#[test]
fn land_158_s9_ticking_the_background_starts_the_server_there_and_unticking_stops_it() {
    let remote = Remote::new("sha1");
    let (pid, path) = remote.services();
    let _background = Background(pid.clone());
    let hold = remote.place.join("hold");
    let testing = remote.place.join("testing");
    let slow = format!(
        "echo $$ > '{}'\nwhile [ -e '{}' ]; do sleep 0.1; done\n",
        testing.display(),
        hold.display()
    );
    remote.with_tests(&[
        (
            "landfall.toml",
            "[after_landing.checks]\nslow = \"sh slow.sh\"\n",
        ),
        ("slow.sh", &slow),
    ]);
    remote.merge_agent("exit 1");
    fs::write(&hold, "").unwrap();
    let mut screen = remote.config_with(&path, &remote.server, &["config"]);
    screen.sets("Check GitHub every", "2s");
    screen.ticks("Keep running");
    screen.saves();
    assert!(pid.exists(), "{}", screen.shown());
    let landing = remote.lands("claude/one");
    assert_eq!(remote.at("refs/heads/main"), Some(landing));

    // The test it was running ends with it, also when the data folder changes in the same save.
    let test = waited_for(&testing, "\n");
    screen.sets("Data folder", "elsewhere");
    screen.ticks("Keep running");
    screen.types("s");
    screen.waits("stops the server", |_| !pid.exists());
    screen.waits("ends the test", |_| {
        let alive = Command::new("kill").args(["-0", test.trim()]).output();
        !alive.unwrap().status.success()
    });
}

#[unlabeled(
    "Screen::leaves decides this in landfall-server, a program, whose functions a test in tests/ cannot name"
)]
#[test]
fn land_158_s10_leaving_without_saving_changes_nothing() {
    let remote = Remote::new("sha1");
    let main = remote.at("refs/heads/main");
    let mut screen = remote.config();
    screen.sets("Check GitHub every", "3s");
    screen.sets("Test runners", "4");
    screen.types("\x1b");
    screen.waits("asks", |shown| shown.contains("Y or N"));
    screen.types("n");
    screen.waits("goes back", |shown| {
        has(shown, "Test runners", "4") && shown.contains("Esc leave")
    });
    screen.types("\x1b");
    screen.waits("asks", |shown| shown.contains("Y or N"));
    screen.leaves("y");
    assert_eq!(remote.saved(), None);
    assert_eq!(remote.at("refs/heads/main"), main);
}

#[unlabeled(
    "Screen::checks and Screen::save_server decide this in landfall-server, a program, whose functions a test in tests/ cannot name"
)]
#[test]
fn land_166_the_owner_lists_what_the_fixing_agent_may_run_on_the_screen() {
    let mut remote = Remote::new("sha1");
    let before = "[after_landing.checks]\nunit = \"true\"\n";
    remote.settings(Some(before));
    remote.start();
    waited_for(&remote.place.join("server.log"), "taking work in");
    let row = "The fixing agent may also run";
    let own = remote.server.join(".git/landfall/server.json");
    let kept = || {
        let kept = fs::read_to_string(&own).unwrap();
        serde_json::from_str::<serde_json::Value>(&kept).unwrap()["fixing_agent_may_run"].clone()
    };
    let mut screen = remote.config();
    screen.waits_for(row, "nothing more");

    // Two are added, one is mended, and one is taken back.
    screen.choose(row);
    screen.types("\r");
    for command in ["node site/build.mj", "make docs"] {
        screen.waits("lists the commands", |shown| shown.contains("A add"));
        screen.types("a");
        screen.waits("lets one be typed", |shown| shown.contains("Enter keep"));
        screen.types(&format!("{command}\r"));
        screen.waits("lists it", |shown| {
            shown.contains(command) && shown.contains("A add")
        });
    }
    screen.types("d");
    screen.waits("takes one back", |shown| !shown.contains("make docs"));
    screen.types("\r");
    screen.waits("lets it be mended", |shown| shown.contains("Enter keep"));
    screen.types("s\r");
    screen.waits("keeps it", |shown| shown.contains("A add"));
    screen.types("\x1b");
    screen.waits_for(row, "node site/build.mjs");
    assert_eq!(kept(), serde_json::json!([]));
    screen.saves();
    // The running server takes it once it is idle, and everyone's landfall.toml stays as it was.
    assert_eq!(kept(), serde_json::json!(["node site/build.mjs"]));
    waited_for(
        &remote.place.join("server.log"),
        "Landfall starts again with its new settings",
    );
    assert_eq!(remote.settings_now(), before.trim_end());
    screen.leaves("\x1b");
}

#[unlabeled(
    "config::terminal decides this in landfall-server, a program, whose functions a test in tests/ cannot name"
)]
#[test]
fn land_158_s11_with_no_terminal_nothing_is_shown_or_changed() {
    let remote = Remote::new("sha1");
    let out = Command::new(SERVER)
        .arg("config")
        .current_dir(&remote.server)
        .env("HOME", remote.home())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(!out.stderr.is_empty());
    assert!(out.stdout.is_empty());
    assert!(!remote.server.join(".git/landfall").exists());
}
