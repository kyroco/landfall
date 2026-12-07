// An agent on another machine makes the five requests on the command line,
// through its helper, with its own name and token (LAND-13). Each test runs a
// real server and real helpers as separate programs, on real repositories in
// both formats.
#![cfg(target_os = "linux")]

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use landfall_door::agents;

const LANDFALL: &str = env!("CARGO_BIN_EXE_landfall");
/// Written in a file the checks read and print, so a log that holds it holds a file's content.
const SECRET: &str = "content-only-the-folder-may-hold";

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
        "door-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A server for a repository in `format` that lists one check reading a.txt
/// and a file named `fixed`, and the programs started over it.
struct Stack {
    place: PathBuf,
    server: PathBuf,
    data: PathBuf,
    address: String,
    running: Vec<Child>,
    tokens: Vec<String>,
}

impl Stack {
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
            "[checks]\ngood = \"cat a.txt; cat fixed 2>/dev/null || true\"\n",
        )
        .unwrap();
        fs::write(source.join("a.txt"), format!("first {SECRET}\n")).unwrap();
        git(&source, &["add", "-A"]);
        git(&source, &["commit", "-q", "-m", "first"]);
        let server = place.join("server");
        git(&place, &["clone", "-q", "--bare", "source", "server"]);
        let data = place.join("data");
        let mut serving = Command::new(LANDFALL)
            .args(["serve", "--branch", "main", "--listen", "127.0.0.1:0"])
            .arg("--repo")
            .arg(&server)
            .arg("--data")
            .arg(&data)
            .stdout(Stdio::piped())
            .stderr(log(&place, "server"))
            .spawn()
            .unwrap();
        let mut first = String::new();
        BufReader::new(serving.stdout.take().unwrap())
            .read_line(&mut first)
            .unwrap();
        let address = first.trim().rsplit(' ').next().unwrap().to_string();
        Stack {
            place,
            server,
            data,
            address,
            running: vec![serving],
            tokens: vec![],
        }
    }

    /// Adds an agent through the same door the owner's commands use, and hands back its token.
    fn add(&mut self, name: &str) -> String {
        let token = agents::add(&self.data, name).unwrap();
        self.tokens.push(token.clone());
        token
    }

    /// Starts a helper for `name` with `token`, and hands back the agent's
    /// socket once the helper listens, or the helper's own output when it stopped.
    fn helper(&mut self, name: &str, token: &str) -> Result<Agent, Output> {
        let socket = self.place.join(format!("{name}.sock"));
        let mut helper = Command::new(LANDFALL)
            .args(["helper", "--server", &self.address, "--name", name])
            .arg("--folders")
            .arg(self.place.join(format!("folders-{name}")))
            .arg("--socket")
            .arg(&socket)
            .env("LANDFALL_TOKEN", token)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let started = Instant::now();
        while !socket.exists() {
            if helper.try_wait().unwrap().is_some() {
                return Err(helper.wait_with_output().unwrap());
            }
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "the helper never listened"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        // From here on the helper's log goes to a file, read with the server's at the end.
        let mut stderr = helper.stderr.take().unwrap();
        let mut file = fs::File::create(self.place.join(format!("helper-{name}.log"))).unwrap();
        std::thread::spawn(move || std::io::copy(&mut stderr, &mut file));
        self.running.push(helper);
        Ok(Agent { socket })
    }

    fn tip(&self) -> String {
        git(&self.server, &["rev-parse", "main"])
    }
}

impl Drop for Stack {
    fn drop(&mut self) {
        for child in &mut self.running {
            let _ = child.kill();
            let _ = child.wait();
        }
        // A helper stopped this way leaves its folders mounted, so they are let go here.
        let mounts = fs::read_to_string("/proc/mounts").unwrap_or_default();
        let place = self.place.to_string_lossy().into_owned();
        for point in mounts.lines().filter_map(|line| line.split(' ').nth(1)) {
            if point.starts_with(&place) {
                let _ = Command::new("umount").args(["-l", point]).status();
                let _ = Command::new("fusermount")
                    .args(["-u", "-z", point])
                    .status();
                let _ = Command::new("fusermount3")
                    .args(["-u", "-z", point])
                    .status();
            }
        }
    }
}

fn log(place: &Path, name: &str) -> fs::File {
    fs::File::create(place.join(format!("{name}.log"))).unwrap()
}

