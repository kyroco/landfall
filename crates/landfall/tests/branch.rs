// An agent hands its work in on its own branch of the repository's remote and
// reads the server's answer there, with no server address (LAND-34, ADR-0024).
// A local bare repository stands in for GitHub, with a hook that lets an agent
// push only its own work branch, as a cloud session may. The test plays the
// server by writing the refs ADR-0024 lays out, so only the agent's side is
// under test, on real repositories in both formats.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use landfall_core::{CheckName, CheckRun, Input, ResultStore};
#[cfg(target_os = "linux")]
use landfall_results::SqliteResults;
use pluck_rust::{checks, unlabeled};

const LANDFALL: &str = env!("CARGO_BIN_EXE_landfall");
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
            "-c",
            "commit.gpgsign=false",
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
        "branch-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// The remote, and the agents' helpers started over it.
struct Remote {
    place: PathBuf,
    origin: PathBuf,
    helpers: Vec<Child>,
    /// Where the server is in `helpers`, so a test can stop it and start it again.
    server: Option<usize>,
    /// Where the helpers put the agents' folders.
    folders: PathBuf,
}

impl Remote {
    /// A bare repository in `format` on branch main, listing one check that
    /// reads a.txt, which refuses a push to any branch but an agent's own.
    fn new(format: &str) -> Self {
        Remote::with_checks(format, "[checks]\ngood = \"cat a.txt\"\n")
    }

    /// The same, with `checks` as its landfall.toml.
    fn with_checks(format: &str, checks: &str) -> Self {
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
        fs::write(source.join("landfall.toml"), checks).unwrap();
        fs::write(source.join("a.txt"), "first\n").unwrap();
        git(&source, &["add", "-A"]);
        git(&source, &["commit", "-q", "-m", "first"]);
        git(&place, &["clone", "-q", "--bare", "source", "origin"]);
        let origin = place.join("origin");
        // A stand-in claude that is not signed in, so no test reaches a real claude.
        let bin = place.join("bin");
        fs::create_dir_all(&bin).unwrap();
        tool(&bin.join("claude"), "#!/bin/sh\nexit 1\n");
        let hook = origin.join("hooks").join("pre-receive");
        fs::write(
            &hook,
            "#!/bin/sh\nwhile read old new ref; do case \"$ref\" in refs/heads/claude/*) ;; *) echo \"no right to push $ref\" >&2; exit 1;; esac; done\n",
        )
        .unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        Remote {
            folders: place.join("folders"),
            place,
            origin,
            helpers: vec![],
            server: None,
        }
    }

    /// A fresh clone on work branch `branch`, with its helper started in it.
    fn agent(&mut self, branch: &str, answer_wait: u64) -> Agent {
        let name = branch.replace('/', "-");
        git(&self.place, &["clone", "-q", "origin", &name]);
        let clone = self.place.join(&name);
        git(&clone, &["switch", "-q", "-c", branch]);
        let agent = Agent {
            socket: self.sockets().join(format!("{name}.sock")),
            mcp: false,
            clone,
            answer_wait,
            helper: self.helpers.len(),
        };
        let helper = self.helper(&agent);
        self.helpers.push(helper);
        agent
    }

    /// A short folder of this remote's own for its helpers' sockets, since a socket's path may hold about 100 characters on a Mac and the build folder's path can be longer than that.
    fn sockets(&self) -> PathBuf {
        let short = Path::new("/tmp").join(format!(
            "lf-{}",
            self.place.file_name().unwrap().to_string_lossy()
        ));
        fs::create_dir_all(&short).unwrap();
        short
    }

    /// Starts a helper for `agent` in its clone.
    fn helper(&self, agent: &Agent) -> Child {
        // The helper gets a PATH of its own, so a failed check is seen to give the helper's PATH and not the asker's.
        let path = format!("bin:{}", std::env::var("PATH").unwrap());
        let mut helper = Command::new(LANDFALL)
            .envs(kept_here(&self.place))
            .current_dir(&agent.clone)
            .env("PATH", path)
            .args([
                "helper",
                "--answer-wait",
                &agent.answer_wait.to_string(),
                "--folders",
            ])
            .arg(&self.folders)
            .arg("--socket")
            .arg(&agent.socket)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stderr = BufReader::new(helper.stderr.take().unwrap());
        let mut line = String::new();
        stderr.read_line(&mut line).unwrap();
        assert!(line.contains("serving"), "the helper did not start: {line}");
        // The helper keeps writing, so its output is read to the end on a thread of its own.
        std::thread::spawn(move || std::io::copy(&mut stderr, &mut std::io::sink()));
        helper
    }

    /// Stops the agent's helper the way a restart of its machine does, with no word to it.
    fn stop_helper(&mut self, agent: &Agent) {
        let helper = &mut self.helpers[agent.helper];
        helper.kill().unwrap();
        helper.wait().unwrap();
    }

    /// Starts a new helper for the agent, in the same clone, after `stop_helper`.
    fn start_helper(&mut self, agent: &Agent) {
        self.helpers[agent.helper] = self.helper(agent);
    }

    /// Starts the real server, in a clone of its own, taking work in through the remote.
    fn serve(&mut self) {
        // The server may push any ref, as on the owner's own machine.
        // A server started again in a new clone finds the hook already gone.
        let _ = fs::remove_file(self.origin.join("hooks").join("pre-receive"));
        git(&self.place, &["clone", "-q", "--bare", "origin", "server"]);
        let log = fs::File::create(self.place.join("server.log")).unwrap();
        // The stand-in claude comes first on the server's PATH, so a merge agent finds only the stand-in.
        let own = std::env::var_os("PATH").unwrap_or_default();
        let path = std::env::join_paths(
            std::iter::once(self.place.join("bin")).chain(std::env::split_paths(&own)),
        )
        .unwrap();
        // LAND-43 S5: started by its old name, serve, as a launch agent written by 0.2.2 starts it after a restart. It looks for work every 2 seconds, so no test waits longer than it must.
        let serving = Command::new(SERVER)
            .args(["serve", "--remote", "origin", "--check-github-every", "2s"])
            .current_dir(self.place.join("server"))
            // A home of its own, so the server's lock is not left in the home of whoever runs the tests.
            .env("HOME", self.place.join("home"))
            .envs(kept_here(&self.place))
            .env("PATH", &path)
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        self.server = Some(self.helpers.len());
        self.helpers.push(serving);
    }

    /// Stops the server `serve` started, so agents' hand-ins get no answer while it is down.
    fn stop_server(&mut self) {
        let server = &mut self.helpers[self.server.expect("no server was started")];
        server.kill().unwrap();
        server.wait().unwrap();
    }

    /// Stops the server and starts one in a new clone of the remote, as when the owner moves it to another machine.
    fn serve_from_new_clone(&mut self) {
        self.stop_server();
        fs::rename(self.place.join("server"), self.place.join("server-before")).unwrap();
        self.serve();
    }

    /// Starts the server again in its own folder, so the hand-ins left waiting get their answers.
    fn restart_server(&mut self) {
        let log = fs::OpenOptions::new()
            .append(true)
            .open(self.place.join("server.log"))
            .unwrap();
        let serving = Command::new(SERVER)
            .args(["serve", "--remote", "origin", "--check-github-every", "2s"])
            .current_dir(self.place.join("server"))
            .env("HOME", self.place.join("home"))
            .envs(kept_here(&self.place))
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        self.helpers[self.server.expect("no server was started")] = serving;
    }

    /// The same remote, for a thread that plays the server, which never clears the test's folder.
    #[cfg(target_os = "linux")]
    fn server(&self) -> std::mem::ManuallyDrop<Remote> {
        std::mem::ManuallyDrop::new(Remote {
            place: self.place.clone(),
            origin: self.origin.clone(),
            helpers: vec![],
            server: None,
            folders: self.folders.clone(),
        })
    }

