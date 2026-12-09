//! The `landfall` program, the one on the agent's machine. `landfall helper`
//! runs beside the agent with the parts it uses, and the five requests are
//! `landfall start`, `check`, `done`, `state` and `wait`, or the same five as
//! MCP tools with `landfall mcp`. The server is the program `landfall-server`.

use std::path::PathBuf;
use std::process::ExitCode;

use landfall_door::client;
use landfall_door::wire::{Ask, Back};

const USAGE: &str = "\
landfall connect --server <address> --name <agent>
    Starts this machine's helper in the background with the token in LANDFALL_TOKEN,
    and adds the five requests to Claude Code as MCP tools.
landfall helper --server <address> --name <agent> [--folders <folder>] [--socket <path>]
    The token is read from LANDFALL_TOKEN, or from the file --token-file names.
landfall start | check [<name>] | done | state | wait  [--socket <path>]
landfall mcp [--socket <path>]
    The five requests as MCP tools over standard input and output, for the agent to start.
    The helper's socket is --socket, or LANDFALL_HELPER, or ~/.landfall/helper.sock.
landfall --version
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first() else {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    };
    let ended = match command.as_str() {
        "--version" | "version" => {
            println!("landfall {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "connect" => connect(&args[1..]),
        "helper" => helper(&args[1..]),
        "start" | "check" | "done" | "state" | "wait" => return request(command, &args[1..]),
        "mcp" => {
            let stdin = std::io::stdin().lock();
            landfall_door::mcp::serve(&socket(&args[1..]), stdin, std::io::stdout());
            Ok(())
        }
        _ => Err(format!(
            "landfall has no command {command:?}; the commands are:\n{USAGE}"
        )),
    };
    match ended {
        Ok(()) => ExitCode::SUCCESS,
        Err(sentence) => {
            eprintln!("{sentence}");
            ExitCode::from(2)
        }
    }
}

/// The value given after `flag`, if any.
fn flag(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|arg| arg == flag)
        .and_then(|at| args.get(at + 1))
        .cloned()
}

fn needed(args: &[String], name: &str) -> Result<String, String> {
    flag(args, name).ok_or_else(|| format!("{name} is needed; the commands are:\n{USAGE}"))
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".to_string()))
}

fn socket(args: &[String]) -> PathBuf {
    flag(args, "--socket")
        .or_else(|| std::env::var("LANDFALL_HELPER").ok())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".landfall").join("helper.sock"))
}

#[cfg(target_os = "linux")]
fn helper(args: &[String]) -> Result<(), String> {
    use std::path::Path;
    use std::sync::Arc;

    use landfall_core::GitWork;
    use landfall_door::helper::{Helper, Local};
    let server = needed(args, "--server")?;
    let name = needed(args, "--name")?;
    let token = match flag(args, "--token-file") {
        Some(file) => std::fs::read_to_string(&file)
            .map_err(|e| format!("The helper could not read the token file {file} ({e}); give --token-file the file that holds this agent's token, then start the helper again."))?
            .trim()
            .to_string(),
        None => std::env::var("LANDFALL_TOKEN").unwrap_or_default(),
    };
    let folders = flag(args, "--folders")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join("landfall"));
    // The agent is told its folder's path, which must work from wherever it runs a command.
    let folders = std::path::absolute(&folders).map_err(|e| format!("The helper could not find where the folders go ({e}); give --folders a full path, then start the helper again."))?;
    let given_at = folders.join(format!(".given-{name}"));
    let socket = socket(args);
    let listener = landfall_door::helper::listen(&socket)?;
    let helper = Helper::connect(&server, &name, &token).inspect_err(|_| {
        // A refused helper leaves no socket behind for the agent's commands to find.
        let _ = std::fs::remove_file(&socket);
    })?;
    let branch = helper.branch().to_string();
    let files = Arc::new(landfall_folder::LinuxFolders::from_packs(&branch, folders));
    let local = Local {
        files: files.clone(),
        runner: Arc::new(landfall_checks::FolderChecks::new(files)),
        open_git: Box::new(move |folder: &Path| {
            landfall_git::Git::open(folder, &branch).map(|git| Arc::new(git) as Arc<dyn GitWork>)
        }),
        given_at,
    };
    helper.serve(local, listener)
}

#[cfg(not(target_os = "linux"))]
fn helper(_args: &[String]) -> Result<(), String> {
    Err("The helper runs only on Linux, because the agent's folder needs Linux; run it on the agent's Linux machine.".to_string())
}

