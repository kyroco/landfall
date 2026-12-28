//! The `landfall` program, the one on the agent's machine. `landfall helper`
//! runs beside the agent with the parts it uses, and the five requests are
//! `landfall start`, `check`, `done`, `state` and `wait`, or the same five as
//! MCP tools with `landfall mcp`. The server is the program `landfall-server`.

use std::path::PathBuf;
use std::process::ExitCode;

use landfall_door::client;
use landfall_door::wire::{Ask, Back};

mod flags;
mod notice;

const USAGE: &str = "\
landfall helper           start this first, in your clone, on your work branch
landfall start            get a folder holding the newest shared branch
landfall check            run the project's checks on your work
landfall done             hand your work in
landfall red <check>      report a check that fails on the shared branch
landfall claim <red>      claim a red, so you are the one to fix it
landfall release <branch> let go of every red that branch holds, when its worker ended
landfall state            see where your work is
landfall stop             clean up and end the helper, when the session ends
landfall wait             wait for news on your work
landfall mcp              the five requests as MCP tools, for an agent
landfall --version        show which version this is

The server is landfall-server. For a command's flags: landfall <command> --help
";

/// The flags of one command, shown for `landfall <command> --help`.
fn flags_of(command: &str) -> Option<&'static str> {
    Some(match command {
        "helper" => "\
landfall helper [--remote <name>] [--branch <name>] [--answer-wait <seconds>] [--folders <folder>] [--socket <path>]
  --remote       the remote work goes through (origin)
  --branch       the shared branch (landing when the remote has it, else its default branch)
  --answer-wait  how long to wait for the server's answer, in seconds
  --folders      where the agents' folders go (~/landfall)
  --socket       where agents reach the helper (LANDFALL_HELPER, else ~/.landfall/helper.sock)
",
        "start" | "check" | "done" | "red" | "claim" | "release" | "state" | "wait" | "stop" | "mcp" => "\
landfall start | check [<name>] | done | red <check> | claim <red> | release <branch> | state | wait | stop | mcp  [--socket <path>]
  --socket  where the helper listens (LANDFALL_HELPER, else ~/.landfall/helper.sock)
",
        _ => return None,
    })
}

/// The sentence for a server command typed at this program.
fn server_command(command: &str) -> Option<String> {
    let (server, does) = match command {
        "serve" | "start" => ("start", "starts the server"),
        "init" => ("init", "writes the checks file"),
        _ => return None,
    };
    Some(format!(
        "landfall-server {server} {does}; run it in the clone the server keeps."
    ))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first() else {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    };
    if args[1..].iter().any(|arg| arg == "--help")
        && let Some(flags) = flags_of(command)
    {
        print!("{flags}");
        return ExitCode::SUCCESS;
    }
    let socket_only = flags::Takes {
        valued: &["--socket"],
        alone: &[],
        words: 0,
    };
    let takes = match command.as_str() {
        "helper" => Some(flags::Takes {
            valued: &[
                "--remote",
                "--branch",
                "--answer-wait",
                "--folders",
                "--socket",
            ],
            alone: &[],
            words: 0,
        }),
        "check" | "red" | "claim" | "release" => Some(flags::Takes {
            words: 1,
            ..socket_only
        }),
        "start" | "done" | "state" | "wait" | "stop" | "mcp" => Some(socket_only),
        _ => None,
    };
    let command = command.clone();
    let args = match takes
        .map(|takes| flags::checked(&format!("landfall {command}"), &args[1..], &takes))
    {
        Some(Ok(checked)) => [vec![command.clone()], checked].concat(),
        Some(Err(sentence)) => {
            eprintln!("{sentence}");
            return ExitCode::from(2);
        }
        None => args,
    };
    let ended = match command.as_str() {
        "--help" | "help" => {
            print!("{USAGE}");
            Ok(())
        }
        "--version" | "version" => {
            println!("landfall {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "helper" => {
            notice::at_start("landfall", |sentence| eprintln!("{sentence}"));
            helper(&args[1..])
        }
        "start" | "check" | "done" | "red" | "claim" | "release" | "state" | "wait" | "stop" => {
            return request(&command, &args[1..]);
        }
        "mcp" => {
            let stdin = std::io::stdin().lock();
            landfall_door::mcp::serve(&socket(&args[1..]), stdin, std::io::stdout());
            Ok(())
        }
        _ => Err(server_command(&command).unwrap_or_else(|| {
            format!(
                "landfall has no command {command:?}.\n\n{}",
                USAGE.trim_end()
            )
        })),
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

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".to_string()))
}

fn socket(args: &[String]) -> PathBuf {
    flag(args, "--socket")
        .or_else(|| std::env::var("LANDFALL_HELPER").ok())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".landfall").join("helper.sock"))
}