    /// Plays the server: waits for a hand-in on `branch` other than `old`, and hands back its id.
    #[cfg(target_os = "linux")]
    fn next_hand_in(&self, branch: &str, old: Option<&str>) -> String {
        let started = Instant::now();
        loop {
            if let Some((hand_in, _, _)) = self.hand_in(branch)
                && Some(hand_in.as_str()) != old
            {
                return hand_in;
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "no hand-in came"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// The hand-in on `branch`: its id, the work it carries, and its JSON.
    fn hand_in(&self, branch: &str) -> Option<(String, String, serde_json::Value)> {
        let there = Command::new("git")
            .arg("-C")
            .arg(&self.origin)
            .args([
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ])
            .output()
            .unwrap();
        if !there.status.success() {
            return None;
        }
        let shown = git(
            &self.origin,
            &[
                "show",
                "-s",
                "--format=%H%x00%P%x00%s%x00%b",
                &format!("refs/heads/{branch}"),
            ],
        );
        let parts: Vec<&str> = shown.splitn(4, '\0').collect();
        (parts[2] == "landfall: hand in").then(|| {
            (
                parts[0].into(),
                parts[1].into(),
                serde_json::from_str(parts[3]).unwrap(),
            )
        })
    }

    /// Plays the server: lands the hand-in on `branch` as a merge onto main,
    /// keeps the results it reports, and answers that it landed.
    #[cfg(target_os = "linux")]
    fn land(&self, branch: &str) -> String {
        let (hand_in, work, reported) = self.hand_in(branch).expect("a hand-in");
        let main = git(&self.origin, &["rev-parse", "main"]);
        let merged = git(
            &self.origin,
            &[
                "commit-tree",
                &format!("{work}^{{tree}}"),
                "-p",
                &main,
                "-p",
                &work,
                "-m",
                "Land",
            ],
        );
        git(
            &self.origin,
            &["update-ref", "refs/heads/main", &merged, &main],
        );
        self.keep(&reported);
        self.answer(
            branch,
            &hand_in,
            &format!(r#"{{"answer":{{"answer":"landed","commit":"{merged}"}},"news":[]}}"#),
        );
        merged
    }

    /// Plays the server: keeps the reported results in one file on refs/landfall/results.
    #[cfg(target_os = "linux")]
    fn keep(&self, reported: &serde_json::Value) {
        let file = self.place.join("results.sqlite");
        let _ = fs::remove_file(&file);
        {
            let store = SqliteResults::open(&file).unwrap();
            for run in reported["results"].as_array().unwrap() {
                let inputs = run["inputs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|input| Input {
                        path: input[0].as_str().unwrap().into(),
                        content: input[1].as_str().map(str::to_string),
                        looked: input[2].as_bool().unwrap(),
                    })
                    .collect();
                let run_of = CheckRun {
                    passed: run["passed"].as_bool().unwrap(),
                    inputs,
                    printed_last: run["printed_last"].as_str().unwrap().into(),
                };
                store
                    .keep(&CheckName(run["check"].as_str().unwrap().into()), &run_of)
                    .unwrap();
            }
        }
        let blob = git(&self.origin, &["hash-object", "-w", file.to_str().unwrap()]);
        let listing = self.place.join("listing");
        fs::write(&listing, format!("100644 blob {blob}\tresults.sqlite\n")).unwrap();
        let tree = Command::new("git")
            .arg("-C")
            .arg(&self.origin)
            .arg("mktree")
            .stdin(fs::File::open(&listing).unwrap())
            .output()
            .unwrap();
        let tree = String::from_utf8(tree.stdout).unwrap().trim().to_string();
        let kept = git(&self.origin, &["commit-tree", &tree, "-m", "results"]);
        git(
            &self.origin,
            &["update-ref", "refs/landfall/results", &kept],
        );
    }

    /// Plays the server: answers `hand_in` on `branch` with `said`, as JSON.
    #[cfg(target_os = "linux")]
    fn answer(&self, branch: &str, hand_in: &str, said: &str) {
        let answer = git(
            &self.origin,
            &[
                "commit-tree",
                &format!("{hand_in}^{{tree}}"),
                "-p",
                hand_in,
                "-m",
                "landfall: answer",
                "-m",
                said,
            ],
        );
        git(
            &self.origin,
            &[
                "update-ref",
                &format!("refs/landfall/answers/{branch}"),
                &answer,
            ],
        );
    }

    /// Makes the stand-in claude signed in, so a merge agent runs `on_print` on its first message and then reads until the server closes its input, as the server keeps it open for later clashes.
    fn merge_agent(&self, on_print: &str) {
        tool(
            &self.place.join("bin/claude"),
            &format!(
                "#!/bin/sh\n\
                 case \"$1\" in\n\
                 auth) exit 0 ;;\n\
                 esac\n\
                 read -r first\n\
                 {on_print}\n\
                 cat > /dev/null\n"
            ),
        );
    }

    /// Plays another agent's landing: main moves with `file` holding `text`.
    #[cfg(target_os = "linux")]
    fn others_land(&self, file: &str, text: &str) {
        self.others_land_many(&[file.to_string()], text);
    }

    /// Plays another agent's landing that writes `text` into every file of `files`.
    #[cfg(target_os = "linux")]
    fn others_land_many(&self, files: &[String], text: &str) {
        let other = self.place.join("other");
        let _ = fs::remove_dir_all(&other);
        git(&self.place, &["clone", "-q", "origin", "other"]);
        for file in files {
            fs::create_dir_all(other.join(file).parent().unwrap()).unwrap();
            fs::write(other.join(file), text).unwrap();
        }
        git(&other, &["add", "-A"]);
        git(&other, &["commit", "-q", "-m", "many"]);
        git(
            &self.origin,
            &["fetch", "-q", other.to_str().unwrap(), "+main:main"],
        );
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        for helper in &mut self.helpers {
            let _ = helper.kill();
            let _ = helper.wait();
        }
        let _ = fs::remove_dir_all(self.sockets());
        // A helper stopped this way leaves its folders mounted, so they are let go here.
        let mounts = fs::read_to_string("/proc/mounts").unwrap_or_default();
        for point in mounts.lines().filter_map(|line| line.split(' ').nth(1)) {
            // The list writes a space in a path as \040.
            let point = &point.replace("\\040", " ");
            // Whole path parts are compared, so test 1's folder never takes test 10's mounts down with it.
            if Path::new(point).starts_with(&self.place) {
                let _ = Command::new("umount").args(["-l", point]).status();
                let _ = Command::new("fusermount3")
                    .args(["-u", "-z", point])
                    .status();
            }
        }
        let _ = fs::remove_dir_all(&self.place);
    }
}

/// An agent asking its helper, through the command line or, with `mcp`, as
/// an MCP client asks `landfall mcp`.
struct Agent {
    socket: PathBuf,
    mcp: bool,
    clone: PathBuf,
    answer_wait: u64,
    /// Where its helper is in the remote's list of programs to stop.
    helper: usize,
}

/// What a command printed, on either stream, and how it ended.
struct Said {
    text: String,
    code: i32,
}

impl Agent {
    fn command(&self, request: &str) -> Command {
        let mut command = Command::new(LANDFALL);
        command.arg(request).arg("--socket").arg(&self.socket);
        command
    }

    #[cfg(target_os = "linux")]
    fn by_mcp(self) -> Self {
        Agent { mcp: true, ..self }
    }

    fn ask(&self, request: &str) -> Said {
        if self.mcp {
            let tool = match request {
                "start" => "start_work",
                "check" => "run_check",
                "done" => "done",
                "state" => "state",
                "wait" => "wait_for_news",
                _ => panic!("no tool for {request}"),
            };
            let result = self.mcp(
                "tools/call",
                serde_json::json!({"name": tool, "arguments": {}}),
            );
            let content = &result["content"];
            assert_eq!(content.as_array().unwrap().len(), 1, "{result}");
            assert_eq!(content[0]["type"], "text", "{result}");
            return Said {
                text: content[0]["text"].as_str().unwrap().to_string(),
                code: i32::from(result["isError"].as_bool().unwrap()),
            };
        }
        let out = self.command(request).output().unwrap();
        Said {
            text: format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
            code: out.status.code().unwrap(),
        }
    }

    /// Asks on the command line with one word after the request, as `landfall claim 1` takes its red number, naming the helper's socket as --socket=<path>, which LAND-110 says is the same flag.
    fn ask_with(&self, request: &str, arg: &str) -> Said {
        let socket = format!("--socket={}", self.socket.display());
        self.ask_args(&[request, arg, &socket])
    }

    /// The same with the word after the flag, as `landfall check --socket <path> <name>`, the way the README has agents sharing a machine add --socket to every command (LAND-142).
    fn ask_after_socket(&self, request: &str, arg: &str) -> Said {
        let socket = self.socket.display().to_string();
        self.ask_args(&[request, "--socket", &socket, arg])
    }

    fn ask_args(&self, args: &[&str]) -> Said {
        let out = Command::new(LANDFALL).args(args).output().unwrap();
        Said {
            text: format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
            code: out.status.code().unwrap(),
        }
    }

    /// Starts `landfall mcp`, opens an MCP session as a client does, sends one
    /// request, and hands back its result.
    fn mcp(&self, method: &str, params: serde_json::Value) -> serde_json::Value {
        let mut mcp = self
            .command("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut to = mcp.stdin.take().unwrap();
        let mut from = BufReader::new(mcp.stdout.take().unwrap());
        let mut send = |message: serde_json::Value| writeln!(to, "{message}").unwrap();
        send(
            serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"}}}),
        );
        let mut line = String::new();
        from.read_line(&mut line).unwrap();
        let hello: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(hello["result"]["protocolVersion"], "2025-11-25", "{hello}");
        // LAND-103: an agent's client is told the version that `landfall --version` prints.
        assert_eq!(
            hello["result"]["serverInfo"]["version"],
            env!("CARGO_PKG_VERSION"),
            "{hello}"
        );
        assert!(
            hello["result"]["capabilities"]["tools"].is_object(),
            "{hello}"
        );
        send(serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        send(serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": method, "params": params}));
        line.clear();
        from.read_line(&mut line).unwrap();
        drop(to);
        assert!(mcp.wait().unwrap().success());
        let answer: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(answer["id"], 2, "{answer}");
        answer["result"].clone()
    }

    fn start(&self) -> PathBuf {
        let said = self.ask("start");
        assert_eq!(said.code, 0, "{}", said.text);
        let folder = said
            .text
            .strip_prefix("Your folder is ")
            .and_then(|rest| rest.split(". It holds").next())
            .unwrap_or_else(|| panic!("start named no folder: {}", said.text));
        PathBuf::from(folder)
    }
}

/// Writes the shell script `text` at `at`, ready to run.
fn tool(at: &Path, text: &str) {
    fs::write(at, text).unwrap();
    fs::set_permissions(at, fs::Permissions::from_mode(0o755)).unwrap();
}

fn commit(folder: &Path, file: &str, text: &str) {
    fs::write(folder.join(file), text).unwrap();
    git(folder, &["add", "-A"]);
    git(folder, &["commit", "-q", "-m", file]);
}

// It runs checks through the helper, which only Linux does (ADR-0038).
/// LAND-112: drops the commits of the folder start gives back the way start says, and gives the folder the next start makes.
fn drop_as_start_says(agent: &Agent) -> PathBuf {
    let kept = agent.ask("start");
    assert_eq!(kept.code, 0, "{}", kept.text);
    let after = |words: &str| {
        kept.text
            .split(words)
            .nth(1)
            .and_then(|rest| rest.split([' ', ',']).next())
            .unwrap_or_else(|| panic!("no {words:?}: {}", kept.text))
            .trim_end_matches('.')
            .to_string()
    };
    let folder = PathBuf::from(after("Your folder is "));
    git(
        &folder,
        &["fetch", "-q", "origin", &after("git fetch origin ")],
    );
    git(
        &folder,
        &["reset", "-q", "--hard", &after("git reset --hard ")],
    );
    agent.start()
}

#[cfg(target_os = "linux")]
fn hand_in_and_hear_back(format: &str) {
    // Two checks read a.txt and café.txt, so a landing that changes café.txt concerns both; only again lists the top folder.
    // LAND-143: git writes a name such as café.txt in quotes with codes in it unless told not to.
    let mut remote = Remote::with_checks(
        format,
        "[checks]\nagain = \"cat a.txt café.txt; ls\"\ngood = \"cat a.txt café.txt\"\n",
    );
    remote.others_land("café.txt", "first\n");

    // LAND-34 S4: with no server running, done says so and the work waits, handed in, on the agent's branch.
    // Only this agent's helper waits just 2 seconds for an answer, since no server will give one.
    let z = remote.agent("claude/agent-z", 2);
    let folder = z.start();
    // LAND-47 S4: a check whose command fails gives the PATH and locale the helper ran it with.
    fs::write(
        folder.join("landfall.toml"),
        "[checks]\nbroken = \"cat missing.txt\"\n",
    )
    .unwrap();
    let named = |name: &str| {
        std::env::var(name).map_or_else(
            |_| format!("{name} is not set"),
            |value| format!("{name}={value}"),
        )
    };
    let said = z.ask("check");
    assert_eq!(said.code, 1, "{}", said.text);
    assert!(
        said.text.contains("failed broken (ran)")
            && said.text.contains(&format!(
                "This check ran with the helper's PATH=bin:{}, {}, {}.\n",
                std::env::var("PATH").unwrap(),
                named("LANG"),
                named("LC_ALL")
            )),
        "{}",
        said.text
    );
    git(&folder, &["checkout", "landfall.toml"]);
    // LAND-47 S1: each check says it ran, and the last line gives the totals.
    let said = z.ask("check");
    assert!(
        said.text
            .contains("passed again (ran)\npassed good (ran)\n"),
        "{}",
        said.text
    );
    assert!(
        said.text.ends_with("s.\n") && said.text.contains("\n2 checks: 0 kept, 2 ran, in "),
        "{}",
        said.text
    );
    commit(&folder, "z.txt", "from z\n");
    // LAND-47 S1: a new file changes only what again lists, so good is kept and again runs.
    let said = z.ask("check");
    assert!(
        said.text
            .contains("passed again (ran)\npassed good (kept result, nothing ran)\n")
            && said.text.ends_with("s.\n")
            && said.text.contains("\n2 checks: 1 kept, 1 ran, in "),
        "{}",
        said.text
    );
    let said = z.ask("done");
    assert_eq!(said.code, 2, "{}", said.text);
    assert!(
        said.text
            .contains("No Landfall server answered within 2 seconds")
            && said.text.contains("safe on branch claude/agent-z"),
        "{}",
        said.text
    );

    // LAND-34 S1: the work and the new results are on the agent's branch alone, and done gives the server's answer.
    let (_, work, reported) = remote
        .hand_in("claude/agent-z")
        .expect("a hand-in on the agent's branch");
    assert_eq!(work, git(&folder, &["rev-parse", "HEAD"]));
    let good = reported["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|run| run["check"] == "good")
        .unwrap_or_else(|| panic!("no run of good: {reported}"));
    assert!(good["inputs"].to_string().contains("a.txt"), "{reported}");
    // LAND-34 S1: done hands the work in and gives the server's answer, here that it landed.
    let a = remote.agent("claude/agent-a", 120);
    let folder = a.start();
    commit(&folder, "b.txt", "from a\n");
    // The results of the agent's own check go with its hand-in, and LAND-34 S2 below reads them.
    let said = a.ask("check");
    assert_eq!(said.code, 0, "{}", said.text);
    // LAND-47 S2: state, asked in another shell while the hand-in is in flight, says so.
    let state = |socket: &Path| {
        let out = Command::new(LANDFALL)
            .arg("state")
            .arg("--socket")
            .arg(socket)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let socket = a.socket.clone();
    let landing = {
        let server = remote.server();
        std::thread::spawn(move || {
            server.next_hand_in("claude/agent-a", None);
            let in_flight = state(&socket);
            assert!(
                in_flight.contains("Your hand-in is in flight;"),
                "{in_flight}"
            );
            server.land("claude/agent-a")
        })
    };
    let said = a.ask("done");
    let merged = landing.join().unwrap();
    assert_eq!(said.code, 0, "{}", said.text);
    // LAND-47 S2: done says the hand-in, then the landing.
    let steps = [
        "Handed in on your branch;".to_string(),
        format!("Landed: your work is on the shared branch as commit {merged}."),
    ];
    let at: Vec<Option<usize>> = steps
        .iter()
        .map(|step| said.text.find(step.as_str()))
        .collect();
    assert!(
        at.iter().all(Option::is_some) && at.is_sorted(),
        "{}",
        said.text
    );
    assert_eq!(git(&remote.origin, &["show", "main:b.txt"]), "from a");
    // After the landing, a wait answers at once with it.
    let asked = Instant::now();
    let said = a.ask("wait");
    assert!(
        said.text
            .contains(&format!("News: your work landed as commit {merged}."))
            && asked.elapsed() < Duration::from_secs(10),
        "{}",
        said.text
    );
    // LAND-112: the folder stays after the landing; its next work clashes, and dropping it the way start says gives the newest shared branch.
    // LAND-146: the answer carries clash news as a server before ADR-0069 wrote it, and the helper still reads it.
    commit(&folder, "b.txt", "again from a\n");
    assert_eq!(a.start(), folder);
    let old = remote.hand_in("claude/agent-a").map(|(id, _, _)| id);
    let answering = {
        let server = remote.server();
        std::thread::spawn(move || {
            let hand_in = server.next_hand_in("claude/agent-a", old.as_deref());
            server.answer(
                "claude/agent-a",
                &hand_in,
                r#"{"answer":{"answer":"clash","files":["b.txt"],"with":["claude/agent-z"]},"news":[{"news":"clash","files":["a.txt"],"with":["claude/agent-y"]}]}"#,
            );
        })
    };
    let said = a.ask("done");
    answering.join().unwrap();
    assert_eq!(said.code, 1, "{}", said.text);
    assert!(said.text.contains("Not landed:"), "{}", said.text);
    let fresh = drop_as_start_says(&a);
    assert_eq!(
        git(&fresh, &["rev-parse", "HEAD"]),
        git(&remote.origin, &["rev-parse", "main"])
    );

    // LAND-34 S2: another agent's check whose exact files already passed is answered from the kept results.
    // This agent asks through `landfall mcp`, which offers the same requests as tools.
    let b = remote.agent("claude/agent-b", 20).by_mcp();
    let listed = b.mcp("tools/list", serde_json::json!({}));
    let names: Vec<&str> = listed["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["start_work", "run_check", "done", "state", "wait_for_news"]
    );
    let folder = b.start();
    assert_eq!(
        fs::read_to_string(folder.join("b.txt")).unwrap(),
        "from a\n"
    );
    let said = b.ask("check");
    assert!(
        said.text
            .contains("passed again (kept result, nothing ran)\npassed good (kept result, nothing ran)\n2 checks: 2 kept, 0 ran"),
        "{}",
        said.text
    );

    // LAND-34 S3: a landing that changes a file the agent's check read is heard within 10 seconds.
    let waiting = b.command("wait").stdout(Stdio::piped()).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let landed = Instant::now();
    remote.others_land("café.txt", "third\n");
    let out = waiting.wait_with_output().unwrap();
    let heard = landed.elapsed();
    let news = String::from_utf8_lossy(&out.stdout);
    // LAND-47 S3: one line names the move and both checks that read the changed file.
    assert_eq!(news.lines().count(), 1, "{news}");
    assert!(
        news.contains("which changed café.txt, read by checks again, good;"),
        "{news}"
    );
    assert!(
        heard < Duration::from_secs(10),
        "heard after {heard:?}: {news}"
    );

    // LAND-34 S1: an answer that comes while done waits is given, here a clash with its files.
    commit(&folder, "c.txt", "from b\n");
    let answering = {
        let server = remote.server();
        std::thread::spawn(move || {
            let hand_in = server.next_hand_in("claude/agent-b", None);
            server.answer(
                "claude/agent-b",
                &hand_in,
                r#"{"answer":{"answer":"clash","files":["c.txt"],"with":["claude/agent-a"]},"news":[]}"#,
            );
        })
    };
    let said = b.ask("done");
    answering.join().unwrap();
    assert_eq!(said.code, 1, "{}", said.text);
    assert!(
        said.text.contains("Not landed") && said.text.contains("c.txt"),
        "{}",
        said.text
    );
}

#[unlabeled(
    "OnBranch::done, with OnBranch::check, and for LAND-143 Remote::changed, decide this in the helper, and the test kills it, so Pluck cannot count it"
)]
#[test]
#[cfg(target_os = "linux")]
fn an_agent_hands_in_and_hears_back_through_its_branch_sha1() {
    hand_in_and_hear_back("sha1");
}

#[unlabeled(
    "OnBranch::done, with OnBranch::check, and for LAND-143 Remote::changed, decide this in the helper, and the test kills it, so Pluck cannot count it"
)]
#[test]
#[cfg(target_os = "linux")]
fn an_agent_hands_in_and_hears_back_through_its_branch_sha256() {
    hand_in_and_hear_back("sha256");
}

// It runs checks through the helper, which only Linux does (ADR-0038).
#[cfg(target_os = "linux")]
fn open_work_after_a_helper_restart(format: &str) {
    let mut remote = Remote::new(format);
    let base = git(&remote.origin, &["rev-parse", "main"]);
    // LAND-136: the folders' path holds a space and goes through a link, which the machine's list of mounts writes otherwise.
    let real = remote.place.join("real folders");
    fs::create_dir_all(&real).unwrap();
    std::os::unix::fs::symlink(&real, remote.place.join("via link")).unwrap();
    remote.folders = remote.place.join("via link");

    // LAND-46 S1: the helper stops with commits not handed in, and a new helper takes them up as the open work.
    let a = remote.agent("claude/agent-a", 120);
    let folder = a.start();
    commit(&folder, "b.txt", "from a\n");
    let work = git(&folder, &["rev-parse", "HEAD"]);
    // LAND-137: a folder an older helper gave has another origin, and a new helper taking it up points it at the remote.
    git(
        &folder,
        &["remote", "set-url", "origin", "an-older-helper-s-copy"],
    );
    // LAND-145: a check run before the stop is not handed in, so the new helper runs it again and hands it in.
    assert!(a.ask("check").text.contains("passed good (ran)\n"));
    remote.stop_helper(&a);
    remote.start_helper(&a);
    // LAND-136: a folder the new helper cannot serve again is refused, never taken to hold nothing to lose.
    let unmounted = Command::new("umount").arg("-l").arg(&folder).status();
    assert!(unmounted.unwrap().success());
    fs::remove_dir(&folder).unwrap();
    fs::write(&folder, "").unwrap();
    let said = a.ask("start");
    assert_ne!(said.code, 0, "{}", said.text);
    fs::remove_file(&folder).unwrap();
    assert_eq!(a.start(), folder);
    assert_eq!(git(&folder, &["rev-parse", "HEAD"]), work);
    let remote_url = git(&a.clone, &["remote", "get-url", "origin"]);
    assert_eq!(git(&folder, &["remote", "get-url", "origin"]), remote_url);
    let said = a.ask("state");
    assert_eq!(said.code, 0, "{}", said.text);
    assert!(
        said.text.contains(&format!(
            "Your work started from commit {base}, and nothing has landed since."
        )),
        "{}",
        said.text
    );
    let said = a.ask("check");
    assert!(said.text.contains("passed good (ran)\n"), "{}", said.text);
    let landing = {
        let server = remote.server();
        std::thread::spawn(move || {
            server.next_hand_in("claude/agent-a", None);
            server.land("claude/agent-a")
        })
    };
    let said = a.ask("done");
    let merged = landing.join().unwrap();
    assert_eq!(said.code, 0, "{}", said.text);
    assert!(
        said.text.contains(&format!("as commit {merged}")),
        "{}",
        said.text
    );
    assert_eq!(git(&remote.origin, &["show", "main:b.txt"]), "from a");
    // New commits after a landing are open work started from the landing, which is on the shared branch.
    commit(&folder, "d.txt", "more from a\n");
    assert_eq!(a.start(), folder);
    let said = a.ask("state");
    assert!(
        said.text.contains(&format!(
            "Your work started from commit {merged}, and nothing has landed since."
        )),
        "{}",
        said.text
    );
    // LAND-136: the note of the folder is cut short, as a crash in its write leaves it, and a new helper still finds the folder and where its work started.
    let note = remote.folders.join(".given-claude-agent-a");
    let cut = |note: &Path| {
        let kept = fs::read_to_string(note).unwrap();
        fs::write(note, &kept[..10]).unwrap();
    };
    let more = git(&folder, &["rev-parse", "HEAD"]);
    remote.stop_helper(&a);
    cut(&note);
    remote.start_helper(&a);
    assert_eq!(a.start(), folder);
    assert_eq!(git(&folder, &["rev-parse", "HEAD"]), more);
    let said = a.ask("state");
    assert!(
        // Its history meets the shared branch at its own landed commit.
        said.text
            .contains(&format!("Your work started from commit {work}")),
        "{}",
        said.text
    );
    // LAND-136: work the server holds to land later is handed in, so with the note cut again the next start gives a fresh folder.
    let old = remote.hand_in("claude/agent-a").map(|(id, _, _)| id);
    let queued = {
        let server = remote.server();
        std::thread::spawn(move || {
            let hand_in = server.next_hand_in("claude/agent-a", old.as_deref());
            server.answer(
                "claude/agent-a",
                &hand_in,
                r#"{"answer":{"answer":"queued"},"news":[]}"#,
            );
        })
    };
    let said = a.ask("done");
    queued.join().unwrap();
    assert!(said.text.contains("Waiting:"), "{}", said.text);
    remote.stop_helper(&a);
    cut(&note);
    remote.start_helper(&a);
    let said = a.ask("start");
    assert!(
        said.text.contains("It holds the newest shared branch."),
        "{}",
        said.text
    );
    // LAND-136: with the note cut, a folder whose history shares nothing with the shared branch is still given back with its commits.
    let folder = a.start();
    git(&folder, &["checkout", "-q", "--orphan", "alone"]);
    commit(&folder, "e.txt", "alone\n");
    let alone = git(&folder, &["rev-parse", "HEAD"]);
    remote.stop_helper(&a);
    cut(&note);
    remote.start_helper(&a);
    assert_eq!(a.start(), folder);
    assert_eq!(git(&folder, &["rev-parse", "HEAD"]), alone);

    // LAND-46 S2: the shared branch moves while the helper is down, and the commits are kept and land on top of it.
    let base = git(&remote.origin, &["rev-parse", "main"]);
    let b = remote.agent("claude/agent-b", 120);
    let folder = b.start();
    commit(&folder, "c.txt", "from b\n");
    let work = git(&folder, &["rev-parse", "HEAD"]);
    // An agent may take origin out of its folder, which Landfall does not need, so the new helper still takes the folder up (LAND-137).
    git(&folder, &["remote", "remove", "origin"]);
    remote.stop_helper(&b);
    remote.others_land("a.txt", "second\n");
    // The real server lands b's work on top of that landing.
    remote.serve();
    remote.start_helper(&b);
    assert_eq!(b.start(), folder);
    assert_eq!(git(&folder, &["rev-parse", "HEAD"]), work);
    let said = b.ask("state");
    assert!(
        said.text.contains(&format!(
            "Your work started from commit {base}, and 1 landing came since."
        )),
        "{}",
        said.text
    );
    let said = b.ask("done");
    assert_eq!(said.code, 0, "{}", said.text);
    assert_eq!(git(&remote.origin, &["show", "main:a.txt"]), "second");
    assert_eq!(git(&remote.origin, &["show", "main:c.txt"]), "from b");
}

#[unlabeled(
    "OnBranch::take_up, with OnBranch::not_handed_in, OnBranch::found and the Linux folders' mounted_at, decides this in the helper, and the test kills it, so Pluck cannot count it"
)]
#[test]
#[cfg(target_os = "linux")]
fn open_work_is_kept_after_a_helper_restart_sha1() {
    open_work_after_a_helper_restart("sha1");
}

fn ten_agents_at_once(format: &str) {
    // LAND-50 S4: the one check fails on every agent's work, and no agent runs it.
    let mut remote = Remote::with_checks(format, "[checks]\nbroken = \"cat missing.txt\"\n");
    // The remote keeps a log of each branch's moves, so each agent's hand-ins can be counted.
    git(
        &remote.origin,
        &["config", "core.logAllRefUpdates", "always"],
    );
    let start = git(&remote.origin, &["rev-parse", "main"]);
    // Six agents add files of their own; two pairs each add the same file with different lines.
    let files = [
        "f0.txt", "f1.txt", "f2.txt", "f3.txt", "f4.txt", "f5.txt", "x.txt", "x.txt", "y.txt",
        "y.txt",
    ];
    // Each agent's work is noted before it lands, since a Mac takes the folder away after (LAND-69).
    let agents: Vec<(Agent, &str, String, String)> = files
        .iter()
        .enumerate()
        .map(|(i, file)| {
            let branch = format!("claude/agent-{i}");
            let agent = remote.agent(&branch, 120);
            let folder = agent.start();
            commit(&folder, file, &format!("from agent {i}\n"));
            let work = git(&folder, &["rev-parse", "HEAD"]);
            (agent, *file, work, branch)
        })
        .collect();

    // LAND-34 S7: ten agents hand in within the same few seconds.
    // LAND-50 S3: every hand-in is on its way before the server first looks, so the shared branch moves under all but the first it lands.
    let answers: Vec<Said> = std::thread::scope(|threads| {
        let asking: Vec<_> = agents
            .iter()
            .map(|(agent, ..)| threads.spawn(|| agent.ask("done")))
            .collect();
        // Each branch is pushed once, by its hand-in, and is looked for as a file: on a Mac a git started here could share its output pipe with a done starting at the same moment, and wait for it to end.
        let started = Instant::now();
        while !agents
            .iter()
            .all(|(_, _, _, branch)| remote.origin.join("refs/heads").join(branch).exists())
        {
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "no hand-in came"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        remote.serve();
        asking
            .into_iter()
            .map(|asked| asked.join().unwrap())
            .collect()
    });
    let log = || fs::read_to_string(remote.place.join("server.log")).unwrap_or_default();
    let mut landed = 0;
    let mut clashed = vec![];
    for (said, (agent, file, work, branch)) in answers.iter().zip(&agents) {
        let work = work.clone();
        // LAND-50 S1, S2, S3: each agent handed in exactly once, and the helper merged nothing into its folder.
        let pushes = git(
            &remote.origin,
            &[
                "reflog",
                "show",
                "--format=%H",
                &format!("refs/heads/{branch}"),
            ],
        );
        assert_eq!(pushes.lines().count(), 1, "{branch}: {pushes}");
        let (_, handed, reported) = remote.hand_in(branch).expect("a hand-in");
        assert_eq!(handed, work, "{branch}");
        // LAND-50 S4: done ran no check, so the hand-in reports none.
        assert_eq!(reported["results"], serde_json::json!([]), "{reported}");
        if said.text.contains("Landed:") {
            landed += 1;
            // LAND-50 S1: it ends as a success with the landing commit, which is on the shared branch and holds the work.
            assert_eq!(said.code, 0, "{}", said.text);
            let commit = said
                .text
                .split("as commit ")
                .nth(1)
                .and_then(|rest| rest.split('.').next())
                .unwrap_or_else(|| panic!("no landing commit: {}", said.text));
            git(
                &remote.origin,
                &["merge-base", "--is-ancestor", commit, "main"],
            );
            assert_eq!(
                git(&remote.origin, &["rev-parse", &format!("{commit}^2")]),
                work
            );
        } else {
            // LAND-50 S2: a text clash is told once, naming the file, and the work is not landed.
            assert!(
                file.starts_with('x') || file.starts_with('y'),
                "agent of {file}: {}{}",
                said.text,
                log()
            );
            assert!(
                said.text.contains("Not landed") && said.text.contains(file),
                "{}",
                said.text
            );
            clashed.push(agent);
        }
    }
    assert_eq!(landed, 8, "{}", log());
    // LAND-112: a clashing agent drops its commits the way start says, and its next start gives the newest shared branch.
    for agent in clashed {
        let fresh = drop_as_start_says(agent);
        assert_eq!(
            git(&fresh, &["rev-parse", "HEAD"]),
            git(&remote.origin, &["rev-parse", "main"])
        );
    }
    // Each landing moved the shared branch once, and it holds every landed file.
    let landings = git(
        &remote.origin,
        &[
            "rev-list",
            "--first-parent",
            "--count",
            &format!("{start}..main"),
        ],
    );
    assert_eq!(landings, "8", "{}", log());
    for file in [
        "f0.txt", "f1.txt", "f2.txt", "f3.txt", "f4.txt", "f5.txt", "x.txt", "y.txt",
    ] {
        git(&remote.origin, &["cat-file", "-e", &format!("main:{file}")]);
    }
}

#[unlabeled(
    "RemoteDoor::round, with Flow::bring_in, decides this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn ten_agents_hand_in_at_once_sha1() {
    ten_agents_at_once("sha1");
}

#[unlabeled(
    "RemoteDoor::round, with Flow::bring_in, decides this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn ten_agents_hand_in_at_once_sha256() {
    ten_agents_at_once("sha256");
}

// It runs checks through the helper, which only Linux does (ADR-0038).
#[cfg(target_os = "linux")]
fn big_hand_in_and_answer(format: &str) {
    // 1,500 files with long names, so a check that reads them all reports far more than 128 KiB.
    let mut remote = Remote::with_checks(format, "[checks]\nmany = \"cat big/* >/dev/null\"\n");
    let names: Vec<String> = (0..1500)
        .map(|i| format!("big/{}{i:04}.txt", "n".repeat(100)))
        .collect();
    remote.others_land_many(&names, "first\n");
    remote.serve();
    let a = remote.agent("claude/agent-a", 120);
    let b = remote.agent("claude/agent-b", 120);
    // Both agents change every one of those files, so the second to hand in clashes on all of them.
    for (agent, text) in [(&a, "from a\n"), (&b, "from b\n")] {
        let folder = agent.start();
        for name in &names {
            fs::write(folder.join(name), text).unwrap();
        }
        git(&folder, &["add", "-A"]);
        git(&folder, &["commit", "-q", "-m", text]);
    }

    // LAND-42 S1: a hand-in whose results are well over 128 KiB reaches the remote and lands.
    let said = a.ask("check");
    assert_eq!(said.code, 0, "{}", said.text);
    let said = a.ask("done");
    assert!(said.text.contains("Landed:"), "{}", said.text);
    let (_, _, reported) = remote.hand_in("claude/agent-a").expect("a hand-in");
    let size = reported.to_string().len();
    assert!(size > 128 * 1024, "{size}");

    // LAND-42 S2: the server's answer naming every one of those files, well over 128 KiB, is read whole.
    let said = b.ask("done");
    assert!(said.text.contains("Not landed"), "{}", said.text);
    assert!(said.text.len() > 128 * 1024, "{}", said.text.len());
    for name in &names {
        assert!(said.text.contains(name.as_str()), "{name} is missing");
    }
}

#[unlabeled(
    "branch::Remote::commit_on decides this in the helper and remote::Remote::write_answer in the server, and the test kills both, so Pluck cannot count them"
)]
#[test]
#[cfg(target_os = "linux")]
fn a_big_hand_in_and_its_answer_go_through_sha1() {
    big_hand_in_and_answer("sha1");
}