#[cfg(target_os = "linux")]
fn connect(args: &[String]) -> Result<(), String> {
    use std::fs;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::os::unix::process::CommandExt;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let server = needed(args, "--server")?;
    let name = needed(args, "--name")?;
    let token = std::env::var("LANDFALL_TOKEN").unwrap_or_default();
    if token.trim().is_empty() {
        return Err("connect needs the server's token in LANDFALL_TOKEN; ask the person who runs Landfall to set it where the agent runs.".to_string());
    }
    let me = std::env::current_exe().map_err(|e| {
        format!("connect could not find its own program ({e}); install Landfall again, then connect again.")
    })?;
    // Where connect keeps the agent's token, the helper's log and its process id.
    let kept = home().join(".landfall");
    let could_not = |what: &Path, e: std::io::Error| {
        format!(
            "connect could not write {} ({e}); make the folder writable, then connect again.",
            what.display()
        )
    };
    fs::create_dir_all(&kept).map_err(|e| could_not(&kept, e))?;
    // The token is kept where only this user can read it, so the helper can start without it in its arguments.
    let token_file = kept.join("token");
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&token_file)
        .and_then(|mut file| {
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
            std::io::Write::write_all(&mut file, token.trim().as_bytes())
        })
        .map_err(|e| could_not(&token_file, e))?;
    // A helper an earlier connect started holds the socket, so it stops before the new one starts.
    let pid_file = kept.join("helper.pid");
    if let Ok(pid) = fs::read_to_string(&pid_file) {
        let pid = pid.trim();
        let running = format!("/proc/{pid}");
        let ours = fs::read(format!("{running}/cmdline"))
            .is_ok_and(|line| line.split(|b| *b == 0).nth(1) == Some(b"helper".as_slice()));
        if ours {
            let _ = Command::new("kill").arg(pid).status();
            let started = Instant::now();
            while Path::new(&running).exists() && started.elapsed() < Duration::from_secs(10) {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
    let log_file = kept.join("helper.log");
    let log = fs::File::create(&log_file).map_err(|e| could_not(&log_file, e))?;
    let mut helper = Command::new(&me)
        .args(["helper", "--server", &server, "--name", &name, "--token-file"])
        .arg(&token_file)
        .env_remove("LANDFALL_TOKEN")
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(|e| could_not(&log_file, e))?)
        .stderr(log)
        // Its own process group, so the helper keeps running after this command and its terminal end.
        .process_group(0)
        .spawn()
        .map_err(|e| format!("connect could not start the helper ({e}); install Landfall again, then connect again."))?;
    fs::write(&pid_file, helper.id().to_string()).map_err(|e| could_not(&pid_file, e))?;
    let started = Instant::now();
    loop {
        let said = fs::read_to_string(&log_file).unwrap_or_default();
        if said.contains("landfall helper: serving") {
            break;
        }
        if helper.try_wait().ok().flatten().is_some() {
            let _ = fs::remove_file(&pid_file);
            return Err(format!(
                "The helper stopped before it was serving; mend what it said below, then connect again.\n{}",
                said.trim_end()
            ));
        }
        if started.elapsed() > Duration::from_secs(60) {
            return Err(format!(
                "The helper did not reach the server at {server} within a minute; check the address, then connect again. It writes to {}.",
                log_file.display()
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let mut said = format!(
        "landfall {} is connected to {server} as {name}, and its helper is running; it writes to {}.\n",
        env!("CARGO_PKG_VERSION"),
        log_file.display()
    );
    let add = format!(
        "claude mcp add --scope user landfall -- {} mcp",
        me.display()
    );
    // Added afresh, since Claude Code refuses to add a name it already has.
    let removed = Command::new("claude")
        .args(["mcp", "remove", "--scope", "user", "landfall"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let added = removed.is_ok().then(|| {
        Command::new("claude")
            .args(["mcp", "add", "--scope", "user", "landfall", "--"])
            .arg(&me)
            .arg("mcp")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    });
    said += &match added {
        Some(true) => "The five requests are MCP tools in Claude Code from its next session: start_work, run_check, done, state and wait_for_news.\n".to_string(),
        Some(false) => format!("Claude Code could not add the tools; to add them, run: {add}\n"),
        None => format!(
            "Claude Code was not found, so no MCP tools were added; to add them later, run: {add}\n"
        ),
    };
    said += "They are also commands: landfall start, check, done, state and wait. Run this connect command again after this machine restarts.\n";
    print!("{said}");
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn connect(_args: &[String]) -> Result<(), String> {
    Err("The helper runs only on Linux, because the agent's folder needs Linux; connect the agent's Linux machine.".to_string())
}

fn request(command: &str, args: &[String]) -> ExitCode {
    let ask = match command {
        "start" => Ask::StartWork,
        "check" => Ask::RunCheck {
            check: args.first().filter(|arg| !arg.starts_with("--")).cloned(),
        },
        "done" => Ask::Done,
        "state" => Ask::State,
        _ => Ask::WaitForNews,
    };
    let back = client::ask(&socket(args), &ask);
    let (text, code) = client::render(&back);
    if matches!(back, Back::Problem(_)) {
        eprint!("{text}");
    } else {
        print!("{text}");
    }
    ExitCode::from(code as u8)
}