/// One agent's way to make requests: the socket of its helper.
struct Agent {
    socket: PathBuf,
}

/// What one command printed, on either stream, and how it ended.
struct Said {
    text: String,
    code: i32,
}

impl Agent {
    fn ask(&self, args: &[&str]) -> Said {
        let out = Command::new(LANDFALL)
            .args(args)
            .arg("--socket")
            .arg(&self.socket)
            .output()
            .unwrap();
        Said {
            text: format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
            code: out.status.code().unwrap(),
        }
    }

    /// Starts work and hands back the folder the answer names.
    fn start(&self) -> PathBuf {
        let said = self.ask(&["start"]);
        assert_eq!(said.code, 0, "{}", said.text);
        let folder = said
            .text
            .strip_prefix("Your folder is ")
            .and_then(|rest| rest.split(". It holds").next())
            .unwrap_or_else(|| panic!("start named no folder: {}", said.text));
        PathBuf::from(folder)
    }
}

/// A problem is told in one plain sentence first: what happened, then what to do.
fn assert_problem(said: &Said) {
    assert_ne!(said.code, 0, "{}", said.text);
    let first = said.text.lines().next().unwrap_or_default();
    assert!(
        (first.ends_with('.') || first.ends_with(':'))
            && first.contains(';')
            && !first.contains('{'),
        "a problem should be one sentence saying what happened and what to do next: {}",
        said.text
    );
}

fn commit(folder: &Path, file: &str, text: &str) {
    fs::write(folder.join(file), text).unwrap();
    git(folder, &["add", "-A"]);
    git(folder, &["commit", "-q", "-m", file]);
}

/// No token and no file's content appears in any log the server or a helper wrote.
fn assert_logs_clean(stack: &Stack) {
    for entry in fs::read_dir(&stack.place).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "log") {
            let text = fs::read_to_string(&path).unwrap();
            assert!(
                !text.contains(SECRET),
                "{} holds a file's content: {text}",
                path.display()
            );
            for token in &stack.tokens {
                assert!(
                    !text.contains(token),
                    "{} holds a token: {text}",
                    path.display()
                );
            }
        }
    }
}

fn five_requests(format: &str) {
    let mut stack = Stack::new(format);
    let (ada_token, bob_token) = (stack.add("ada"), stack.add("bob"));
    let ada = stack.helper("ada", &ada_token).unwrap();
    let bob = stack.helper("bob", &bob_token).unwrap();
    let first = stack.tip();

    // Start work gives a folder holding the newest shared branch, and names the checks.
    let said = ada.ask(&["start"]);
    assert!(said.text.contains("Its checks: good."), "{}", said.text);
    let ada_folder = ada.start();
    assert_eq!(git(&ada_folder, &["rev-parse", "HEAD"]), first);
    assert_eq!(
        fs::read_to_string(ada_folder.join("a.txt")).unwrap(),
        format!("first {SECRET}\n")
    );

    // Run a check: it runs once, and then is known.
    commit(&ada_folder, "a.txt", &format!("ada {SECRET}\n"));
    let said = ada.ask(&["check", "good"]);
    assert_eq!(said.code, 0, "{}", said.text);
    assert!(said.text.contains("passed good\n"), "{}", said.text);
    assert!(
        ada.ask(&["check"])
            .text
            .contains("passed good (already known, nothing ran)")
    );

    // Wait for news: ada hears at once when bob changes a file the same check reads.
    let bob_folder = bob.start();
    commit(&bob_folder, "fixed", "bob\n");
    let waiting = {
        let socket = ada.socket.clone();
        std::thread::spawn(move || Agent { socket }.ask(&["wait"]))
    };
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(bob.ask(&["check", "good"]).code, 0);
    let heard = waiting.join().unwrap();
    assert_eq!(heard.code, 0, "{}", heard.text);
    assert!(
        heard
            .text
            .contains("News: you and bob are each changing files that check good reads."),
        "{}",
        heard.text
    );

    // What is the state: the shared commit, ada's own work, bob's open work and the check they share, and GitHub's copy.
    let said = ada.ask(&["state"]);
    assert_eq!(said.code, 0, "{}", said.text);
    for line in [
        format!("The shared branch is at commit {first}."),
        format!("Your work started from commit {first}, and nothing has landed since."),
        "bob has open work, and you are both changing files these checks read: good.".to_string(),
        "No copy to GitHub is set.".to_string(),
    ] {
        assert!(
            said.text.contains(&line),
            "state lacks {line:?}: {}",
            said.text
        );
    }

    // I am done: ada's commits cross to the server and land.
    let said = ada.ask(&["done"]);
    assert_eq!(said.code, 0, "{}", said.text);
    let ada_landed = stack.tip();
    assert!(
        said.text.contains(&format!("as commit {ada_landed}")),
        "{}",
        said.text
    );
    assert_eq!(
        git(&stack.server, &["show", &format!("{ada_landed}:a.txt")]),
        format!("ada {SECRET}")
    );

    // Bob's helper started before ada landed, so its check runs on a merge it was sent the commits of.
    let said = bob.ask(&["done"]);
    assert_eq!(said.code, 0, "{}", said.text);
    let bob_landed = stack.tip();
    assert_ne!(bob_landed, ada_landed);
    assert_eq!(
        git(&stack.server, &["show", &format!("{bob_landed}:fixed")]),
        "bob"
    );
    let said = bob.ask(&["state"]);
    assert!(
        said.text
            .contains(&format!("The shared branch is at commit {bob_landed}.")),
        "{}",
        said.text
    );
    assert!(
        said.text
            .contains("You have no open work.\nNo other agent has open work."),
        "{}",
        said.text
    );

    assert_logs_clean(&stack);
}

