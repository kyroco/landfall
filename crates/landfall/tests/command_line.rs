// An agent on another machine makes the five requests on the command line or
// as MCP tools, through its helper, with its own name and token (LAND-13,
// LAND-14), on a server its owner started and gave agents to with the owner's
// commands (LAND-15). Each test runs a real server and real helpers as
// separate programs, on real repositories in both formats, and each agent's
// requests go one way on SHA-1 and the other on SHA-256, held to the same words.
#![cfg(target_os = "linux")]

mod released;

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const LANDFALL: &str = env!("CARGO_BIN_EXE_landfall");
const SERVER: &str = env!("CARGO_BIN_EXE_landfall-server");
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
/// and a file named `fixed`, which fails only when files `p` and `q` are both
/// there, and the programs started over it.
struct Stack {
    place: PathBuf,
    server: PathBuf,
    data: PathBuf,
    address: String,
    serving: Child,
    helpers: HashMap<String, Child>,
    tokens: Vec<String>,
    /// The home folders of agents' machines connected with the one connect command.
    connected: Vec<PathBuf>,
}

impl Stack {
    fn new(format: &str) -> Self {
        Stack::with_checks(format, |_| {
            "[checks]\ngood = \"cat a.txt; cat fixed 2>/dev/null || true; ! { test -e p && test -e q; }\"\n".to_string()
        })
    }

    /// A server for a repository in `format` whose landfall.toml `checks` writes, given the test's own folder.
    fn with_checks(format: &str, checks: impl Fn(&Path) -> String) -> Self {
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
        fs::write(source.join("landfall.toml"), checks(&place)).unwrap();
        fs::write(source.join("a.txt"), format!("first {SECRET}\n")).unwrap();
        git(&source, &["add", "-A"]);
        git(&source, &["commit", "-q", "-m", "first"]);
        let server = place.join("server");
        git(&place, &["clone", "-q", "--bare", "source", "server"]);
        // Run in the repository, the server keeps its data in it.
        let data = server.join("landfall");
        let (serving, address) = serve(&place, "127.0.0.1:0", "server");
        Stack {
            place,
            server,
            data,
            address,
            serving,
            helpers: HashMap::new(),
            tokens: vec![],
            connected: vec![],
        }
    }