// LAND-62 S1: a red an agent reports is heard once by every listening helper, and the remote keeps it.
fn land62_s1_a_reported_red_is_announced_to_every_listener(format: &str) {
    let mut remote = Remote::with_checks(
        format,
        "[checks]\ngood = \"cat a.txt\"\nbroken = \"cat a.txt; echo the shared branch is broken; exit 1\"\n",
    );
    let shared = git(&remote.origin, &["rev-parse", "main"]);
    remote.serve();
    let ada = remote.agent("claude/ada", 60);
    let bo = remote.agent("claude/bo", 60);
    ada.start();
    bo.start();
    // A check or a red takes its name before or after the flags, as the command line reads it (LAND-142).
    let heard = std::thread::scope(|threads| {
        let listening = threads.spawn(|| bo.ask("wait"));
        // A Mac agent runs its tests itself, so only on Linux does the check go through the helper (ADR-0038).
        #[cfg(target_os = "linux")]
        {
            let broken = ada.ask_after_socket("check", "broken");
            assert_eq!(broken.code, 1, "{}", broken.text);
            assert!(!broken.text.contains("good"), "{}", broken.text);
        }
        let reported = ada.ask_after_socket("red", "broken");
        assert_eq!(reported.code, 0, "{}", reported.text);
        assert!(reported.text.contains("red 1"), "{}", reported.text);
        listening.join().unwrap()
    });
    assert_eq!(heard.code, 0, "{}", heard.text);
    assert_eq!(
        heard.text.matches("News: red ").count(),
        1,
        "{}",
        heard.text
    );
    assert!(
        heard.text.contains(&format!(
            "News: red 1 on the shared branch: check broken fails there, found on {shared}."
        )),
        "{}",
        heard.text
    );
    #[cfg(target_os = "linux")]
    assert!(
        heard.text.contains("    the shared branch is broken\n"),
        "{}",
        heard.text
    );
    assert_eq!(heard.text.matches(&shared).count(), 1, "{}", heard.text);

    // The reporting agent hears its own red too, since it has not been told it yet.
    let said = ada.ask("wait");
    assert_eq!(said.code, 0, "{}", said.text);
    assert!(
        said.text
            .contains("News: red 1 on the shared branch: check broken fails there"),
        "{}",
        said.text
    );

    // The remote keeps the open reds as one list, with the shared commit each was found on.
    let kept: serde_json::Value = serde_json::from_str(&git(
        &remote.origin,
        &["cat-file", "blob", "refs/landfall/reds:reds.json"],
    ))
    .unwrap();
    let reds = kept.as_array().unwrap();
    assert_eq!(reds.len(), 1, "{kept}");
    assert_eq!(reds[0]["red"], 1, "{kept}");
    assert_eq!(reds[0]["check"], "broken", "{kept}");
    assert_eq!(reds[0]["landings"], serde_json::json!([shared]), "{kept}");

    // A report that names no landing is refused, and no listener is told of it.
    let answer = owner_reports(
        &remote,
        "owner/report",
        r#"{"check":"good","printed":"it failed"}"#,
    );
    assert_eq!(answer["answer"]["answer"], "refused", "{answer}");
    assert_eq!(kept_reds(&remote), kept);
}