#[test]
fn an_agent_makes_the_five_requests_on_the_command_line_sha1() {
    five_requests("sha1");
}

#[test]
fn an_agent_makes_the_five_requests_on_the_command_line_sha256() {
    five_requests("sha256");
}

fn tokens_and_problems(format: &str) {
    let mut stack = Stack::new(format);
    let (ada_token, bob_token) = (stack.add("ada"), stack.add("bob"));

    // No token, a wrong token, and the other agent's token are all refused before anything starts.
    for token in ["", "landfall_wrong", bob_token.as_str()] {
        let stopped = stack
            .helper("ada", token)
            .err()
            .expect("the helper should be refused");
        let said = Said {
            text: String::from_utf8_lossy(&stopped.stderr).into_owned(),
            code: stopped.status.code().unwrap(),
        };
        assert!(
            said.text.contains("refused this agent's token"),
            "{}",
            said.text
        );
        assert_problem(&said);
    }
    assert!(!stack.place.join("folders-ada").exists());

    // A request with no helper behind it says how to start one.
    let nobody = Agent {
        socket: stack.place.join("nobody.sock"),
    };
    assert_problem(&nobody.ask(&["state"]));

    let ada = stack.helper("ada", &ada_token).unwrap();
    let bob = stack.helper("bob", &bob_token).unwrap();
    assert_problem(&ada.ask(&["check"]));
    let ada_folder = ada.start();
    assert_problem(&ada.ask(&["done"]));
    let bob_folder = bob.start();

    // A clash is told as a problem, and the shared branch stays where ada's work put it.
    commit(&ada_folder, "a.txt", "ada\n");
    commit(&bob_folder, "a.txt", "bob\n");
    assert_eq!(ada.ask(&["done"]).code, 0);
    let ada_landed = stack.tip();
    let said = bob.ask(&["done"]);
    assert!(said.text.contains("in a.txt"), "{}", said.text);
    assert_problem(&said);
    assert_eq!(stack.tip(), ada_landed);

    // A token taken away is refused at once and changes nothing, and the other agent keeps working.
    let ada_folder = ada.start();
    commit(&ada_folder, "b.txt", "more\n");
    assert!(agents::take_away(&stack.data, "ada").unwrap());
    let said = ada.ask(&["done"]);
    assert!(
        said.text.contains("refused this agent's token"),
        "{}",
        said.text
    );
    assert_problem(&said);
    assert_eq!(stack.tip(), ada_landed);
    let bob_folder = bob.start();
    commit(&bob_folder, "c.txt", "bob\n");
    let said = bob.ask(&["done"]);
    assert_eq!(said.code, 0, "{}", said.text);
    assert_ne!(stack.tip(), ada_landed);

    assert_logs_clean(&stack);
}

#[test]
fn tokens_are_each_agents_own_and_problems_say_what_to_do_sha1() {
    tokens_and_problems("sha1");
}

#[test]
fn tokens_are_each_agents_own_and_problems_say_what_to_do_sha256() {
    tokens_and_problems("sha256");
}
