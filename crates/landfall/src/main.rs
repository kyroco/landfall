//! The `landfall` program. It picks each part once and hands them to the core:
//! `landfall serve` is the server, `landfall helper` runs beside an agent, and
//! the five requests are `landfall start`, `check`, `done`, `state` and `wait`.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use landfall_core::{Flow, FrontDoor, GitWork, Parts};
use landfall_door::client;
use landfall_door::wire::{Ask, Back};

const USAGE: &str = "\
landfall serve --repo <path> --branch <name> --data <folder> [--listen <address>] [--copy-to <owner/name>]
landfall helper --server <address> --name <agent> [--folders <folder>] [--socket <path>]
    The token is read from LANDFALL_TOKEN, or from the file --token-file names.
landfall start | check [<name>] | done | state | wait  [--socket <path>]
    The helper's socket is --socket, or LANDFALL_HELPER, or ~/.landfall/helper.sock.
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first() else {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    };
    let ended = match command.as_str() {
        "serve" => serve(&args[1..]),
        "helper" => helper(&args[1..]),
        "start" | "check" | "done" | "state" | "wait" => return request(command, &args[1..]),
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

fn serve(args: &[String]) -> Result<(), String> {
    let repo = PathBuf::from(needed(args, "--repo")?);
    let branch = needed(args, "--branch")?;
    let data = PathBuf::from(needed(args, "--data")?);
    let listen = flag(args, "--listen").unwrap_or_else(|| "127.0.0.1:7777".to_string());
    std::fs::create_dir_all(&data)
        .map_err(|e| format!("could not make {}: {e}", data.display()))?;
    let git: Arc<dyn GitWork> = Arc::new(landfall_git::Git::open(&repo, &branch).map_err(|f| f.0)?);
    let copy_out = match flag(args, "--copy-to") {
        Some(repository) => {
            let settings = landfall_github::Settings {
                repository,
                branch: branch.clone(),
            };
            let github =
                landfall_github::GitHub::start(git.clone(), settings, Duration::from_secs(60))
                    .map_err(|f| f.0)?;
            Some(Arc::new(github) as Arc<dyn landfall_core::CopyOut>)
        }
        None => None,
    };
    let (door, helpers) = landfall_door::server::open(&listen, data.clone(), &branch, git.clone())
        .map_err(|f| f.0)?;
    let parts = Parts {
        git,
        copy_out,
        results: Arc::new(
            landfall_results::SqliteResults::open(&data.join("results.sqlite")).map_err(|f| f.0)?,
        ),
        files: helpers.clone(),
        runner: helpers,
        news: Arc::new(
            landfall_news::SqliteNews::open(&data.join("news.sqlite")).map_err(|f| f.0)?,
        ),
    };
    println!("Landfall is listening at http://{}", door.address());
    door.serve(&Flow::new(parts)).map_err(|f| f.0)
}

fn socket(args: &[String]) -> PathBuf {
    flag(args, "--socket")
        .or_else(|| std::env::var("LANDFALL_HELPER").ok())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".landfall").join("helper.sock"))
}

#[cfg(target_os = "linux")]
fn helper(args: &[String]) -> Result<(), String> {
    use landfall_door::helper::{Helper, Local};
    let server = needed(args, "--server")?;
    let name = needed(args, "--name")?;
    let token = match flag(args, "--token-file") {
        Some(file) => std::fs::read_to_string(&file)
            .map_err(|e| format!("could not read the token file {file}: {e}"))?
            .trim()
            .to_string(),
        None => std::env::var("LANDFALL_TOKEN").unwrap_or_default(),
    };
    let folders = flag(args, "--folders")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join("landfall"));
    let helper = Helper::connect(&server, &name, &token)?;
    let branch = helper.branch().to_string();
    let files = Arc::new(landfall_folder::LinuxFolders::from_packs(&branch, folders));
    let local = Local {
        files: files.clone(),
        runner: Arc::new(landfall_checks::FolderChecks::new(files)),
        open_git: Box::new(move |folder: &Path| {
            landfall_git::Git::open(folder, &branch).map(|git| Arc::new(git) as Arc<dyn GitWork>)
        }),
    };
    helper
        .serve(local, &socket(args))
        .map_err(|f| format!("{f}."))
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