#[unlabeled(
    "Flow::report_red decides this in the server, and flags::checked which word names the check in the landfall program; the test runs both as programs and kills the server, so Pluck cannot count them"
)]
#[test]
fn land62_s1_a_reported_red_is_announced_to_every_listener_sha1() {
    land62_s1_a_reported_red_is_announced_to_every_listener("sha1");
}

/// Plays the owner, who reports a red after the full tests with plain git and
/// no helper: pushes a `landfall: red` commit with `body` to `branch` on top of
/// main, waits for the server's answer to it, and hands back that answer's JSON.
fn owner_reports(remote: &Remote, branch: &str, body: &str) -> serde_json::Value {
    owner_says(remote, branch, "landfall: red", body)
}

/// Plays the owner, who pushes a commit with `subject` and `body` to `branch` with git alone, and hands back the server's answer.
fn owner_says(remote: &Remote, branch: &str, subject: &str, body: &str) -> serde_json::Value {
    let owner = remote.place.join("owner");
    if !owner.exists() {
        git(&remote.place, &["clone", "-q", "origin", "owner"]);
    }
    // The owner's clone may be older than the shared branch, so it takes the newest commits first.
    git(&owner, &["fetch", "-q", "origin"]);
    let main = git(&remote.origin, &["rev-parse", "main"]);
    let report = git(
        &owner,
        &[
            "commit-tree",
            &format!("{main}^{{tree}}"),
            "-p",
            &main,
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
            "-f",
            "origin",
            &format!("{report}:refs/heads/{branch}"),
        ],
    );
    let started = Instant::now();
    loop {
        let shown = Command::new("git")
            .arg("-C")
            .arg(&remote.origin)
            .args([
                "show",
                "-s",
                "--format=%P%x00%b",
                &format!("refs/landfall/answers/{branch}"),
            ])
            .output()
            .unwrap();
        let shown = String::from_utf8_lossy(&shown.stdout).into_owned();
        // The answer's first parent is what it answers; a second is the answer before it.
        if let Some((parents, said)) = shown.split_once('\0')
            && parents.split(' ').next() == Some(report.as_str())
        {
            return serde_json::from_str(said.trim()).unwrap();
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "no answer came to the owner's report"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The open reds the remote keeps, as the list in refs/landfall/reds.
fn kept_reds(remote: &Remote) -> serde_json::Value {
    serde_json::from_str(&git(
        &remote.origin,
        &["cat-file", "blob", "refs/landfall/reds:reds.json"],
    ))
    .unwrap()
}

fn seconds_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

// LAND-62 S2: a red the owner reports with plain git shows open and unclaimed, with how long, in an agent's state.
fn land62_s2_an_unclaimed_red_shows_open_with_how_long(format: &str) {
    let mut remote = Remote::with_checks(
        format,
        "[checks]\ngood = \"cat a.txt\"\nbroken = \"cat a.txt; echo the shared branch is broken; exit 1\"\n",
    );
    let main = git(&remote.origin, &["rev-parse", "main"]);
    remote.serve();
    let answer = owner_reports(
        &remote,
        "owner/report",
        &format!(
            r#"{{"check":"broken","printed":"the shared branch is broken","landings":["{main}"]}}"#
        ),
    );
    assert_eq!(answer["answer"]["answer"], "reported", "{answer}");
    let since = kept_reds(&remote)[0]["since"].as_u64().unwrap();

    // The red has been open two seconds before the state is asked, so an age that never grows cannot pass.
    let started = Instant::now();
    while seconds_now() < since + 2 {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the clock stood still"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let bo = remote.agent("claude/bo", 20);
    bo.start();
    let before = seconds_now();
    let said = bo.ask("state");
    let after = seconds_now();
    assert_eq!(said.code, 0, "{}", said.text);
    let line = said
        .text
        .lines()
        .find(|line| line.starts_with("Red 1: check broken"))
        .unwrap_or_else(|| panic!("no line for red 1: {}", said.text));
    assert!(
        line.contains("fails on the shared branch; open and unclaimed for "),
        "{line}"
    );
    let how_long: Vec<&str> = line
        .split("open and unclaimed for ")
        .nth(1)
        .unwrap_or_default()
        .split(' ')
        .collect();
    let shown: u64 = how_long[0]
        .parse()
        .unwrap_or_else(|_| panic!("no age: {line}"));
    assert!(how_long[1].starts_with("second"), "{line}");
    assert!(
        before - since <= shown && shown <= after - since,
        "{line}: the red was reported at {since}, and the state was asked between {before} and {after}"
    );
}

#[unlabeled(
    "Flow::report_red keeps when the red opened, in the server, and OnBranch::state reads it in the helper, and the test kills both, so Pluck cannot count them"
)]
#[test]
fn land62_s2_an_unclaimed_red_shows_open_with_how_long_sha1() {
    land62_s2_an_unclaimed_red_shows_open_with_how_long("sha1");
}

/// The checks the LAND-63 tests use: one that passes, and one that always fails on the shared branch.
const LAND63_CHECKS: &str = "[checks]\ngood = \"cat a.txt\"\nbroken = \"cat a.txt; echo the shared branch is broken; exit 1\"\n";

/// Plays the owner, who reports check `check` failing on the shared branch, and hands back the server's answer.
fn land63_report(remote: &Remote, check: &str) -> serde_json::Value {
    let main = git(&remote.origin, &["rev-parse", "main"]);
    owner_reports(
        remote,
        "owner/report",
        &format!(
            r#"{{"check":"{check}","printed":"the shared branch is broken","landings":["{main}"]}}"#
        ),
    )
}

/// The lines of a wait's answer about red `n`: its News line, and the lines under it up to the next News line.
fn news_of_red(text: &str, n: u32) -> String {
    let start = format!("News: red {n} ");
    let mut block = String::new();
    let mut inside = false;
    for line in text.lines() {
        if line.starts_with("News:") {
            inside = line.starts_with(&start);
        }
        if inside {
            block.push_str(line);
            block.push('\n');
        }
    }
    block
}

/// Whether some line of `text` starts with `start`.
fn has_line(text: &str, start: &str) -> bool {
    text.lines().any(|line| line.starts_with(start))
}

/// The first line of `text` that starts with `start`.
fn line_starting<'a>(text: &'a str, start: &str) -> &'a str {
    text.lines()
        .find(|line| line.starts_with(start))
        .unwrap_or_else(|| panic!("no line starts with {start}: {text}"))
}

