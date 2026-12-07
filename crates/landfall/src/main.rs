//! The `landfall` program, the one on the agent's machine. `landfall helper`
//! runs beside the agent with the parts it uses, and the five requests are
//! `landfall start`, `check`, `done`, `state` and `wait`, or the same five as
//! MCP tools with `landfall mcp`. The server is the program `landfall-server`.

use std::path::PathBuf;
use std::process::ExitCode;

use landfall_door::client;
use landfall_door::wire::{Ask, Back};

const USAGE: &str = "\
landfall helper --server <address> --name <agent> [--folders <folder>] [--socket <path>]
    The token is read from LANDFALL_TOKEN, or from the file --token-file names.
landfall start | check [<name>] | done | state | wait  [--socket <path>]
landfall mcp [--socket <path>]
    The five requests as MCP tools over standard input and output, for the agent to start.
    The helper's socket is --socket, or LANDFALL_HELPER, or ~/.landfall/helper.sock.
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first() else {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    };
    let ended = match command.as_str() {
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