/// The agent's folders: on Linux they note what a check reads, and a Mac has no FUSE, so there they are plain checkouts (ADR-0038).
#[cfg(target_os = "linux")]
type Folders = landfall_folder::LinuxFolders;
#[cfg(not(target_os = "linux"))]
type Folders = landfall_folder::PlainFolders;

/// The helper that hands work in through the clone's remote (ADR-0024).
fn helper(args: &[String]) -> Result<(), String> {
    use std::sync::Arc;
    use std::time::Duration;

    use landfall_core::ResultStore;
    use landfall_door::branch::{ANSWER_WAIT, Local, OnBranch, Remote};
    let folders = flag(args, "--folders")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join("landfall"));
    // The agent is told its folder's path, which must work from wherever it runs a command.
    let folders = std::path::absolute(&folders).map_err(|e| format!("The helper could not find where the folders go ({e}); give --folders a full path, then start the helper again."))?;
    let answer_wait = match flag(args, "--answer-wait") {
        Some(seconds) => Duration::from_secs(seconds.parse().map_err(|_| {
            format!("--answer-wait takes a whole number of seconds, not {seconds:?}.")
        })?),
        None => ANSWER_WAIT,
    };
    let clone = std::env::current_dir().map_err(|e| {
        format!("The helper could not see the folder it started in ({e}); start it inside a clone of the repository.")
    })?;
    let remote = Remote::open(
        &clone,
        &flag(args, "--remote").unwrap_or_else(|| "origin".to_string()),
        flag(args, "--branch"),
        &folders,
    )?;
    let agent = remote.agent().0;
    let socket = socket(args);
    let listener = landfall_door::helper::listen(&socket)?;
    let files = Folders::new(
        remote.mirror().to_string_lossy().into_owned(),
        folders.clone(),
    )
    .with_branch(remote.branch());
    #[cfg(not(target_os = "linux"))]
    let files = files.with_origin(remote.url());
    let files = Arc::new(files);
    let local = Local {
        files: files.clone(),
        runner: Arc::new(landfall_checks::FolderChecks::new(files)),
        open_results: Box::new(|path| {
            landfall_results::SqliteResults::open(path)
                .map(|store| Arc::new(store) as Arc<dyn ResultStore>)
        }),
        given_at: folders.join(format!(".given-{agent}")),
        results_at: folders.join(format!(".results-{agent}.sqlite")),
        answer_wait,
        runs_checks: cfg!(target_os = "linux"),
    };
    OnBranch::new(remote, local).serve(listener)
}

fn request(command: &str, args: &[String]) -> ExitCode {
    let ask = match command {
        "start" => Ask::StartWork,
        "check" => Ask::RunCheck {
            check: args.first().filter(|arg| !arg.starts_with("--")).cloned(),
        },
        "done" => Ask::Done,
        "red" => match args.first().filter(|arg| !arg.starts_with("--")) {
            Some(check) => Ask::Red {
                check: check.clone(),
            },
            None => {
                eprintln!(
                    "landfall red takes the name of the check that fails, as landfall check names it."
                );
                return ExitCode::from(2);
            }
        },
        "claim" => match args.first().and_then(|arg| arg.parse().ok()) {
            Some(red) => Ask::Claim { red },
            None => {
                eprintln!(
                    "landfall claim takes the number of a red, as landfall wait and landfall state give it."
                );
                return ExitCode::from(2);
            }
        },
        "release" => match args.first().filter(|arg| !arg.starts_with("--")) {
            Some(holder) => Ask::Release {
                holder: holder.clone(),
            },
            None => {
                eprintln!(
                    "landfall release takes the work branch of the worker whose claims to let go."
                );
                return ExitCode::from(2);
            }
        },
        "state" => Ask::State,
        "stop" => Ask::Stop,
        _ => Ask::WaitForNews,
    };
    let back = client::ask(&socket(args), &ask, &mut |step| {
        print!("{step}");
        // An agent waiting on done sees each step as it happens, not when the answer comes.
        let _ = std::io::Write::flush(&mut std::io::stdout());
    });
    let (text, code) = client::render(&back);
    if matches!(back, Back::Problem(_)) {
        eprint!("{text}");
    } else {
        print!("{text}");
    }
    ExitCode::from(code as u8)
}