// LAND-63 S1: when two agents claim one announced red at once, the first claim wins and every listener hears who holds it.
fn land63_s1_the_first_claim_on_a_red_wins(format: &str) {
    let mut remote = Remote::with_checks(format, LAND63_CHECKS);
    remote.serve();
    let answer = land63_report(&remote, "broken");
    assert_eq!(answer["answer"]["answer"], "reported", "{answer}");
    let ada = remote.agent("claude/ada", 60);
    let bo = remote.agent("claude/bo", 60);
    let cy = remote.agent("claude/cy", 60);
    cy.start();

    // Cy listens first, so it has been told about red 1 before anyone claims it.
    let told = cy.ask("wait");
    assert_eq!(told.code, 0, "{}", told.text);
    assert!(
        has_line(
            &told.text,
            "News: red 1 on the shared branch: check broken fails there"
        ),
        "{}",
        told.text
    );

    // Ada and Bo claim red 1 at the same moment, each on a thread of its own.
    let (first, second) = std::thread::scope(|threads| {
        let claiming = threads.spawn(|| ada.ask_with("claim", "1"));
        let other = threads.spawn(|| bo.ask_with("claim", "1"));
        (claiming.join().unwrap(), other.join().unwrap())
    });
    // Exactly one claim wins, and the other is told who holds the red.
    let (winner, won, loser_agent, lost) = if first.code == 0 {
        ("claude/ada", first, &bo, second)
    } else {
        ("claude/bo", second, &ada, first)
    };
    assert_eq!(won.code, 0, "{}", won.text);
    assert!(
        won.text.contains("red 1") && won.text.contains("Claimed"),
        "{}",
        won.text
    );
    assert_eq!(lost.code, 1, "{}", lost.text);
    assert!(lost.text.contains(winner), "{}", lost.text);

    // The remote keeps one open red, and the winner holds it.
    let kept = kept_reds(&remote);
    let reds = kept.as_array().unwrap();
    assert_eq!(reds.len(), 1, "{kept}");
    assert_eq!(reds[0]["red"], 1, "{kept}");
    assert_eq!(reds[0]["claimed_by"], winner, "{kept}");

    // Cy hears that red 1 is now claimed by the winner.
    let heard = cy.ask("wait");
    assert_eq!(heard.code, 0, "{}", heard.text);
    assert!(
        has_line(
            &heard.text,
            &format!("News: red 1 (check broken) is claimed by {winner}.")
        ),
        "{}",
        heard.text
    );

    // The loser has not waited before, so its first wait tells it who holds red 1.
    let loser_heard = loser_agent.ask("wait");
    assert_eq!(loser_heard.code, 0, "{}", loser_heard.text);
    assert!(loser_heard.text.contains(winner), "{}", loser_heard.text);
}

#[unlabeled(
    "Flow::claim_red, through SqliteNews::claim_red, decides this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn land63_s1_the_first_claim_on_a_red_wins_sha1() {
    land63_s1_the_first_claim_on_a_red_wins("sha1");
}

/// Lands `text` in `file` as `agent`, and waits until the runners have looked at that landing, since they blame a landing only from their second run on.
fn land_and_clear(remote: &Remote, agent: &Agent, file: &str, text: &str) {
    commit(&agent.start(), file, text);
    let done = agent.ask("done");
    assert_eq!(done.code, 0, "{}", done.text);
    let landing = git(&remote.origin, &["rev-parse", "main"]);
    let cleared = format!("on {landing} in ");
    let started = Instant::now();
    while !fs::read_to_string(remote.place.join("server.log"))
        .unwrap()
        .contains(&cleared)
    {
        assert!(started.elapsed().as_secs() < 60, "no run on {landing}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

// LAND-161 S3: the agent whose landing broke a test hears from wait and state that it can take the red over from Landfall's fixing agent, and no other agent hears that.
fn land_161_s3_the_agent_that_broke_it_is_told_it_can_take_it_over(format: &str) {
    let mut remote = Remote::with_checks(
        format,
        "[after_landing]\nhelpers = 1\n[after_landing.checks]\nlooks = \"! grep -q bad a.txt\"\n",
    );
    // The fixing agent works until it is stopped; the setup agent, which has no such answer to give, fails.
    remote.merge_agent("case \"$*\" in *'\"fixed\"'*) exec sleep 600 ;; esac");
    remote.serve();
    let ada = remote.agent("claude/ada", 60);
    let bo = remote.agent("claude/bo", 60);
    land_and_clear(&remote, &bo, "b.txt", "bo\n");
    land_and_clear(&remote, &ada, "a.txt", "bad\n");
    let words = "Your landing broke it. Landfall's fixing agent has started on it; landfall claim 1 takes it over.";
    let hears = |agent: &Agent, what: &str| {
        // After a landing each wait answers at once, so it is asked until the server has told of the red.
        let (mut heard, started) = (String::new(), Instant::now());
        while !news_of_red(&heard, 1).contains(what) {
            assert!(started.elapsed().as_secs() < 30, "no {what:?} in {heard}");
            heard.push_str(&agent.ask("wait").text);
            std::thread::sleep(Duration::from_millis(100));
        }
        heard
    };
    hears(&ada, words);
    let heard = hears(&bo, "Landfall's supervising agent");
    assert!(!heard.contains(words), "{heard}");
    let state = ada.ask("state");
    assert!(has_line(&state.text, words), "{}", state.text);
    let state = bo.ask("state");
    assert!(
        line_starting(&state.text, "Red 1: check looks").contains("supervising agent"),
        "{}",
        state.text
    );
    assert!(!state.text.contains(words), "{}", state.text);

    // Ada does as it was told, and is told nothing of the sort once it holds the red.
    let claimed = ada.ask_with("claim", "1");
    assert!(
        has_line(
            &claimed.text,
            "Claimed: red 1 (check looks) is yours to fix"
        ),
        "{}",
        claimed.text
    );
    hears(&bo, "is claimed by claude/ada");
    let state = ada.ask("state");
    assert!(!state.text.contains(words), "{}", state.text);
}

#[unlabeled(
    "OnBranch::open_reds and OnBranch::untold_reds decide this in the helper, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn land_161_s3_the_agent_that_broke_it_is_told_it_can_take_it_over_sha1() {
    land_161_s3_the_agent_that_broke_it_is_told_it_can_take_it_over("sha1");
}

// LAND-162 S1 and S3: every listener hears why Landfall's fixing agent did not fix a red, and so does whoever claims it.
fn land_162_s1_s3_why_the_fixing_agent_left_a_red_is_told_with_it(format: &str) {
    let mut remote = Remote::with_checks(
        format,
        "[after_landing]\nhelpers = 1\n[after_landing.checks]\nlooks = \"! grep -q bad a.txt\"\n",
    );
    // Its second try waits until the test has heard what the first one said.
    let place = remote.place.display();
    let answer = |why: &str| {
        format!(
            "echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\",\"structured_output\":{{\"fixed\":[],\"left\":[{{\"red\":1,\"why\":\"{why}\"}}]}}}}'"
        )
    };
    let [first, second] = [
        "Changing the type breaks three callers.",
        "The third caller needs a choice.",
    ];
    remote.merge_agent(&format!(
        "case \"$*\" in *'\"fixed\"'*) ;; *) exit 1 ;; esac\n\
         cat > /dev/null\n\
         if [ ! -e '{place}/tried' ]; then touch '{place}/tried'; {}; exit; fi\n\
         while [ ! -e '{place}/heard' ]; do sleep 0.1; done\n{}",
        answer(first),
        answer(second)
    ));
    let heard_first = remote.place.join("heard");
    remote.serve();
    let ada = remote.agent("claude/ada", 60);
    let bo = remote.agent("claude/bo", 60);
    land_and_clear(&remote, &bo, "b.txt", "bo\n");
    land_and_clear(&remote, &ada, "a.txt", "bad\n");
    let hears = |what: &str| {
        let (mut heard, started) = (String::new(), Instant::now());
        while !news_of_red(&heard, 1).contains(what) {
            assert!(started.elapsed().as_secs() < 60, "no {what:?} in {heard}");
            heard.push_str(&bo.ask("wait").text);
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let title = "  Landfall's fixing agent tried and did not fix it:\n";
    hears(&format!("{title}  1. {first}\n"));
    fs::write(heard_first, "").unwrap();
    let both = format!("{title}  1. {first}\n  2. {second}\n");
    hears(&both);
    let state = bo.ask("state");
    let red = line_starting(&state.text, "Red 1: check looks");
    assert!(
        state.text.contains(&format!("{red}\n{both}")),
        "{}",
        state.text
    );
    let claimed = bo.ask_with("claim", "1");
    let won = line_starting(&claimed.text, "Claimed: red 1 (check looks)");
    assert!(
        claimed.text.contains(&format!("{won}\n{both}")),
        "{}",
        claimed.text
    );
}

#[unlabeled(
    "OnBranch::untold_reds decides this in the helper, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn land_162_s1_s3_why_the_fixing_agent_left_a_red_is_told_with_it_sha1() {
    land_162_s1_s3_why_the_fixing_agent_left_a_red_is_told_with_it("sha1");
}

// LAND-63 S2: a red whose claimed fix lands shows as fixed with the fix's landing commit, to every listener.
fn land63_s2_a_landed_fix_shows_the_red_fixed(format: &str) {
    let mut remote = Remote::with_checks(format, LAND63_CHECKS);
    remote.serve();
    let answer = land63_report(&remote, "broken");
    assert_eq!(answer["answer"]["answer"], "reported", "{answer}");
    let ada = remote.agent("claude/ada", 60);
    let bo = remote.agent("claude/bo", 60);
    bo.start();

    let told = bo.ask("wait");
    assert_eq!(told.code, 0, "{}", told.text);
    assert!(
        has_line(
            &told.text,
            "News: red 1 on the shared branch: check broken fails there"
        ),
        "{}",
        told.text
    );

    // Ada claims red 1, then does the fix and hands it in, which lands it on main.
    let claimed = ada.ask_with("claim", "1");
    assert_eq!(claimed.code, 0, "{}", claimed.text);
    let folder = ada.start();
    commit(&folder, "a.txt", "fixed\n");
    let done = ada.ask("done");
    assert_eq!(done.code, 0, "{}", done.text);
    let landing = git(&remote.origin, &["rev-parse", "main"]);
    assert!(done.text.contains(&landing), "{}", done.text);

    // Bo hears that red 1 is fixed by the landing commit, which the round after the landing announces (ADR-0043), so news of the claim may come first.
    let fixed = format!("News: red 1 (check broken) is fixed by landing {landing}.");
    let mut heard = String::new();
    for _ in 0..3 {
        let said = bo.ask("wait");
        assert_eq!(said.code, 0, "{}", said.text);
        heard.push_str(&said.text);
        if has_line(&said.text, &fixed) {
            break;
        }
    }
    assert!(has_line(&heard, &fixed), "{heard}");

    // Bo's state shows the red as fixed by the same landing commit.
    let state = bo.ask("state");
    assert_eq!(state.code, 0, "{}", state.text);
    assert!(
        line_starting(&state.text, "Red 1: check broken").contains(&landing),
        "{}",
        state.text
    );

    let kept = kept_reds(&remote);
    let reds = kept.as_array().unwrap();
    assert_eq!(reds.len(), 1, "{kept}");
    assert_eq!(reds[0]["fixed"], landing, "{kept}");
    assert_eq!(reds[0]["claimed_by"], "claude/ada", "{kept}");
}

#[unlabeled(
    "Flow::published, through LandingReds::fixed_untested, decides this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn land63_s2_a_landed_fix_shows_the_red_fixed_sha1() {
    land63_s2_a_landed_fix_shows_the_red_fixed("sha1");
}

// LAND-63 S3: an agent that starts listening late is told every open red, and who holds each.
fn land63_s3_a_late_listener_is_told_every_open_red_and_who_has_it(format: &str) {
    let mut remote = Remote::with_checks(format, LAND63_CHECKS);
    remote.serve();
    let answer = land63_report(&remote, "broken");
    assert_eq!(answer["answer"]["answer"], "reported", "{answer}");
    let answer = land63_report(&remote, "other");
    assert_eq!(answer["answer"]["answer"], "reported", "{answer}");
    let ada = remote.agent("claude/ada", 60);
    let claimed = ada.ask_with("claim", "1");
    assert_eq!(claimed.code, 0, "{}", claimed.text);

    // Cy starts listening only now, after red 1 is claimed and red 2 is still open.
    let cy = remote.agent("claude/cy", 60);
    cy.start();
    let told = cy.ask("wait");
    assert_eq!(told.code, 0, "{}", told.text);
    // Each red's lines are checked on their own, so the holder named must belong to red 1.
    let first = news_of_red(&told.text, 1);
    let second = news_of_red(&told.text, 2);
    assert!(
        has_line(
            &first,
            "News: red 1 on the shared branch: check broken fails there"
        ),
        "{}",
        told.text
    );
    assert!(first.contains("claude/ada"), "{}", told.text);
    assert!(
        has_line(
            &second,
            "News: red 2 on the shared branch: check other fails there"
        ),
        "{}",
        told.text
    );
    assert!(!second.contains("claude/ada"), "{}", told.text);
}

#[unlabeled(
    "OnBranch::untold_reds decides this in the helper, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn land63_s3_a_late_listener_is_told_every_open_red_and_who_has_it_sha1() {
    land63_s3_a_late_listener_is_told_every_open_red_and_who_has_it("sha1");
}

// LAND-63 S4: a claim from an agent with an older copy is told the red is already fixed, and no second fix is taken.
fn land63_s4_a_claim_on_a_fixed_red_is_told_it_is_fixed(format: &str) {
    let mut remote = Remote::with_checks(format, LAND63_CHECKS);
    remote.serve();
    let answer = land63_report(&remote, "broken");
    assert_eq!(answer["answer"]["answer"], "reported", "{answer}");
    let ada = remote.agent("claude/ada", 60);
    let bo = remote.agent("claude/bo", 60);
    // Bo starts work before the fix lands, so its copy is the older one.
    let bo_folder = bo.start();

    let claimed = ada.ask_with("claim", "1");
    assert_eq!(claimed.code, 0, "{}", claimed.text);
    let folder = ada.start();
    commit(&folder, "a.txt", "fixed\n");
    let done = ada.ask("done");
    assert_eq!(done.code, 0, "{}", done.text);
    let landing = git(&remote.origin, &["rev-parse", "main"]);
    assert!(done.text.contains(&landing), "{}", done.text);

    // Bo has pushed work in progress to its own branch, as a cloud agent does (LAND-107).
    commit(&bo.clone, "draft.txt", "work in progress\n");
    git(&bo.clone, &["push", "-q", "origin", "claude/bo"]);
    let draft = git(&bo.clone, &["rev-parse", "HEAD"]);
    // Bo has open work in its older folder too, so start gives that folder back, which never had the draft.
    commit(&bo_folder, "own.txt", "from bo\n");

    // LAND-107: a claim does not push over commits Landfall did not make; it refuses, names them, and the branch is as it was.
    let refused = bo.ask_with("claim", "1");
    assert_ne!(refused.code, 0, "{}", refused.text);
    assert!(refused.text.contains(&draft), "{}", refused.text);
    assert_eq!(git(&remote.origin, &["rev-parse", "claude/bo"]), draft);
    // LAND-137: in its folder, Bo runs the refusal's second way as it is given, which reaches the remote itself on both machines.
    assert_eq!(bo.start(), bo_folder);
    let second = refused.text.split("; or ").nth(1).unwrap();
    let second = &second[..second.find(". Then").unwrap()];
    for command in second.split("git ").skip(1) {
        let command = command.split([',']).next().unwrap();
        let command = command.split(" and ").next().unwrap().trim_end();
        let command = command.replace("<another name>", "claude/bo-kept");
        git(&bo_folder, &command.split(' ').collect::<Vec<_>>());
    }
    assert_eq!(git(&remote.origin, &["rev-parse", "claude/bo-kept"]), draft);
    let gone = ["rev-parse", "-q", "--verify", "refs/heads/claude/bo"];
    let looked = Command::new("git")
        .arg("-C")
        .arg(&remote.origin)
        .args(gone)
        .status();
    assert_eq!(looked.unwrap().code(), Some(1));
    // Then the first way, with the branch it kept them on: it brings them into its folder and hands them in.
    git(&bo_folder, &["fetch", "-q", "origin", "claude/bo-kept"]);
    git(&bo_folder, &["merge", "-q", "--no-edit", "FETCH_HEAD"]);
    let handed = bo.ask("done");
    assert_eq!(handed.code, 0, "{}", handed.text);
    assert_eq!(
        git(&remote.origin, &["show", "main:draft.txt"]),
        "work in progress"
    );
    let bo_landing = git(&remote.origin, &["rev-parse", "main"]);

    // Bo claims red 1 from its older copy, after the fix has landed.
    let late = bo.ask_with("claim", "1");
    assert_eq!(late.code, 1, "{}", late.text);
    assert!(late.text.contains(&landing), "{}", late.text);

    // No second fix is taken: the red keeps Ada's claim and her fix, and main has not moved since Bo's landing.
    let kept = kept_reds(&remote);
    let reds = kept.as_array().unwrap();
    assert_eq!(reds.len(), 1, "{kept}");
    assert_eq!(reds[0]["claimed_by"], "claude/ada", "{kept}");
    assert_eq!(reds[0]["fixed"], landing, "{kept}");
    assert_eq!(git(&remote.origin, &["rev-parse", "main"]), bo_landing);
}

#[unlabeled(
    "Flow::claim_red answers a claim on a fixed red in the server, and branch::Remote::kept_on refuses unknown commits in the helper, whose main gives the folder the remote as its origin, and the test kills both, so Pluck cannot count them"
)]
#[test]
fn land63_s4_a_claim_on_a_fixed_red_is_told_it_is_fixed_sha1() {
    land63_s4_a_claim_on_a_fixed_red_is_told_it_is_fixed("sha1");
}