    /// Stops the server and starts it again at the same address with the same
    /// data, and waits until the helpers of `agents` have found it.
    fn restart_server(&mut self, agents: &[&str]) {
        let _ = self.serving.kill();
        let _ = self.serving.wait();
        let listen = self.address.trim_start_matches("http://").to_string();
        let (serving, _) = serve(&self.place, &listen, "server-again");
        self.serving = serving;
        let started = Instant::now();
        loop {
            let log = fs::read_to_string(self.place.join("server-again.log")).unwrap_or_default();
            if agents
                .iter()
                .all(|agent| log.contains(&format!("{agent}'s helper started")))
            {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "the helpers never found the server again: {log}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Stops the helper of `name` at once, as a machine that lost it would.
    fn kill(&mut self, name: &str) {
        let mut helper = self.helpers.remove(name).unwrap();
        helper.kill().unwrap();
        helper.wait().unwrap();
    }

    /// The server's one token, which every agent uses with its own name, made with the owner's command the first time.
    fn token(&mut self) -> String {
        if let Some(token) = self.tokens.last() {
            return token.clone();
        }
        self.new_token()
    }

    /// Makes the server a new token with the owner's command, and hands back the token it left for the owner.
    fn new_token(&mut self) -> String {
        let said = owner(&self.server, &["new-token"]);
        assert_eq!(said.code, 0, "{}", said.text);
        let token = handed(&said);
        self.tokens.push(token.clone());
        token
    }

    /// Starts a helper for `name` with `token`, and hands back the agent's
    /// socket once the helper listens, or the helper's own output when it stopped.
    fn helper(&mut self, name: &str, token: &str) -> Result<Agent, Output> {
        let place = self.place.clone();
        self.helper_in(name, token, &place, Path::new("folders"))
    }

    /// Starts a helper whose working folder is `dir`, as when an agent connects from a shell there.
    fn helper_in(
        &mut self,
        name: &str,
        token: &str,
        dir: &Path,
        folders: &Path,
    ) -> Result<Agent, Output> {
        let address = self.address.clone();
        self.helper_with(name, token, dir, folders, &address)
    }

    /// Starts a helper for `name` that reaches the server at `address`.
    fn helper_at(&mut self, name: &str, token: &str, address: &str) -> Result<Agent, Output> {
        let place = self.place.clone();
        self.helper_with(name, token, &place, Path::new("folders"), address)
    }

    fn helper_with(
        &mut self,
        name: &str,
        token: &str,
        dir: &Path,
        folders: &Path,
        address: &str,
    ) -> Result<Agent, Output> {
        let socket = self.place.join(format!("{name}.sock"));
        // A helper killed before leaves its socket behind, and the new one is waited for.
        let _ = fs::remove_file(&socket);
        // Every helper shares one folders' root, as agents on one machine do by default, given
        // relative to where the helper starts, as a person types it.
        let mut helper = Command::new(LANDFALL)
            .current_dir(dir)
            .args(["helper", "--server", address, "--name", name])
            .arg("--folders")
            .arg(folders)
            .arg("--socket")
            .arg(&socket)
            .env("LANDFALL_TOKEN", token)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // The helper says it is serving once the server took its token; a refused one stops instead.
        let mut stderr = BufReader::new(helper.stderr.take().unwrap());
        let mut said = String::new();
        loop {
            let mut line = String::new();
            if stderr.read_line(&mut line).unwrap() == 0 {
                let status = helper.wait().unwrap();
                return Err(Output {
                    status,
                    stdout: vec![],
                    stderr: said.into_bytes(),
                });
            }
            said.push_str(&line);
            if line.starts_with("landfall helper: serving") {
                break;
            }
        }
        // From here on the helper's log goes to a file, read with the server's at the end.
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.place.join(format!("helper-{name}.log")))
            .unwrap();
        file.write_all(said.as_bytes()).unwrap();
        std::thread::spawn(move || std::io::copy(&mut stderr, &mut file));
        // A helper already running for this agent must stop by itself once the new one has started.
        if let Some(mut old) = self.helpers.insert(name.to_string(), helper) {
            let started = Instant::now();
            while old.try_wait().unwrap().is_none() {
                assert!(
                    started.elapsed() < Duration::from_secs(30),
                    "the old helper of {name} kept running after a new one started"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        Ok(Agent { socket, mcp: false })
    }

    fn tip(&self) -> String {
        git(&self.server, &["rev-parse", "main"])
    }
}

impl Drop for Stack {
    fn drop(&mut self) {
        for child in self.helpers.values_mut().chain([&mut self.serving]) {
            let _ = child.kill();
            let _ = child.wait();
        }
        // A helper the connect command started runs on by itself, so it is stopped by its process id.
        for home in &self.connected {
            if let Ok(pid) = fs::read_to_string(home.join(".landfall").join("helper.pid")) {
                let _ = Command::new("kill").arg(pid.trim()).status();
            }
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

/// Starts a server with its defaults in the repository `place/server`,
/// listening at `listen` and logging to the file named `name`, and hands back its address.
fn serve(place: &Path, listen: &str, name: &str) -> (Child, String) {
    let (serving, said) = serve_in(&place.join("server"), listen, log(place, name));
    let address = said
        .lines()
        .next()
        .unwrap()
        .rsplit(' ')
        .next()
        .unwrap()
        .to_string();
    (serving, address)
}

/// Starts `landfall-server serve` in `folder`, and hands back the server and what it said on starting.
fn serve_in(folder: &Path, listen: &str, log: fs::File) -> (Child, String) {
    let mut serving = Command::new(SERVER)
        .current_dir(folder)
        .args(["serve", "--listen", listen])
        .stdout(Stdio::piped())
        .stderr(log)
        .spawn()
        .unwrap();
    let mut said = String::new();
    let mut out = BufReader::new(serving.stdout.take().unwrap());
    // The server says how to connect an agent last.
    while !said.contains("sh -s -- connect") {
        assert_ne!(
            out.read_line(&mut said).unwrap(),
            0,
            "the server stopped: {said}"
        );
    }
    (serving, said)
}

/// The token new-token left in a file only the owner may read, never on screen.
fn handed(said: &Said) -> String {
    assert!(!said.text.contains("landfall_"), "{}", said.text);
    let file = said
        .text
        .split_whitespace()
        .map(|word| word.trim_end_matches([',', '.']))
        .find(|word| word.ends_with("/token-line"))
        .unwrap_or_else(|| panic!("new-token named no file: {}", said.text));
    assert_eq!(
        fs::metadata(file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    fs::read_to_string(file)
        .unwrap()
        .trim()
        .strip_prefix("LANDFALL_TOKEN=")
        .unwrap()
        .to_string()
}

/// Runs one of the owner's commands in `folder`.
fn owner(folder: &Path, args: &[&str]) -> Said {
    Command::new(SERVER)
        .current_dir(folder)
        // No test holds a key for GitHub, whatever the machine running the tests has.
        .env_remove("LANDFALL_GITHUB_TOKEN")
        .args(args)
        .output()
        .unwrap()
        .into()
}

/// One agent's way to make requests: the socket of its helper, and whether it
/// asks with `landfall mcp` as an MCP client would, in place of the command line.
#[derive(Clone)]
struct Agent {
    socket: PathBuf,
    mcp: bool,
}

/// What one command printed, on either stream, and how it ended.
struct Said {
    text: String,
    code: i32,
}

impl From<Output> for Said {
    fn from(out: Output) -> Self {
        Said {
            text: format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
            code: out.status.code().unwrap(),
        }
    }
}

impl Agent {
    fn by_mcp(self, mcp: bool) -> Self {
        Agent { mcp, ..self }
    }

    fn ask(&self, args: &[&str]) -> Said {
        if self.mcp {
            let (tool, arguments) = match args {
                ["start"] => ("start_work", serde_json::json!({})),
                ["check"] => ("run_check", serde_json::json!({})),
                ["check", name] => ("run_check", serde_json::json!({"name": name})),
                ["done"] => ("done", serde_json::json!({})),
                ["state"] => ("state", serde_json::json!({})),
                ["wait"] => ("wait_for_news", serde_json::json!({})),
                _ => panic!("no tool for {args:?}"),
            };
            let result = self.mcp(
                "tools/call",
                serde_json::json!({"name": tool, "arguments": arguments}),
            );
            let content = &result["content"];
            assert_eq!(content.as_array().unwrap().len(), 1, "{result}");
            assert_eq!(content[0]["type"], "text", "{result}");
            return Said {
                text: content[0]["text"].as_str().unwrap().to_string(),
                code: i32::from(result["isError"].as_bool().unwrap()),
            };
        }
        Command::new(LANDFALL)
            .args(args)
            .arg("--socket")
            .arg(&self.socket)
            .output()
            .unwrap()
            .into()
    }

    /// Starts `landfall mcp`, opens an MCP session as a client does, sends one
    /// request, and hands back its result.
    fn mcp(&self, method: &str, params: serde_json::Value) -> serde_json::Value {
        let mut mcp = Command::new(LANDFALL)
            .arg("mcp")
            .arg("--socket")
            .arg(&self.socket)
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
        assert!(
            hello["result"]["capabilities"]["tools"].is_object(),
            "{hello}"
        );
        send(serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        send(serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": method, "params": params}));
        drop(send);
        line.clear();
        from.read_line(&mut line).unwrap();
        drop(to);
        assert!(mcp.wait().unwrap().success());
        let answer: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(answer["id"], 2, "{answer}");
        answer["result"].clone()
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
        assert!(Path::new(folder).is_absolute(), "{}", said.text);
        PathBuf::from(folder)
    }

    /// Drops the commits of work that did not land, as the refused start says to, and starts work again.
    fn start_over(&self) -> PathBuf {
        let said = self.ask(&["start"]);
        assert_problem(&said);
        let (folder, rest) = said
            .text
            .strip_prefix("Your folder ")
            .and_then(|rest| rest.split_once(" holds commits that are not handed in"))
            .unwrap_or_else(|| panic!("the refused start named no folder: {}", said.text));
        let drop = rest
            .split("drop them with ")
            .nth(1)
            .and_then(|rest| rest.split(" in the folder").next())
            .unwrap_or_else(|| panic!("the refused start said no way to drop them: {}", said.text));
        let args: Vec<&str> = drop.split(' ').collect();
        assert_eq!(args[0], "git", "{}", said.text);
        git(Path::new(folder), &args[1..]);
        self.start()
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
    let connected = stack
        .connected
        .iter()
        .map(|home| home.join(".landfall").join("helper.log"));
    for path in fs::read_dir(&stack.place)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .chain(connected)
    {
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
    let (ada_token, bob_token) = (stack.token(), stack.token());
    // Ada makes every request as MCP tools on SHA-256 and on the command line on SHA-1, and bob the other way.
    let ada_mcp = format == "sha256";
    let ada = stack.helper("ada", &ada_token).unwrap().by_mcp(ada_mcp);
    let bob = stack.helper("bob", &bob_token).unwrap().by_mcp(!ada_mcp);
    let first = stack.tip();

    // The five requests are the five tools.
    let listed = ada
        .clone()
        .by_mcp(true)
        .mcp("tools/list", serde_json::json!({}));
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
        let ada = ada.clone();
        std::thread::spawn(move || ada.ask(&["wait"]))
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

    // Bob sees that ada's work landed since his started.
    let said = bob.ask(&["state"]);
    assert!(
        said.text.contains(&format!(
            "Your work started from commit {first}, and 1 landing came since."
        )),
        "{}",
        said.text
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
    // The same request both ways, with nothing changed between, gives the same answer.
    let other = bob.clone().by_mcp(ada_mcp).ask(&["state"]);
    assert_eq!((other.text, other.code), (said.text, said.code));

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
    let (ada_token, bob_token) = (stack.token(), stack.token());

    // No token and a wrong token are refused before anything starts.
    for token in ["", "landfall_wrong"] {
        let said: Said = stack
            .helper("ada", token)
            .err()
            .expect("the helper should be refused")
            .into();
        assert!(
            said.text.contains("refused this agent's token"),
            "{}",
            said.text
        );
        assert_problem(&said);
    }
    assert!(!stack.place.join("folders").exists());

    // A request with no token that claims a huge body is refused, and the server keeps answering.
    let mut huge =
        std::net::TcpStream::connect(stack.address.trim_start_matches("http://")).unwrap();
    huge.write_all(
        b"POST /ask HTTP/1.1\r\nHost: landfall\r\nContent-Length: 4611686018427387904\r\n\r\n",
    )
    .unwrap();
    let mut status = String::new();
    BufReader::new(&huge).read_line(&mut status).unwrap();
    // 413, not 401: the size is refused before the token is looked at.
    assert!(status.starts_with("HTTP/1.1 413"), "{status}");
    // The server reads no more of that body: what the sender goes on sending ends the connection.
    huge.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut line = vec![b'x'; 1022];
    line.extend_from_slice(b"\r\n");
    for _ in 0..(9 << 10) {
        if huge.write_all(&line).is_err() {
            break;
        }
    }
    let mut rest = Vec::new();
    // A close may come as a reset, since the server leaves bytes unread; a wait that ran out means it stayed open.
    if let Err(e) = std::io::Read::read_to_end(&mut huge, &mut rest) {
        assert_eq!(
            e.kind(),
            std::io::ErrorKind::ConnectionReset,
            "the server should close the connection: {e}"
        );
    }

    // A request with no helper behind it says how to start one, as a tool the same as on the command line.
    let nobody = Agent {
        socket: stack.place.join("nobody.sock"),
        mcp: false,
    };
    let said = nobody.ask(&["state"]);
    assert_problem(&said);
    let other = nobody.by_mcp(true).ask(&["state"]);
    assert_eq!(other.text, said.text);
    assert_ne!(other.code, 0);

    // Ada makes every request as MCP tools on SHA-256 and on the command line on SHA-1, and bob the other way.
    let ada_mcp = format == "sha256";
    let ada = stack.helper("ada", &ada_token).unwrap().by_mcp(ada_mcp);
    let bob = stack.helper("bob", &bob_token).unwrap().by_mcp(!ada_mcp);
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
    // Ada hears of bob's work, which did not land, and is not told it landed.
    let said = ada.ask(&["state"]);
    assert!(
        said.text
            .contains("the work of bob changed the same lines in a.txt")
            && !said.text.contains("landed work of bob"),
        "{}",
        said.text
    );

    // A check that fails only on both works together keeps bob's off, and ada is not told bob's landed.
    let ada_folder = ada.start();
    let bob_folder = bob.start_over();
    commit(&ada_folder, "p", "ada\n");
    commit(&bob_folder, "q", "bob\n");
    assert_eq!(ada.ask(&["done"]).code, 0);
    let ada_landed = stack.tip();
    let said = bob.ask(&["done"]);
    assert!(said.text.contains("check good failed"), "{}", said.text);
    assert_problem(&said);
    let said = ada.ask(&["state"]);
    assert!(
        said.text
            .contains("check good failed on your work together with the work of bob")
            && !said.text.contains("landed work of bob"),
        "{}",
        said.text
    );

    // Starting work while a program sits inside the folder says to leave it, keeps the folder, and works once it has left.
    let mut shell = Command::new("sleep")
        .arg("120")
        .current_dir(&ada_folder)
        .spawn()
        .unwrap();
    let said = ada.ask(&["start"]);
    assert!(
        said.text.contains("in use by a program inside it")
            && said.text.contains("leave the folder"),
        "{}",
        said.text
    );
    assert_problem(&said);
    assert_eq!(fs::read_to_string(ada_folder.join("p")).unwrap(), "ada\n");
    shell.kill().unwrap();
    shell.wait().unwrap();

    // A new token refuses the old one at once and changes nothing, and an agent given the new one works on.
    let ada_folder = ada.start();
    commit(&ada_folder, "b.txt", "more\n");
    let new_token = stack.new_token();
    assert_ne!(new_token, ada_token);
    let said = ada.ask(&["done"]);
    assert!(
        said.text.contains("refused this agent's token"),
        "{}",
        said.text
    );
    // Once the helper has heard the refusal itself, it stays, so the agent is still told what to do.
    let started = Instant::now();
    while !fs::read_to_string(stack.place.join("helper-ada.log"))
        .unwrap()
        .contains("the server refused this agent's token")
    {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the helper never heard the refusal"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    let said = ada.ask(&["done"]);
    assert!(
        said.text.contains("refused this agent's token"),
        "{}",
        said.text
    );
    assert_problem(&said);
    assert_eq!(stack.tip(), ada_landed);
    stack.kill("bob");
    let bob = stack.helper("bob", &new_token).unwrap().by_mcp(!ada_mcp);
    let bob_folder = bob.start_over();
    commit(&bob_folder, "c.txt", "bob\n");
    let said = bob.ask(&["done"]);
    assert_eq!(said.code, 0, "{}", said.text);
    assert_ne!(stack.tip(), ada_landed);

    assert_logs_clean(&stack);
}

#[test]
fn one_token_lets_agents_in_and_problems_say_what_to_do_sha1() {
    tokens_and_problems("sha1");
}

#[test]
fn one_token_lets_agents_in_and_problems_say_what_to_do_sha256() {
    tokens_and_problems("sha256");
}

fn helpers_and_servers_start_again(format: &str) {
    let mut stack = Stack::new(format);
    let (ada_token, bob_token) = (stack.token(), stack.token());

    // A token file that cannot be read is a problem that says what to do.
    let said: Said = Command::new(LANDFALL)
        .args(["helper", "--server", &stack.address, "--name", "ada"])
        .arg("--token-file")
        .arg(stack.place.join("no-such-token"))
        .output()
        .unwrap()
        .into();
    assert_problem(&said);

    let mut ada = stack.helper("ada", &ada_token).unwrap();

    // A second helper whose socket cannot be opened says what to do, and leaves the working one alone.
    fs::write(stack.place.join("a-file"), "").unwrap();
    let said: Said = Command::new(LANDFALL)
        .current_dir(&stack.place)
        .args(["helper", "--server", &stack.address, "--name", "ada"])
        .args(["--folders", "folders", "--socket", "a-file/ada.sock"])
        .env("LANDFALL_TOKEN", &ada_token)
        .output()
        .unwrap()
        .into();
    assert_problem(&said);
    let said = ada.ask(&["start"]);
    assert_eq!(said.code, 0, "{}", said.text);
    let bob = stack.helper("bob", &bob_token).unwrap();
    // Two agents on one machine start work at the same moment, and each gets its folder.
    let starting = {
        let bob = bob.clone();
        std::thread::spawn(move || bob.start())
    };
    let ada_folder = ada.start();
    let bob_folder = starting.join().unwrap();

    // A landfall.toml that cannot be read is a problem that says what to do, and no log quotes it.
    fs::write(
        ada_folder.join("landfall.toml"),
        format!("[checks {SECRET}\n"),
    )
    .unwrap();
    assert_problem(&ada.ask(&["check"]));
    git(&ada_folder, &["checkout", "landfall.toml"]);

    // Bob changes no file the check reads, so ada shares no check with him.
    commit(&bob_folder, "c.txt", "bob\n");
    assert_eq!(bob.ask(&["check", "good"]).code, 0);
    let said = ada.ask(&["state"]);
    assert!(
        said.text
            .contains("bob has open work, and shares no check with you."),
        "{}",
        said.text
    );

    // Both make the same change: bob's check is answered from ada's pass, and they still hear of each other.
    commit(&ada_folder, "a.txt", "same\n");
    assert!(ada.ask(&["check", "good"]).text.contains("passed good\n"));
    commit(&bob_folder, "a.txt", "same\n");
    let said = bob.ask(&["check", "good"]);
    assert!(said.text.contains("already known"), "{}", said.text);
    let said = ada.ask(&["state"]);
    assert!(
        said.text.contains(
            "bob has open work, and you are both changing files these checks read: good."
        ),
        "{}",
        said.text
    );

    // A helper lost while the agent waits says so, and one started again still hands in the folder's commits.
    let waiting = {
        let ada = ada.clone();
        std::thread::spawn(move || ada.ask(&["wait"]))
    };
    std::thread::sleep(Duration::from_millis(500));
    stack.kill("ada");
    assert_problem(&waiting.join().unwrap());
    // As after a restart, the folder is a plain empty folder, and the new helper starts from a shell sitting in it.
    assert!(
        Command::new("umount")
            .arg("-l")
            .arg(&ada_folder)
            .status()
            .unwrap()
            .success()
    );
    let folders = stack.place.join("folders");
    ada = stack
        .helper_in("ada", &ada_token, &ada_folder, &folders)
        .unwrap();
    let said = ada.ask(&["done"]);
    assert_eq!(said.code, 0, "{}", said.text);
    assert_eq!(
        git(&stack.server, &["show", &format!("{}:a.txt", stack.tip())]),
        "same"
    );

    // A second helper for bob takes over, and the first stops saying what to do.
    let bob = stack.helper("bob", &bob_token).unwrap();
    let started = Instant::now();
    let stopped = loop {
        let log = fs::read_to_string(stack.place.join("helper-bob.log")).unwrap();
        if let Some(line) = log.lines().find(|line| line.starts_with("Another helper")) {
            break line.to_string();
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the first helper did not say why it stopped: {log}"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_problem(&Said {
        text: stopped,
        code: 2,
    });

    // The server started again: the helpers find it, and new work starts and lands.
    stack.restart_server(&["ada", "bob"]);
    let ada_folder = ada.start();
    commit(&ada_folder, "d.txt", "after\n");
    let said = ada.ask(&["done"]);
    assert_eq!(said.code, 0, "{}", said.text);
    assert_eq!(bob.ask(&["state"]).code, 0);

    // A start that fails after the folder is made names the folder each time, with the server's reason on lines of its own.
    let edit = stack.place.join("edit");
    git(&stack.place, &["clone", "-q", "server", "edit"]);
    commit(&edit, "landfall.toml", &format!("[checks {SECRET}\n"));
    git(&edit, &["push", "-q", "origin", "HEAD:main"]);
    for _ in 0..2 {
        let said = ada.ask(&["start"]);
        assert_problem(&said);
        assert!(
            said.text
                .lines()
                .nth(1)
                .is_some_and(|line| line.starts_with("    "))
                && said.text.contains("Your new folder is "),
            "{}",
            said.text
        );
    }

    assert_logs_clean(&stack);
}

#[test]
fn helpers_and_servers_start_again_sha1() {
    helpers_and_servers_start_again("sha1");
}

#[test]
fn helpers_and_servers_start_again_sha256() {
    helpers_and_servers_start_again("sha256");
}

/// What "what is the state" says, without the news that came with it.
fn state(agent: &Agent) -> String {
    let said = agent.ask(&["state"]);
    assert_eq!(said.code, 0, "{}", said.text);
    said.text
        .lines()
        .take_while(|line| !line.starts_with("News:"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn open_work_outlives_a_restart(format: &str) {
    let mut stack = Stack::new(format);
    let (ada_token, bob_token, cy_token) = (stack.token(), stack.token(), stack.token());
    let ada = stack.helper("ada", &ada_token).unwrap();
    let bob = stack.helper("bob", &bob_token).unwrap();
    let cy = stack.helper("cy", &cy_token).unwrap();

    // Ada and bob each change a file that check good reads, so they share it.
    let ada_folder = ada.start();
    let bob_folder = bob.start();
    commit(&ada_folder, "a.txt", &format!("ada {SECRET}\n"));
    commit(&bob_folder, "fixed", "bob\n");
    assert_eq!(ada.ask(&["check", "good"]).code, 0);
    assert_eq!(bob.ask(&["check", "good"]).code, 0);

    // Other work lands after they started.
    let cy_folder = cy.start();
    commit(&cy_folder, "c.txt", "cy\n");
    let said = cy.ask(&["done"]);
    assert_eq!(said.code, 0, "{}", said.text);

    // Start work again with commits not handed in keeps the folder, and says so in one sentence.
    let head = git(&ada_folder, &["rev-parse", "HEAD"]);
    let said = ada.ask(&["start"]);
    assert_problem(&said);
    assert!(
        said.text.contains("not handed in") && !said.text.contains("Your new folder"),
        "{}",
        said.text
    );
    assert_eq!(git(&ada_folder, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        fs::read_to_string(ada_folder.join("a.txt")).unwrap(),
        format!("ada {SECRET}\n")
    );

    // The state each agent sees is the same after the server starts again.
    let (ada_before, bob_before) = (state(&ada), state(&bob));
    assert!(
        ada_before.contains("1 landing came since")
            && ada_before.contains(
                "bob has open work, and you are both changing files these checks read: good."
            ),
        "{ada_before}"
    );
    stack.restart_server(&["ada", "bob", "cy"]);
    assert_eq!(state(&ada), ada_before);
    assert_eq!(state(&bob), bob_before);

    // Each agent's work lands after the restart, by the same rules as before it.
    let said = ada.ask(&["done"]);
    assert_eq!(said.code, 0, "{}", said.text);
    let ada_landed = stack.tip();
    assert_eq!(
        git(&stack.server, &["show", &format!("{ada_landed}:a.txt")]),
        format!("ada {SECRET}")
    );
    assert_eq!(
        git(&stack.server, &["show", &format!("{ada_landed}:c.txt")]),
        "cy"
    );
    let said = bob.ask(&["done"]);
    assert_eq!(said.code, 0, "{}", said.text);
    assert_eq!(
        git(&stack.server, &["show", &format!("{}:fixed", stack.tip())]),
        "bob"
    );

    // Work that landed is handed in, so start work gives a new folder.
    let said = ada.ask(&["start"]);
    assert_eq!(said.code, 0, "{}", said.text);

    assert_logs_clean(&stack);
}

fn an_owner_starts_landfall_on_a_repository(format: &str) {
    // A repository someone already works in, with no Landfall settings.
    let place = scratch();
    let repo = place.join("repo");
    fs::create_dir_all(repo.join("docs")).unwrap();
    git(
        &repo,
        &[
            "init",
            "-q",
            "-b",
            "main",
            &format!("--object-format={format}"),
        ],
    );
    commit(&repo, "a.txt", &format!("first {SECRET}\n"));

    // The server starts with working defaults, run from any folder of the repository.
    let (serving, said) = serve_in(&repo.join("docs"), "127.0.0.1:0", log(&place, "server"));
    let address = said
        .lines()
        .next()
        .unwrap()
        .rsplit(' ')
        .next()
        .unwrap()
        .to_string();
    assert!(
        said.starts_with("Landfall is listening at http://127.0.0.1:"),
        "{said}"
    );
    assert!(said.contains("do not commit on main in "), "{said}");
    assert!(
        said.contains(&format!(
            "curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh -s -- connect --server {address} --name <name>"
        )),
        "{said}"
    );
    let mut stack = Stack {
        place: place.clone(),
        server: repo.clone(),
        data: repo.join(".git").join("landfall"),
        address,
        serving,
        helpers: HashMap::new(),
        tokens: vec![],
        connected: vec![],
    };

    // Set up writes both settings files with every setting shown, and the owner fills in only the checks.
    let said = owner(&repo, &["init"]);
    assert_eq!(said.code, 0, "{}", said.text);
    let checks = fs::read_to_string(repo.join("landfall.toml")).unwrap();
    for setting in ["[checks]", "[checks_from]", "list =", "run ="] {
        assert!(checks.contains(setting), "{checks}");
    }
    let server_settings = fs::read_to_string(stack.data.join("settings.toml")).unwrap();
    for setting in ["branch = \"main\"", "listen =", "copy_to ="] {
        assert!(server_settings.contains(setting), "{server_settings}");
    }
    assert_eq!(owner(&repo, &["init"]).code, 0);
    assert_eq!(
        fs::read_to_string(repo.join("landfall.toml")).unwrap(),
        checks
    );
    commit(
        &repo,
        "landfall.toml",
        &checks.replace("[checks]\n", "[checks]\ngood = \"cat a.txt\"\n"),
    );

    // One command makes the server's token, leaves it for the owner without showing it, and prints the line each agent's machine runs.
    let said = owner(&repo, &["new-token"]);
    let token = handed(&said);
    stack.tokens.push(token.clone());
    let connect = said
        .text
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("curl "))
        .unwrap_or_else(|| panic!("new-token printed no connect command: {}", said.text))
        .to_string();
    assert!(
        connect.ends_with(&format!(
            "| sh -s -- connect --server {} --name <name>",
            stack.address
        )),
        "{}",
        said.text
    );
    let connect = connect.replace("<name>", "ada");
    // Ada's machine runs the one command new-token printed, with its name: it installs Landfall from the
    // release, with no Rust and no git, starts the helper, and gives Claude Code the tools.
    let home = place.join("ada-home");
    fs::create_dir_all(&home).unwrap();
    let claude = place.join("claude");
    fs::write(
        &claude,
        "#!/bin/sh\necho \"$@\" >> \"$HOME/claude-was-told\"\n",
    )
    .unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();
    // The agent commits with git, and the helper's folder is cloned with git's upload-pack.
    let path = released::bare_path(
        &place.join("ada-tools"),
        &[
            ("claude", &claude),
            ("git", Path::new("/usr/bin/git")),
            ("git-upload-pack", Path::new("/usr/bin/git-upload-pack")),
        ],
    );
    let download = released::release(&place.join("release"));
    stack.connected.push(home.clone());
    let said = Said::from(released::paste(
        &connect,
        &home,
        &path,
        &download,
        &[("LANDFALL_TOKEN", &token)],
    ));
    assert_eq!(said.code, 0, "{}", said.text);
    assert!(
        said.text.contains(&format!(
            "is connected to {} as ada, and its helper is running",
            stack.address
        )),
        "{}",
        said.text
    );
    assert!(
        said.text.contains("MCP tools in Claude Code"),
        "{}",
        said.text
    );
    let installed = home.join("bin").join("landfall");
    assert_eq!(
        fs::read_to_string(home.join("claude-was-told")).unwrap(),
        format!(
            "mcp remove --scope user landfall\nmcp add --scope user landfall -- {} mcp\n",
            installed.display()
        )
    );
    // The tools Claude Code was given and the installed commands both reach the helper connect started.
    let ada = Agent {
        socket: home.join(".landfall").join("helper.sock"),
        mcp: true,
    };
    let said = ada.ask(&["start"]);
    assert_eq!(said.code, 0, "{}", said.text);
    let mut check = Command::new(&installed);
    check.args(["check", "good"]).env("HOME", &home);
    let said = Said::from(check.output().unwrap());
    assert!(said.text.contains("passed good\n"), "{}", said.text);

    // Connecting again, as after a restart, replaces the helper the first connect started,
    // and a Claude Code that cannot add the tools is named as such, not as missing.
    fs::write(&claude, "#!/bin/sh\n[ \"$2\" = add ] && exit 1\nexit 0\n").unwrap();
    let said = Said::from(released::paste(
        &connect,
        &home,
        &path,
        &download,
        &[("LANDFALL_TOKEN", &token)],
    ));
    assert_eq!(said.code, 0, "{}", said.text);
    assert!(
        said.text.contains(&format!(
            "Claude Code could not add the tools; to add them, run: claude mcp add --scope user landfall -- {} mcp",
            installed.display()
        )),
        "{}",
        said.text
    );
    assert!(
        state(&ada).contains("The shared branch is at commit"),
        "{}",
        state(&ada)
    );

    // A mistake in the checks stops a server starting and the agent's start, naming
    // the setting by its line and a right value, and quoting nothing of the file.
    let bob_token = stack.token();
    let bob = stack.helper("bob", &bob_token).unwrap();
    let says = |said: &Said, wanted: &[&str]| {
        assert_problem(said);
        assert!(!said.text.contains(SECRET), "{}", said.text);
        for words in wanted {
            assert!(said.text.contains(words), "{}", said.text);
        }
    };
    commit(
        &repo,
        "landfall.toml",
        &format!("[checks]\ngood = \"cat a.txt\"\n[{SECRET}]\n"),
    );
    let unknown = [
        "landfall.toml line 3 is not a setting",
        "the settings are [checks] and [checks_from]",
    ];
    says(&bob.ask(&["start"]), &unknown);
    says(
        &owner(&repo, &["serve", "--listen", "127.0.0.1:0"]),
        &unknown,
    );
    commit(&repo, "landfall.toml", &format!("[checks {SECRET}\n"));
    says(
        &owner(&repo, &["serve", "--listen", "127.0.0.1:0"]),
        &["landfall.toml line 1", "name = \"a command\""],
    );
    git(&repo, &["revert", "--no-edit", "HEAD", "HEAD~1"]);

    // A mistake in the server's own settings stops it, naming the setting and a right value.
    let settings = stack.data.join("settings.toml");
    let mistakes: [(Vec<u8>, &[&str]); 8] = [
        (
            b"branch = \"release..1\"\n".to_vec(),
            &["branch", "such as \"main\""],
        ),
        (
            format!("\"{SECRET}\" = \"kyroco/landfall\"\n").into_bytes(),
            &[
                "settings.toml line 1 is not a setting",
                "branch, listen and copy_to",
            ],
        ),
        (
            b"listen = \"here\"\n".to_vec(),
            &["listen", "such as \"127.0.0.1:7777\""],
        ),
        (
            b"listen = \"203.0.113.5:7777\"\n".to_vec(),
            &["listen", "such as \"127.0.0.1:7777\""],
        ),
        (
            b"copy_to = \"landfall\"\n".to_vec(),
            &["copy_to", "such as \"kyroco/landfall\""],
        ),
        (
            b"copy_to = \"kyroco/landfall\"\n".to_vec(),
            &["copy_to", "LANDFALL_GITHUB_TOKEN"],
        ),
        (
            b"branch = \"no-such\"\n".to_vec(),
            &["no branch named no-such", "a branch it has"],
        ),
        (
            b"# caf\xe9\nbranch = \"main\"\n".to_vec(),
            &["settings.toml", "save it as UTF-8"],
        ),
    ];
    for (mistake, wanted) in mistakes {
        fs::write(&settings, mistake).unwrap();
        says(&owner(&repo, &["serve"]), wanted);
    }

    assert_logs_clean(&stack);
}

#[test]
fn open_work_outlives_a_restart_sha1() {
    open_work_outlives_a_restart("sha1");
}

#[test]
fn open_work_outlives_a_restart_sha256() {
    open_work_outlives_a_restart("sha256");
}

#[test]
fn an_owner_starts_landfall_on_a_repository_sha1() {
    an_owner_starts_landfall_on_a_repository("sha1");
}

#[test]
fn an_owner_starts_landfall_on_a_repository_sha256() {
    an_owner_starts_landfall_on_a_repository("sha256");
}

/// Stands in for Cloudflare between an agent's helper and the server: it cuts
/// off a request the server has not begun to answer within `limit`, and can
/// lose every connection for a while, as an agent's machine losing its own.
struct Cloudflare {
    address: String,
    /// How many requests it cut off for waiting too long.
    cut: std::sync::Arc<AtomicUsize>,
    lost_until: std::sync::Arc<std::sync::Mutex<Instant>>,
}

/// One connection through the stand-in: both ends, and since when its request has waited for an answer.
type Through = (
    std::net::TcpStream,
    std::net::TcpStream,
    std::sync::Arc<std::sync::Mutex<Option<Instant>>>,
);

impl Cloudflare {
    fn new(server: &str, limit: Duration) -> Self {
        use std::net::{Shutdown, TcpListener, TcpStream};
        use std::sync::{Arc, Mutex};
        let server = server.trim_start_matches("http://").to_string();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let cut = Arc::new(AtomicUsize::new(0));
        let lost_until = Arc::new(Mutex::new(Instant::now()));
        let open: Arc<Mutex<Vec<Through>>> = Arc::default();
        let lost = |until: &Mutex<Instant>| Instant::now() < *until.lock().unwrap();
        {
            let (cut, lost_until, open) = (cut.clone(), lost_until.clone(), open.clone());
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_millis(100));
                    let lost_now = lost(&lost_until);
                    open.lock().unwrap().retain(|(agent, server, waiting)| {
                        let late = waiting
                            .lock()
                            .unwrap()
                            .is_some_and(|since| since.elapsed() > limit);
                        if late {
                            cut.fetch_add(1, Ordering::SeqCst);
                        }
                        if late || lost_now {
                            let _ = agent.shutdown(Shutdown::Both);
                            let _ = server.shutdown(Shutdown::Both);
                            return false;
                        }
                        true
                    });
                }
            });
        }
        {
            let lost_until = lost_until.clone();
            std::thread::spawn(move || {
                for agent in listener.incoming().flatten() {
                    if lost(&lost_until) {
                        continue;
                    }
                    let Ok(server) = TcpStream::connect(&server) else {
                        continue;
                    };
                    let waiting = Arc::new(Mutex::new(None));
                    let pump = |mut from: TcpStream, mut to: TcpStream, asking: bool| {
                        let waiting = waiting.clone();
                        std::thread::spawn(move || {
                            let mut buffer = [0; 64 * 1024];
                            while let Ok(read) = std::io::Read::read(&mut from, &mut buffer) {
                                if read == 0 || to.write_all(&buffer[..read]).is_err() {
                                    break;
                                }
                                let mut waiting = waiting.lock().unwrap();
                                // The wait starts with the first byte of a request and ends with the first byte back.
                                if !asking {
                                    *waiting = None;
                                } else if waiting.is_none() {
                                    *waiting = Some(Instant::now());
                                }
                            }
                            let _ = to.shutdown(Shutdown::Write);
                        });
                    };
                    pump(
                        agent.try_clone().unwrap(),
                        server.try_clone().unwrap(),
                        true,
                    );
                    pump(
                        server.try_clone().unwrap(),
                        agent.try_clone().unwrap(),
                        false,
                    );
                    open.lock().unwrap().push((agent, server, waiting));
                }
            });
        }
        Cloudflare {
            address,
            cut,
            lost_until,
        }
    }

    /// Loses every connection, and takes no new one, from `after` from now for `lasting`.
    fn lose_after(&self, after: Duration, lasting: Duration) {
        let lost_until = self.lost_until.clone();
        std::thread::spawn(move || {
            std::thread::sleep(after);
            *lost_until.lock().unwrap() = Instant::now() + lasting;
        });
    }
}

/// Seconds a slow check sleeps: long enough that a request of the agent's waits
/// longer than the stand-in allows, between two losses of the connection.
const SLOW: u64 = 40;

fn slow_checks_answer_through_cloudflare(format: &str) {
    let mut stack = Stack::with_checks(format, |place| {
        format!(
            "[checks]\nslow = \"cat a.txt; echo ran >> {}; sleep {SLOW}\"\n",
            place.join("runs").display()
        )
    });
    let place = stack.place.clone();
    let runs = || {
        fs::read_to_string(place.join("runs"))
            .unwrap_or_default()
            .lines()
            .count()
    };
    let token = stack.token();
    // Cloudflare cuts a request off at 100 seconds; this one cuts it at 25, so no request here may wait that long.
    let cloudflare = Cloudflare::new(&stack.address, Duration::from_secs(25));
    let ada = stack
        .helper_at("ada", &token, &cloudflare.address)
        .unwrap()
        .by_mcp(format == "sha256");
    let folder = ada.start();

    // The check outlasts any one request, with 30 seconds unbroken between a short loss at
    // its start and a loss of over a minute as it ends, longer than the server once waited for a helper.
    commit(&folder, "a.txt", "second\n");
    cloudflare.lose_after(Duration::from_secs(2), Duration::from_secs(5));
    cloudflare.lose_after(Duration::from_secs(37), Duration::from_secs(70));
    let said = ada.ask(&["check"]);
    assert_eq!(said.code, 0, "{}", said.text);
    assert_eq!(said.text, "passed slow\n");
    assert_eq!(
        runs(),
        1,
        "the check ran again after the connection came back"
    );

    // Landing needs the check run on the merge, since its input changed again, and the connection is lost meanwhile.
    commit(&folder, "a.txt", "third\n");
    cloudflare.lose_after(Duration::from_secs(2), Duration::from_secs(5));
    cloudflare.lose_after(Duration::from_secs(37), Duration::from_secs(10));
    let said = ada.ask(&["done"]);
    assert_eq!(said.code, 0, "{}", said.text);
    let landed = stack.tip();
    assert_eq!(
        said.text,
        format!(
            "Landed: your work is on the shared branch as commit {landed}. Start work again for your next change.\n"
        )
    );
    assert_eq!(
        runs(),
        2,
        "the landing ran its check again after the connection came back"
    );
    assert_eq!(
        cloudflare.cut.load(Ordering::SeqCst),
        0,
        "a request waited longer than Cloudflare lets it"
    );
    assert_logs_clean(&stack);
}

#[test]
fn a_check_longer_than_any_request_answers_through_cloudflare_sha1() {
    slow_checks_answer_through_cloudflare("sha1");
}

#[test]
fn a_check_longer_than_any_request_answers_through_cloudflare_sha256() {
    slow_checks_answer_through_cloudflare("sha256");
}

/// Masthead's number of checks, reading about as many paths as its full run does.
const CHECKS: usize = 57;
const FILES_EACH: usize = 14;

fn known_checks_answer_in_a_few_calls(format: &str) {
    let mut stack = Stack::with_checks(format, |place| {
        let mut toml = "[checks]\n".to_string();
        for check in 0..CHECKS {
            let part = place.join("source").join(format!("part{check}"));
            fs::create_dir_all(&part).unwrap();
            for file in 0..FILES_EACH {
                fs::write(part.join(format!("f{file}")), format!("{check} {file}\n")).unwrap();
            }
            // The first two checks also read one shared file.
            let shared = if check < 2 { " shared" } else { "" };
            toml.push_str(&format!("c{check} = \"cat part{check}/*{shared}\"\n"));
        }
        fs::write(place.join("source").join("shared"), "shared\n").unwrap();
        toml
    });
    let token = stack.token();
    let ada = stack.helper("ada", &token).unwrap();
    let folder = ada.start();
    for other in ["bob", "cy"] {
        let other_token = stack.token();
        stack.helper(other, &other_token).unwrap().start();
    }
    // Ada changes a file two checks read, so each run asks whether bob and cy change it too.
    fs::write(folder.join("shared"), "changed\n").unwrap();
    let first = ada.ask(&["check"]);
    assert_eq!(first.code, 0, "{}", first.text);
    assert!(!first.text.contains("already known"), "{}", first.text);
    // Bob's and cy's machines drop off with their work open, and their quiet helpers must not slow ada down.
    stack.kill("bob");
    stack.kill("cy");

    let calls = || {
        // The helper's log reaches its file a moment after the helper writes it.
        std::thread::sleep(Duration::from_millis(500));
        fs::read_to_string(stack.place.join("helper-ada.log"))
            .unwrap()
            .matches("the server asked to")
            .count()
    };
    let before = calls();
    let started = Instant::now();
    let known = ada.ask(&["check"]);
    let took = started.elapsed();
    assert_eq!(known.code, 0, "{}", known.text);
    assert_eq!(
        known.text.matches("(already known, nothing ran)").count(),
        CHECKS,
        "{}",
        known.text
    );
    assert!(took < Duration::from_secs(10), "it took {took:?}");
    let asked = calls() - before;
    assert!(
        asked <= 3,
        "the helper was asked {asked} times for {} paths",
        CHECKS * FILES_EACH
    );
}

#[test]
fn known_checks_answer_in_a_few_calls_sha1() {
    known_checks_answer_in_a_few_calls("sha1");
}

#[test]
fn known_checks_answer_in_a_few_calls_sha256() {
    known_checks_answer_in_a_few_calls("sha256");
}

/// A helper of an earlier release, which says hello with nothing, is refused in
/// plain words, so it never takes calls it cannot read.
fn an_earlier_helper_is_refused(format: &str) {
    let mut stack = Stack::new(format);
    let token = stack.token();
    let address = stack.address.trim_start_matches("http://").to_string();
    let mut http = std::net::TcpStream::connect(&address).unwrap();
    write!(
        http,
        "POST /helper/hello HTTP/1.1\r\nHost: {address}\r\nLandfall-Agent: ada\r\nAuthorization: Bearer {token}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
    )
    .unwrap();
    let mut answer = String::new();
    std::io::Read::read_to_string(&mut http, &mut answer).unwrap();
    let status = answer.split(' ').nth(1).unwrap_or_default();
    assert_ne!(status, "200", "{answer}");
    assert!(
        answer.contains("install the same version of Landfall"),
        "{answer}"
    );
    assert_logs_clean(&stack);
}

#[test]
fn an_earlier_helper_is_refused_sha1() {
    an_earlier_helper_is_refused("sha1");
}

#[test]
fn an_earlier_helper_is_refused_sha256() {
    an_earlier_helper_is_refused("sha256");
}
