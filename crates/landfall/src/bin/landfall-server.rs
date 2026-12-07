//! The `landfall-server` program, the one that keeps the repository. It picks
//! each part the server uses once and hands them to the core.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use landfall_core::{Flow, FrontDoor, GitWork, Parts};
use landfall_door::link::{HelperChecks, HelperFiles, HelperLink};

const USAGE: &str = "\
landfall-server --repo <path> --branch <name> --data <folder> [--listen <address>] [--copy-to <owner/name>]
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match serve(&args) {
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
    flag(args, name)
        .ok_or_else(|| format!("{name} is needed; start the server like this:\n{USAGE}"))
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
    let link = HelperLink::new(&branch, git.clone());
    let door = landfall_door::server::open(&listen, data.clone(), link.clone()).map_err(|f| f.0)?;
    let parts = Parts {
        git,
        copy_out,
        results: Arc::new(
            landfall_results::SqliteResults::open(&data.join("results.sqlite")).map_err(|f| f.0)?,
        ),
        files: Arc::new(HelperFiles(link.clone())),
        runner: Arc::new(HelperChecks(link)),
        news: Arc::new(
            landfall_news::SqliteNews::open(&data.join("news.sqlite")).map_err(|f| f.0)?,
        ),
        work: Arc::new(
            landfall_work::SqliteWork::open(&data.join("work.sqlite")).map_err(|f| f.0)?,
        ),
    };
    println!("Landfall is listening at http://{}", door.address());
    door.serve(&Flow::new(parts).map_err(|f| f.0)?)
        .map_err(|f| f.0)
}