// LAND-90: anyone who can push a branch closes a red as false with a reason, and a closed red is open no more.
fn land90_a_red_closed_as_false_is_open_no_more(format: &str) {
    let mut remote = Remote::with_checks(format, LAND63_CHECKS);
    remote.serve();
    let answer = land63_report(&remote, "broken");
    assert_eq!(answer["answer"]["answer"], "reported", "{answer}");
    let ada = remote.agent("claude/ada", 60);
    let bo = remote.agent("claude/bo", 60);
    let close = |red: u64, why: &str| {
        owner_says(
            &remote,
            "owner/close",
            "landfall: close",
            &serde_json::json!({ "red": red, "why": why }).to_string(),
        )
    };

    // S6: a close with no reason, or of a number the server never gave, is refused, and the red stays open.
    for answer in [close(1, ""), close(9, "there is no such red")] {
        assert_eq!(answer["answer"]["answer"], "refused", "{answer}");
    }
    let kept = kept_reds(&remote);
    assert!(kept[0]["closed_by"].is_null(), "{kept}");

    // S1 and S2: Ada holds red 1, and the owner closes it as false with a reason, so it is closed, Ada holds it no more, and the reds file keeps who closed it and why.
    let claimed = ada.ask_with("claim", "1");
    assert_eq!(claimed.code, 0, "{}", claimed.text);
    let why = "the test ran before its database was up";
    let answer = close(1, why);
    assert_eq!(answer["answer"]["answer"], "closed", "{answer}");
    assert_eq!(answer["answer"]["red"], 1, "{answer}");
    let kept = kept_reds(&remote);
    let reds = kept.as_array().unwrap();
    assert_eq!(reds.len(), 1, "{kept}");
    assert_eq!(reds[0]["closed_by"], "owner/close", "{kept}");
    assert_eq!(reds[0]["closed_why"], why, "{kept}");
    assert!(reds[0]["claimed_by"].is_null(), "{kept}");
    assert!(reds[0]["fixed"].is_null(), "{kept}");

    // S3: a claim on the closed red is not taken, and the answer gives the reason it was closed.
    let late = bo.ask_with("claim", "1");
    assert_eq!(late.code, 1, "{}", late.text);
    assert!(late.text.contains(why), "{}", late.text);
    // An agent's state no longer shows it as an open red.
    let state = bo.ask("state");
    assert_eq!(state.code, 0, "{}", state.text);
    assert!(
        line_starting(&state.text, "Red 1: check broken").contains(why),
        "{}",
        state.text
    );

    // S4: the same check reported failing again opens a new red.
    let answer = land63_report(&remote, "broken");
    assert_eq!(answer["answer"]["answer"], "reported", "{answer}");
    assert_eq!(answer["answer"]["red"], 2, "{answer}");

    // S5: Ada claims red 2 and lands its fix, and a close of the fixed red changes nothing and names the landing.
    let claimed = ada.ask_with("claim", "2");
    assert_eq!(claimed.code, 0, "{}", claimed.text);
    let folder = ada.start();
    commit(&folder, "a.txt", "fixed\n");
    let done = ada.ask("done");
    assert_eq!(done.code, 0, "{}", done.text);
    let landing = git(&remote.origin, &["rev-parse", "main"]);
    let answer = close(2, "it was never real");
    assert_eq!(answer["answer"]["answer"], "already_fixed", "{answer}");
    assert_eq!(answer["answer"]["commit"], landing, "{answer}");
    let kept = kept_reds(&remote);
    assert_eq!(kept[1]["fixed"], landing, "{kept}");
    assert!(kept[1]["closed_by"].is_null(), "{kept}");
}

#[unlabeled(
    "Flow::close_red decides this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn land90_a_red_closed_as_false_is_open_no_more_sha1() {
    land90_a_red_closed_as_false_is_open_no_more("sha1");
}

// LAND-63 S5: a red whose claimer ends without a fix is open and unclaimed again, and the next claim wins.
fn land63_s5_a_released_claim_is_open_again_and_the_next_claim_wins(format: &str) {
    let mut remote = Remote::with_checks(format, LAND63_CHECKS);
    remote.serve();
    let answer = land63_report(&remote, "broken");
    assert_eq!(answer["answer"]["answer"], "reported", "{answer}");
    let ada = remote.agent("claude/ada", 60);
    let bo = remote.agent("claude/bo", 60);
    let cy = remote.agent("claude/cy", 60);
    bo.start();

    // Bo listens first, so it has been told about red 1 before anyone claims it.
    let start = "News: red 1 on the shared branch: check broken fails there";
    let told = bo.ask("wait");
    assert_eq!(told.code, 0, "{}", told.text);
    assert!(has_line(&told.text, start), "{}", told.text);

    // Ada claims red 1, and Bo's next wait hears who holds it.
    let claimed = ada.ask_with("claim", "1");
    assert_eq!(claimed.code, 0, "{}", claimed.text);
    let start = "News: red 1 (check broken) is claimed by claude/ada";
    let heard = bo.ask("wait");
    assert_eq!(heard.code, 0, "{}", heard.text);
    assert!(has_line(&heard.text, start), "{}", heard.text);

    // Ada's worker ends without a fix, and whatever started it releases its claim.
    remote.stop_helper(&ada);
    let released = cy.ask_with("release", "claude/ada");
    assert_eq!(released.code, 0, "{}", released.text);
    assert!(released.text.contains("red 1"), "{}", released.text);

    // The remote keeps red 1 open, with no holder and no fix.
    let kept = kept_reds(&remote);
    let reds = kept.as_array().unwrap();
    assert_eq!(reds.len(), 1, "{kept}");
    assert_eq!(reds[0]["red"], 1, "{kept}");
    assert!(reds[0]["claimed_by"].is_null(), "{kept}");
    assert!(reds[0]["fixed"].is_null(), "{kept}");

    // Bo hears that red 1 is open and unclaimed again.
    let start = "News: red 1 (check broken) is open and unclaimed again";
    let freed = bo.ask("wait");
    assert_eq!(freed.code, 0, "{}", freed.text);
    assert!(has_line(&freed.text, start), "{}", freed.text);

    // The next claim on red 1 wins, and the remote keeps Bo as its holder.
    let next = bo.ask_with("claim", "1");
    assert_eq!(next.code, 0, "{}", next.text);
    assert!(next.text.contains("Claimed"), "{}", next.text);
    let kept = kept_reds(&remote);
    let reds = kept.as_array().unwrap();
    assert_eq!(reds[0]["claimed_by"], "claude/bo", "{kept}");
}

