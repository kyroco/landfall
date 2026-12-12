//! The `landfall-server` program, the one that keeps the repository. Run in a
//! clone, it takes work in through the clone's remote (ADR-0024), picking each
//! part the server uses once and handing them to the core, and it holds the
//! owner's other commands: staying up after a restart (stay_up.rs), and
//! writing the checks file.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::Arc;

use landfall_core::{CommitId, Flow, FrontDoor, GitWork, Move, Parts};

mod stay_up;

const USAGE: &str = "\
landfall-server serve [--stay-up] [--remote <name>] [--branch <name>]
landfall-server stop
landfall-server init
landfall-server --version
    Run each in a clone of the repository; --repo <path> names another clone.
    serve takes work in through the clone's remote (origin unless --remote names
    another), signed in as git on this machine is, and lands it on the shared
    branch: landing when the remote has it, else the remote's default branch.
    --stay-up starts it in the background now and after each restart, and stop
    stops that.
";

/// What `init` writes into the repository's working folder.
const CHECKS_TEMPLATE: &str = r#"# Landfall's settings for this repository. Landfall reads this file from the
# shared branch, so commit it there. Every check is run with sh at the top of
# the agent's folder, and passes when its command ends with exit code 0.

# Each check is a name and the command that runs it; remove the # and write yours.
[checks]
# test = "cargo test"
# lint = "cargo clippy -- -D warnings"