#[unlabeled(
    "Flow::release_reds decides this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn land63_s5_a_released_claim_is_open_again_and_the_next_claim_wins_sha1() {
    land63_s5_a_released_claim_is_open_again_and_the_next_claim_wins("sha1");
}

// LAND-63 S6: a release while the holder's fix has no answer yet is answered at once, the claim stays with the fix, and the fix that lands marks the red fixed.
fn land63_s6_a_release_leaves_the_claim_with_the_handed_in_fix(format: &str) {
    let mut remote = Remote::with_checks(format, LAND63_CHECKS);
    remote.serve();
    let answer = land63_report(&remote, "broken");
    assert_eq!(answer["answer"]["answer"], "reported", "{answer}");
    let ada = remote.agent("claude/ada", 10);
    let cy = remote.agent("claude/cy", 10);

    let claimed = ada.ask_with("claim", "1");
    assert_eq!(claimed.code, 0, "{}", claimed.text);
    let folder = ada.start();
    commit(&folder, "a.txt", "fixed\n");

    // The server is down, so Ada's hand-in gets no answer and waits on her branch.
    remote.stop_server();
    let lost = ada.ask("done");
    assert_ne!(lost.code, 0, "{}", lost.text);

    // The server is down, so Cy's release gets no answer and waits on Cy's branch.
    let released = cy.ask_with("release", "claude/ada");
    assert_ne!(released.code, 0, "{}", released.text);

    // With the server back, Ada's hand-in is answered, and it lands her fix.
    remote.restart_server();
    let done = ada.ask("done");
    assert_eq!(done.code, 0, "{}", done.text);
    let landing = git(&remote.origin, &["rev-parse", "main"]);
    assert!(done.text.contains(&landing), "{}", done.text);

    // The release was answered and not refused, and it kept red 1 with ada's handed-in fix.
    let said: serde_json::Value = serde_json::from_str(&git(
        &remote.origin,
        &[
            "log",
            "-1",
            "--format=%b",
            "refs/landfall/answers/claude/cy",
        ],
    ))
    .unwrap();
    assert_eq!(said["answer"]["answer"], "released", "{said}");
    assert_eq!(said["answer"]["reds"], serde_json::json!([]), "{said}");
    assert_eq!(said["answer"]["with_fix"], serde_json::json!([1]), "{said}");

    // The landed fix marks red 1 fixed, so the claim was kept until the landing; the round after the landing announces it (ADR-0043).
    let started = Instant::now();
    let kept = loop {
        let kept = kept_reds(&remote);
        if !kept[0]["fixed"].is_null() || started.elapsed() > Duration::from_secs(30) {
            break kept;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let reds = kept.as_array().unwrap();
    assert_eq!(reds.len(), 1, "{kept}");
    assert_eq!(reds[0]["red"], 1, "{kept}");
    assert_eq!(reds[0]["fixed"], landing, "{kept}");
}

#[unlabeled(
    "RemoteDoor::release_said decides this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn land63_s6_a_release_leaves_the_claim_with_the_handed_in_fix_sha1() {
    land63_s6_a_release_leaves_the_claim_with_the_handed_in_fix("sha1");
}

// LAND-61 S1: a hand-in that clashes as text with landed work is told it is taken, and state says it landed once the merge agent lands it.
fn land61_s1_a_clashing_agent_is_told_taken_and_state_says_landed(format: &str) {
    let mut remote = Remote::new(format);
    // The merge agent waits for the go file, so its landing is still in progress when two hands in.
    let go = remote.place.join("go");
    remote.merge_agent(&format!(
        "while [ ! -e '{}' ]; do sleep 0.1; done\n\
         printf 'from one and two\\n' > a.txt\n\
         echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\",\"structured_output\":{{\"tests_run\":[{{\"command\":\"good\",\"passed\":true}}]}},\"usage\":{{\"input_tokens\":10,\"output_tokens\":5,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0}}}}'",
        go.display()
    ));
    remote.serve();
    let one = remote.agent("claude/one", 60);
    let two = remote.agent("claude/two", 60);
    // Both start before either hands in, so both work from the same base.
    let folder_one = one.start();
    let folder_two = two.start();
    // LAND-75: the folder is on the agent's own branch and names no default branch for its remote, so a tool that names its copy after the branch never takes the agent's work for the shared branch.
    assert_eq!(
        git(&folder_one, &["branch", "--show-current"]),
        "claude/one"
    );
    assert_eq!(
        git(&folder_one, &["for-each-ref", "refs/remotes/origin/HEAD"]),
        ""
    );

    commit(&folder_one, "a.txt", "from one\n");
    let said = one.ask("done");
    assert_eq!(said.code, 0, "{}", said.text);

    commit(&folder_two, "a.txt", "from two\n");
    let asked = Instant::now();
    let said = two.ask("done");
    let took = asked.elapsed();
    assert_eq!(said.code, 0, "{}", said.text);
    assert!(took < Duration::from_secs(60), "{took:?}: {}", said.text);
    assert!(has_line(&said.text, "Taken:"), "{}", said.text);
    // The shared branch keeps one's landing, since the combined work has not landed yet.
    assert_eq!(git(&remote.origin, &["show", "main:a.txt"]), "from one");
    // An agent told it is finished takes up its next work while the merge agent still works.
    let said = two.ask_with("claim", "1");
    // The server's answer (no red 1 exists), not the helper refusing while a hand-in waits.
    assert_eq!(said.code, 1, "{}", said.text);
    // The new folder holds the newest shared branch, not the taken work.
    let next = two.start();
    assert_eq!(
        fs::read_to_string(next.join("a.txt")).unwrap(),
        "from one\n"
    );

    fs::write(&go, "").unwrap();
    // Wait for the merged work on the shared branch, since the server writes the landing in a round.
    let started = Instant::now();
    while git(&remote.origin, &["show", "main:a.txt"]) != "from one and two" {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the merged work never reached main:\n{}",
            fs::read_to_string(remote.place.join("server.log")).unwrap_or_default()
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    // The server finds this hand-in in a round that comes after the landing was written, so any second answer to two's claim is already written by the time this hand-in lands.
    let again = one.start();
    commit(&again, "b.txt", "from one again\n");
    let said = one.ask("done");
    assert_eq!(said.code, 0, "{}", said.text);
    let state = two.ask("state");
    assert_eq!(state.code, 0, "{}", state.text);
    let landed = state
        .text
        .lines()
        .find(|line| line.starts_with("Your hand-in of commit ") && line.contains(" landed: "))
        .unwrap_or_else(|| panic!("{}", state.text));
    let commit_id = landed
        .split("as commit ")
        .nth(1)
        .and_then(|rest| rest.strip_suffix('.'))
        .unwrap_or_else(|| panic!("no commit named in: {landed}"));
    assert_eq!(
        git(&remote.origin, &["show", &format!("{commit_id}:a.txt")]),
        "from one and two"
    );
    git(
        &remote.origin,
        &["merge-base", "--is-ancestor", commit_id, "main"],
    );
}

/// LAND-105: two hands in work that clashes with one's and is taken, then hands in more work while the merge agent still works.
/// The second hand-in is answered at once, and gives the work of two's folders, oldest first. `on_print` is what the merge agent does once the go file is there.
fn taken_then_more(remote: &mut Remote, on_print: &str) -> (Agent, PathBuf, String, String) {
    let go = remote.place.join("go");
    remote.merge_agent(&format!(
        "while [ ! -e '{}' ]; do sleep 0.1; done\n{on_print}",
        go.display()
    ));
    remote.serve();
    let one = remote.agent("claude/one", 60);
    let two = remote.agent("claude/two", 60);
    let folder_one = one.start();
    let folder_two = two.start();
    commit(&folder_one, "a.txt", "from one\n");
    let said = one.ask("done");
    assert_eq!(said.code, 0, "{}", said.text);
    commit(&folder_two, "a.txt", "from two\n");
    let first = git(&folder_two, &["rev-parse", "HEAD"]);
    let said = two.ask("done");
    assert!(has_line(&said.text, "Taken:"), "{}", said.text);
    // Two goes on to its next change, as it is told, while the merge agent still works.
    let next = two.start();
    commit(&next, "b.txt", "from two again\n");
    let second = git(&next, &["rev-parse", "HEAD"]);
    let asked = Instant::now();
    let said = two.ask("done");
    assert_eq!(said.code, 0, "{}", said.text);
    assert!(
        asked.elapsed() < Duration::from_secs(30),
        "{:?}: {}",
        asked.elapsed(),
        said.text
    );
    assert!(has_line(&said.text, "Waiting:"), "{}", said.text);
    (two, go, first, second)
}

/// Asks `agent` for its state until no hand-in of it waits for the server, and gives the last state.
fn state_once_answered(remote: &Remote, agent: &Agent) -> String {
    let started = Instant::now();
    loop {
        let state = agent.ask("state");
        assert_eq!(state.code, 0, "{}", state.text);
        if !state.text.contains("is not answered yet") {
            return state.text;
        }
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "{}\n{}",
            state.text,
            fs::read_to_string(remote.place.join("server.log")).unwrap_or_default()
        );
        std::thread::sleep(Duration::from_millis(500));
    }
}

// LAND-105 case A: the merge agent fails twice on taken work while later work lands; the agent is told, and the taken work stays on its branch.
fn land105_taken_work_that_fails_is_told_and_kept(format: &str) {
    let mut remote = Remote::new(format);
    let (two, go, first, second) = taken_then_more(&mut remote, "exit 1");
    // Two goes on once more while the merge agent still works; that hand-in waits too, and the one before it is not lost.
    let next = two.start();
    commit(&next, "c.txt", "from two a third time\n");
    let third = git(&next, &["rev-parse", "HEAD"]);
    let said = two.ask("done");
    assert!(has_line(&said.text, "Waiting:"), "{}", said.text);
    fs::write(&go, "").unwrap();
    let on_main = |file: &str| {
        let shown = Command::new("git")
            .arg("-C")
            .arg(&remote.origin)
            .args(["show", &format!("main:{file}")])
            .output()
            .unwrap();
        String::from_utf8_lossy(&shown.stdout).trim().to_string()
    };
    let started = Instant::now();
    while on_main("c.txt") != "from two a third time" || on_main("b.txt") != "from two again" {
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "{}",
            fs::read_to_string(remote.place.join("server.log")).unwrap_or_default()
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    // Start reads how each ended; the helper then stops with no word before state tells it, and the one started again still tells it.
    two.start();
    remote.stop_helper(&two);
    remote.start_helper(&two);
    let state = state_once_answered(&remote, &two);
    assert!(
        line_starting(
            &state,
            &format!("Your hand-in of commit {first} was not landed:")
        )
        .contains("failed twice"),
        "{state}"
    );
    for work in [&second, &third] {
        assert!(
            has_line(&state, &format!("Your hand-in of commit {work} landed:")),
            "{state}"
        );
    }
    assert_eq!(
        git(&remote.origin, &["show", "main:b.txt"]),
        "from two again"
    );
    assert_eq!(git(&remote.origin, &["show", "main:a.txt"]), "from one");
    // Nothing is lost: the work that did not land is still on two's branch.
    git(
        &remote.origin,
        &[
            "merge-base",
            "--is-ancestor",
            &first,
            "refs/heads/claude/two",
        ],
    );
}

#[unlabeled(
    "AgentMerge::run_merge decides this in the server, and OnBranch::settle_taken tells it in the helper, and the test kills both, so Pluck cannot count them"
)]
#[test]
fn land105_taken_work_that_fails_is_told_and_kept_sha1() {
    land105_taken_work_that_fails_is_told_and_kept("sha1");
}

// LAND-105 case B: the server stops while the merge agent works, and one started in a new clone lands both hand-ins.
fn land105_a_new_server_lands_taken_work_below_later_work(format: &str) {
    let mut remote = Remote::new(format);
    let (two, go, first, second) = taken_then_more(
        &mut remote,
        "printf 'from one and two\\n' > a.txt\n\
         echo '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\",\"structured_output\":{\"tests_run\":[{\"command\":\"good\",\"passed\":true}]},\"usage\":{\"input_tokens\":10,\"output_tokens\":5,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0}}'",
    );
    remote.serve_from_new_clone();
    fs::write(&go, "").unwrap();
    let state = state_once_answered(&remote, &two);
    for work in [&first, &second] {
        assert!(
            has_line(&state, &format!("Your hand-in of commit {work} landed:")),
            "{state}"
        );
    }
    assert_eq!(
        git(&remote.origin, &["show", "main:a.txt"]),
        "from one and two"
    );
    assert_eq!(
        git(&remote.origin, &["show", "main:b.txt"]),
        "from two again"
    );
}

#[unlabeled(
    "RemoteDoor::take_up_taken decides this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn land105_a_new_server_lands_taken_work_below_later_work_sha1() {
    land105_a_new_server_lands_taken_work_below_later_work("sha1");
}

#[unlabeled(
    "RemoteDoor::land, with AgentMerge::combine, decides this in the server, and the test kills it, so Pluck cannot count it"
)]
#[test]
fn land61_s1_a_clashing_agent_is_told_taken_and_state_says_landed_sha1() {
    land61_s1_a_clashing_agent_is_told_taken_and_state_says_landed("sha1");
}

// LAND-66 S4: on a Mac the helper runs no check, since its folder cannot see what a check reads,
// even where the checks are listed by a command, and a start keeps a folder a program sits in.
#[cfg(not(target_os = "linux"))]
fn land66_s4_a_mac_agent_runs_no_check(format: &str) {
    let mut remote = Remote::with_checks(
        format,
        "[checks_from]\nlist = \"echo marks; touch listed.txt\"\nrun = \"touch ran.txt\"\n",
    );
    remote.serve();
    let agent = remote.agent("claude/agent-mac", 60);
    // LAND-141: the helper never reads the checks here, so start says nothing false about them.
    let started = agent.ask("start");
    assert_eq!(started.code, 0, "{}", started.text);
    assert!(
        !started.text.contains("lists no checks"),
        "{}",
        started.text
    );
    let folder = agent.start();
    // LAND-72: the folder's origin is the repository's own remote, so the repository's scripts can fetch any branch from it.
    git(&remote.origin, &["branch", "elsewhere", "HEAD"]);
    git(&folder, &["fetch", "-q", "origin", "elsewhere"]);
    let said = agent.ask("check");
    assert_eq!(said.code, 1, "{}", said.text);
    assert!(!folder.join("ran.txt").exists(), "{}", said.text);
    assert!(!folder.join("listed.txt").exists(), "{}", said.text);
    // A program sitting in the folder keeps it, edits not yet committed included, as ADR-0018 says.
    fs::write(folder.join("draft.txt"), "not committed\n").unwrap();
    let mut sitting = Command::new("sleep")
        .arg("60")
        .current_dir(&folder)
        .spawn()
        .unwrap();
    let again = agent.ask("start");
    sitting.kill().unwrap();
    sitting.wait().unwrap();
    assert_ne!(again.code, 0, "{}", again.text);
    assert!(folder.join("draft.txt").exists(), "{}", again.text);

    // LAND-104: with no program in it, the draft not committed is at risk, so done and stop refuse, name it and keep it.
    for ask in ["done", "stop"] {
        let refused = agent.ask(ask);
        assert_eq!(refused.code, 1, "{ask}: {}", refused.text);
        assert!(refused.text.contains("draft.txt"), "{}", refused.text);
        assert!(folder.join("draft.txt").exists(), "{}", refused.text);
    }
    // LAND-104: the same once the helper ends with no word, as at a restart, and a new one is asked to start work.
    remote.stop_helper(&agent);
    remote.start_helper(&agent);
    let refused = agent.ask("start");
    assert_eq!(refused.code, 1, "{}", refused.text);
    assert!(refused.text.contains("draft.txt"), "{}", refused.text);
    assert!(folder.join("draft.txt").exists(), "{}", refused.text);
    // Committed, the draft is open work: start gives the same folder back, and done lands it.
    git(&folder, &["add", "draft.txt"]);
    git(&folder, &["commit", "-q", "-m", "draft"]);
    assert_eq!(agent.start(), folder);

    // LAND-69: once the work landed, the folder is taken away, unless a program still sits in it.
    let mut sitting = Command::new("sleep")
        .arg("60")
        .current_dir(&folder)
        .spawn()
        .unwrap();
    let landed = agent.ask("done");
    sitting.kill().unwrap();
    sitting.wait().unwrap();
    assert_eq!(landed.code, 0, "{}", landed.text);
    assert!(folder.join("draft.txt").exists(), "{}", landed.text);
    let folder = agent.start();
    fs::write(folder.join("next.txt"), "next\n").unwrap();
    git(&folder, &["add", "next.txt"]);
    git(&folder, &["commit", "-q", "-m", "next"]);
    // LAND-70: stop keeps a folder that holds work not handed in, and the helper still answers.
    let kept = agent.ask("stop");
    assert_eq!(kept.code, 1, "{}", kept.text);
    assert!(folder.join("next.txt").exists(), "{}", kept.text);
    let landed = agent.ask("done");
    assert_eq!(landed.code, 0, "{}", landed.text);
    assert!(!folder.exists(), "{}", landed.text);
    // LAND-70: once nothing waits, stop leaves nothing of the agent's behind and the helper ends.
    let root = folder.parent().unwrap().to_path_buf();
    let stopped = agent.ask("stop");
    assert_eq!(stopped.code, 0, "{}", stopped.text);
    let left: Vec<_> = fs::read_dir(&root)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name())
        .collect();
    assert!(left.is_empty(), "{left:?}");
    assert!(!agent.socket.exists(), "{}", stopped.text);
    assert_eq!(agent.ask("state").code, 2, "the helper still answers");
}

#[checks(landfall_door::client::render)]
#[test]
#[cfg(not(target_os = "linux"))]
fn land66_s4_a_mac_agent_runs_no_check_sha1() {
    land66_s4_a_mac_agent_runs_no_check("sha1");
}

/// Waits until the server's final answer to the hand-in on `branch` is on the remote, as a server that was down gives once it runs again, and gives the commit it landed as.
fn landed_late(remote: &Remote, branch: &str) -> String {
    let answers = format!("refs/landfall/answers/{branch}");
    let started = Instant::now();
    loop {
        let out = Command::new("git")
            .arg("-C")
            .arg(&remote.origin)
            .args(["log", "-1", "--format=%s%x00%b", &answers])
            .output()
            .unwrap();
        let shown = String::from_utf8_lossy(&out.stdout).to_string();
        if let Some(body) = shown.strip_prefix("landfall: answer\0") {
            let said: serde_json::Value = serde_json::from_str(body).unwrap();
            assert_eq!(said["answer"]["answer"], "landed", "{said}");
            return said["answer"]["commit"].as_str().unwrap().to_string();
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "no answer came on {branch}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

// LAND-82: an answer that comes after done stopped waiting is read when the agent next asks state, stop or wait, so the folder is settled.
fn land82_a_late_answer_settles_the_folder(format: &str) {
    let mut remote = Remote::new(format);
    remote.serve();
    // Each helper waits 2 seconds, since the server is down when they hand in.
    let agents: Vec<(Agent, PathBuf)> = ["ada", "cy", "di"]
        .iter()
        .map(|name| {
            let agent = remote.agent(&format!("claude/{name}"), 2);
            let folder = agent.start();
            commit(&folder, &format!("{name}.txt"), &format!("from {name}\n"));
            (agent, folder)
        })
        .collect();
    let [(ada, ada_folder), (cy, _), (di, _)] = &agents[..] else {
        unreachable!()
    };
    // LAND-145: a check run opens the helper's kept results, which stop must leave nothing of.
    #[cfg(target_os = "linux")]
    assert_eq!(ada.ask("check").code, 0);
    remote.stop_server();
    for (agent, _) in &agents {
        let said = agent.ask("done");
        assert_eq!(said.code, 2, "{}", said.text);
        assert!(
            said.text
                .contains("No Landfall server answered within 2 seconds"),
            "{}",
            said.text
        );
    }

    // LAND-82 S3: with no answer, the work stays open, state says the hand-in has no answer, and stop refuses.
    let said = ada.ask("state");
    assert!(
        said.text.contains("Your hand-in is in flight")
            && said.text.contains("Your work started from commit"),
        "{}",
        said.text
    );
    let said = ada.ask("stop");
    assert_eq!(said.code, 1, "{}", said.text);
    assert!(
        said.text.contains("holds commits not handed in"),
        "{}",
        said.text
    );

    remote.restart_server();
    landed_late(&remote, "claude/ada");
    let cy_landed = landed_late(&remote, "claude/cy");
    let di_landed = landed_late(&remote, "claude/di");

    // LAND-82 S1: stop reads the late answer, so the landed work is not open and stop takes the folder away.
    let said = ada.ask("stop");
    assert_eq!(said.code, 0, "{}", said.text);
    assert!(!ada_folder.exists(), "{}", said.text);
    // LAND-121: nothing of Ada's is left under the folders, on Linux its checkout beside the folder and, LAND-145, its kept results too.
    let mut left = vec![];
    let mut looking = vec![remote.place.join("folders")];
    while let Some(dir) = looking.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            if entry.file_name().to_string_lossy().contains("claude-ada") {
                left.push(entry.path());
            } else if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                looking.push(entry.path());
            }
        }
    }
    assert!(left.is_empty(), "left behind: {left:?}");

    // LAND-82 S2: state reads the late answer and says the work landed, with its own landing commit, and the next start begins from the landing.
    let said = cy.ask("state");
    assert!(
        said.text.contains(&format!(
            "Landed: your work is on the shared branch as commit {cy_landed}."
        )) && said.text.contains("You have no open work.")
            && !said.text.contains("in flight"),
        "{}",
        said.text
    );
    let folder = cy.start();
    git(
        &folder,
        &["merge-base", "--is-ancestor", &cy_landed, "HEAD"],
    );

    // A wait reads the late answer too, and tells of the agent's own landing at once.
    let said = di.ask("wait");
    assert!(
        said.text
            .contains(&format!("News: your work landed as commit {di_landed}.")),
        "{}",
        said.text
    );
}

#[checks(<landfall_results::SqliteResults as landfall_core::ResultStore>::take_away)]
#[test]
fn land82_a_late_answer_settles_the_folder_sha1() {
    land82_a_late_answer_settles_the_folder("sha1");
}

/// LAND-118: a remote whose address holds a token is never named with it, by the helper as it starts or by a request it cannot carry.
#[checks(landfall_door::branch::default_shared)]
#[test]
fn a_token_in_the_remote_s_address_is_never_printed() {
    let place = scratch();
    let clone = place.join("clone");
    fs::create_dir_all(&clone).unwrap();
    git(&clone, &["init", "-q", "-b", "claude/one"]);
    git(
        &clone,
        &[
            "remote",
            "add",
            "origin",
            "https://someone:ghp_SECRETTOKEN123@127.0.0.1:9/owner/repo.git",
        ],
    );
    let socket = Path::new("/tmp").join(format!(
        "lf-{}.sock",
        place.file_name().unwrap().to_string_lossy()
    ));
    let helper = |extra: &[&str]| {
        Command::new(LANDFALL)
            .current_dir(&clone)
            .arg("helper")
            .args(extra)
            .arg("--folders")
            .arg(place.join("folders"))
            .arg("--socket")
            .arg(&socket)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };

    // The helper that must ask the remote for its shared branch cannot reach it, and says so without the token.
    let refused = helper(&[]).wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success(), "{said}");
    assert!(said.contains("127.0.0.1"), "{said}");
    assert!(!said.contains("SECRETTOKEN"), "{said}");

    // A helper told its shared branch starts, and a start it cannot carry says so without the token.
    let mut serving = helper(&["--branch", "main"]);
    let mut first = String::new();
    BufReader::new(serving.stderr.as_mut().unwrap())
        .read_line(&mut first)
        .unwrap();
    assert!(first.contains("serving"), "{first}");
    let start = Command::new(LANDFALL)
        .args(["start", "--socket"])
        .arg(&socket)
        .output()
        .unwrap();
    serving.kill().unwrap();
    serving.wait().unwrap();
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&start.stdout),
        String::from_utf8_lossy(&start.stderr)
    );
    assert!(!start.status.success(), "{said}");
    assert!(said.contains("127.0.0.1"), "{said}");
    assert!(!said.contains("SECRETTOKEN"), "{said}");
}