# Instead of listing each check, or as well, list prints one check name a line,
# and run runs the check whose name it gets as $1.
# [checks_from]
# list = "cd tests && ls *.sh"
# run = "sh \"tests/$1\""
"#;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let ended = match args.first().map(String::as_str) {
        Some("serve") => serve(&args[1..]),
        Some("stop") => place(&args[1..]).and_then(|place| stay_up::stop(&place)),
        Some("init") => init(&args[1..]),
        Some("--version" | "version") => {
            println!("landfall-server {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some(other) => Err(format!(
            "landfall-server has no command {other:?}; the commands are:\n{USAGE}"
        )),
        None => Err(format!(
            "landfall-server needs a command; the commands are:\n{USAGE}"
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

/// The clone the command is about and where its Landfall data lives.
pub(crate) struct Place {
    repo: landfall_git::Found,
    data: PathBuf,
}

impl Place {
    /// The clone's own folder: its working folder, or its git folder when it has none.
    pub(crate) fn folder(&self) -> &Path {
        self.repo
            .work_folder
            .as_deref()
            .unwrap_or(&self.repo.git_folder)
    }

    pub(crate) fn data(&self) -> &Path {
        &self.data
    }
}

fn place(args: &[String]) -> Result<Place, String> {
    let start = match flag(args, "--repo") {
        Some(path) => PathBuf::from(path),
        None => std::env::current_dir().map_err(|e| {
            format!("Could not tell which folder this is ({e}); give --repo the clone's path.")
        })?,
    };
    let repo = landfall_git::Git::find(&start).map_err(|_| {
        format!(
            "{} is not in a git repository; run this in a clone of the repository Landfall serves, or give --repo its path.",
            start.display()
        )
    })?;
    let data = flag(args, "--data")
        .map(PathBuf::from)
        .unwrap_or_else(|| repo.git_folder.join("landfall"));
    Ok(Place { repo, data })
}

/// Runs git in `folder` and hands back what it printed, or what it said was wrong.
fn git(folder: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(args)
        // A sign-in git cannot make on its own must fail, not wait for a person.
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("git could not start ({e})"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn serve(args: &[String]) -> Result<(), String> {
    let place = place(args)?;
    stay_up::retire_old_setup();
    let name = flag(args, "--remote").unwrap_or_else(|| "origin".to_string());
    let url = git(place.folder(), &["remote", "get-url", &name]).map_err(|_| {
        format!(
            "This clone has no remote named {name}; run serve in a clone of the repository, or give --remote one that `git remote` lists."
        )
    })?;
    let branch = match flag(args, "--branch") {
        Some(branch) => branch,
        None => landfall_door::branch::default_shared(&url)?,
    };
    if args.iter().any(|arg| arg == "--stay-up") {
        return stay_up::start(&place, &name, &branch);
    }
    let data = &place.data;
    std::fs::create_dir_all(data).map_err(|e| {
        format!(
            "Could not make the data folder {} ({e}); give --data a folder Landfall may write.",
            data.display()
        )
    })?;
    let git: Arc<dyn GitWork> = Arc::new(copy(&place, &url, &name, &branch)?);
    let results: Arc<dyn landfall_core::ResultStore> = Arc::new(
        landfall_results::SqliteResults::open(&data.join("results.sqlite")).map_err(|f| f.0)?,
    );
    let remote = landfall_door::remote::open(data, &url, &branch, git.clone()).map_err(|f| f.0)?;
    let files = Arc::new(landfall_door::remote::HandIns(remote.clone()));
    let runner = Arc::new(landfall_door::remote::ReportedChecks(remote.clone()));
    let parts = Parts {
        git,
        copy_out: None,
        results: results.clone(),
        files,
        runner,
        news: Arc::new(
            landfall_news::SqliteNews::open(&data.join("news.sqlite")).map_err(|f| f.0)?,
        ),
        work: Arc::new(
            landfall_work::SqliteWork::open(&data.join("work.sqlite")).map_err(|f| f.0)?,
        ),
    };
    let said = format!(
        "Landfall is taking work in through {name} and landing it on {branch}. Agents run `landfall helper` in their own clone, on a branch of their own. Stop with Ctrl-C.\n"
    );
    // Said in one write, so a reader that stops after the first line never cuts the rest off.
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(said.as_bytes()).and_then(|()| out.flush());
    drop(out);
    landfall_door::remote::RemoteDoor::new(remote, results)
        .serve(&Flow::new(parts).map_err(|f| f.0)?)
        .map_err(|f| f.0)
}

/// The server's own bare copy of the repository in the data folder, made from
/// the clone the first time, with its shared branch brought level with the
/// remote's, so the person's own clone and branches are never moved.
fn copy(place: &Place, url: &str, name: &str, branch: &str) -> Result<landfall_git::Git, String> {
    let copy = place.data.join("repo.git");
    let again = "then run serve again";
    if !copy.join("HEAD").is_file() {
        let made = Command::new("git")
            .args(["clone", "--bare", "--quiet"])
            .arg(place.folder())
            .arg(&copy)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| format!("git could not start ({e}); install git, {again}."))?;
        if !made.success() {
            let _ = std::fs::remove_dir_all(&copy);
            return Err(format!(
                "Could not make Landfall's copy of this clone in {}; check there is room and who may write there, {again}.",
                copy.display()
            ));
        }
    }
    let shared = format!("refs/heads/{branch}");
    let open = || {
        landfall_git::Git::open(&copy, branch).map_err(|_| {
            format!("{branch:?} is not a branch name git accepts; give --branch another, {again}.")
        })
    };
    let unreached = |e: String| {
        format!(
            "Could not read the branch {branch} from {name} ({e}); check this machine's network and git sign-in, and that {name} has {branch}, {again}."
        )
    };
    let repo = open()?;
    let Ok(tip) = repo.tip() else {
        // A branch the copy has never had is made as a clone would have made it.
        git(
            &copy,
            &["fetch", "--quiet", url, &format!("{shared}:{shared}")],
        )
        .map_err(unreached)?;
        return open();
    };
    git(&copy, &["fetch", "--quiet", url, &shared]).map_err(unreached)?;
    let theirs = CommitId(git(&copy, &["rev-parse", "FETCH_HEAD"]).map_err(unreached)?);
    let holds = |older: &CommitId, newer: &CommitId| {
        git(&copy, &["merge-base", "--is-ancestor", &older.0, &newer.0]).is_ok()
    };
    if holds(&theirs, &tip) {
        // Landings the remote has not had yet go out with the first push.
        return Ok(repo);
    }
    if !holds(&tip, &theirs) {
        return Err(format!(
            "{name}'s {branch} and Landfall's copy of it in {} each hold commits the other lacks, so Landfall cannot tell which is right; put what you need of Landfall's on {branch} at {name}, delete that copy, {again}.",
            copy.display()
        ));
    }
    match repo.move_shared(&tip, &theirs).map_err(|f| f.0)? {
        Move::Moved => Ok(repo),
        Move::SomeoneMovedIt => Err(format!(
            "Landfall's copy of {branch} moved while it was brought level with {name}; {again}."
        )),
    }
}

fn init(args: &[String]) -> Result<(), String> {
    let place = place(args)?;
    let Some(work) = &place.repo.work_folder else {
        return Err(format!(
            "This repository has no working folder, so {} was not written; run init in a clone, and commit it there.",
            landfall_checks::SETTINGS
        ));
    };
    let file = work.join(landfall_checks::SETTINGS);
    let said = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&file)
    {
        Ok(mut new) => {
            new.write_all(CHECKS_TEMPLATE.as_bytes()).map_err(|e| {
                format!(
                    "Could not write {} ({e}); check who may write there, then run init again.",
                    file.display()
                )
            })?;
            format!(
                "Wrote {}: fill in your checks, then commit it on the shared branch.",
                file.display()
            )
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => format!(
            "{} is already there, so it was left as it is.",
            file.display()
        ),
        Err(e) => {
            return Err(format!(
                "Could not write {} ({e}); check who may write there, then run init again.",
                file.display()
            ));
        }
    };
    println!("{said}");
    Ok(())
}
