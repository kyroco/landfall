//! The `landfall-server` program, the one that keeps the repository. It picks
//! each part the server uses once and hands them to the core, and it holds
//! the owner's commands: set up, the setup of a
//! Mac that serves a GitHub repository (setup.rs), and turning it off and on
//! (power.rs).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::Arc;
use std::time::Duration;

use landfall_core::{Flow, FrontDoor, GitWork, Parts};
use landfall_door::link::{HelperChecks, HelperFiles, HelperLink};

mod lock;
mod power;
mod setup;

const USAGE: &str = "\
landfall-server serve [--branch <name>] [--listen <address>] [--copy-to <owner/name>]
landfall-server serve --remote <name> [--branch <name>]
landfall-server init
landfall-server setup <owner/name> --address <host name> [--branch <name>] [--listen <address>]
landfall-server stop [<name>]
landfall-server start [<name>]
landfall-server --version
    Run each but setup in the repository. --repo <path> names another repository,
    and --data <folder> another place for Landfall's data than <git folder>/landfall.
    setup makes a Mac serve a GitHub repository to cloud agents through a
    Cloudflare Tunnel at that host name, starting at each login.
    stop turns off the tunnel and the server setup made, and keeps them off
    when you log in; start turns them on again and says if the address answers.
    Name the repository, such as masthead, only if setup serves more than one.
    serve --remote takes work in through that remote of the repository, such as
    origin, signed in as git on this machine is, and listens nowhere.
";

/// The server's own settings file, in the data folder, so it is no check's input.
const SERVER_SETTINGS: &str = "settings.toml";

/// Where the server listens when nothing says otherwise: this machine only, since the lock at Cloudflare's edge is the one check of who comes in (ADR-0023).
const LISTEN: &str = "127.0.0.1:7777";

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
        Some("init") => init(&args[1..]),
        Some("setup") => setup::setup(&args[1..]),
        Some("stop") => power::stop(&args[1..]),
        Some("start") => power::start(&args[1..]),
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

/// The repository the command is about and where its Landfall data lives.
struct Place {
    repo: landfall_git::Found,
    data: PathBuf,
}

fn place(args: &[String]) -> Result<Place, String> {
    let start = match flag(args, "--repo") {
        Some(path) => PathBuf::from(path),
        None => std::env::current_dir().map_err(|e| {
            format!("Could not tell which folder this is ({e}); give --repo the repository's path.")
        })?,
    };
    let repo = landfall_git::Git::find(&start).map_err(|_| {
        format!(
            "{} is not in a git repository; run this in the repository Landfall serves, or give --repo its path.",
            start.display()
        )
    })?;
    let data = flag(args, "--data")
        .map(PathBuf::from)
        .unwrap_or_else(|| repo.git_folder.join("landfall"));
    Ok(Place { repo, data })
}

/// The server's settings: a flag wins over the settings file, which wins over the default.
struct ServerSettings {
    branch: String,
    listen: String,
    copy_to: Option<String>,
}

fn server_settings(args: &[String], place: &Place) -> Result<ServerSettings, String> {
    let file = place.data.join(SERVER_SETTINGS);
    let mut settings = ServerSettings {
        branch: String::new(),
        listen: LISTEN.to_string(),
        copy_to: None,
    };
    let mut branch = place.repo.branch.clone();
    match std::fs::read(&file) {
        Ok(bytes) => {
            let text = String::from_utf8(bytes).map_err(|_| {
                format!(
                    "{} should be text in UTF-8; save it as UTF-8, then start the server again.",
                    file.display()
                )
            })?;
            // No message quotes the file, since it reaches the server's log; each names the line.
            let at = |span: std::ops::Range<usize>| landfall_checks::line_of(&text, span.start);
            let wrong = |line: usize, setting: &str, right: &str| {
                format!(
                    "{} line {line}: {setting} should be {right}; mend it, then start the server again.",
                    file.display()
                )
            };
            let table = toml::de::DeTable::parse(&text).map_err(|e| {
                format!(
                    "{} line {} is not a setting; a setting is written as name = \"value\", then start the server again.",
                    file.display(),
                    e.span().map_or(1, at)
                )
            })?;
            for (key, value) in table.get_ref() {
                let line = at(key.span());
                let value = value.get_ref().as_str().map(str::to_string);
                match key.get_ref().as_ref() {
                    "branch" => {
                        branch = Some(value.ok_or_else(|| {
                            wrong(line, "branch", "a branch name in quotes, such as \"main\"")
                        })?)
                    }
                    "listen" => {
                        settings.listen = value.ok_or_else(|| {
                            wrong(
                                line,
                                "listen",
                                "an address in quotes, such as \"127.0.0.1:7777\"",
                            )
                        })?
                    }
                    "copy_to" => {
                        settings.copy_to = Some(value.ok_or_else(|| {
                            wrong(
                                line,
                                "copy_to",
                                "a GitHub repository in quotes, such as \"kyroco/landfall\"",
                            )
                        })?)
                    }
                    _ => {
                        return Err(format!(
                            "{} line {line} is not a setting; the settings are branch, listen and copy_to.",
                            file.display()
                        ));
                    }
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!(
                "Could not read {} ({e}); check who may read it, then start the server again.",
                file.display()
            ));
        }
    }
    if let Some(given) = flag(args, "--branch") {
        branch = Some(given);
    }
    if let Some(given) = flag(args, "--listen") {
        settings.listen = given;
    }
    if let Some(given) = flag(args, "--copy-to") {
        settings.copy_to = Some(given);
    }
    settings.branch = branch.ok_or_else(|| {
        format!(
            "HEAD names no branch, so Landfall cannot tell which branch agents land on; set branch in {} or give --branch.",
            file.display()
        )
    })?;
    if settings.listen.parse::<std::net::SocketAddr>().is_err() {
        return Err(format!(
            "listen should be an address with a port, such as \"{LISTEN}\"; mend it in {} or in --listen.",
            file.display()
        ));
    }
    if let Some(copy_to) = &settings.copy_to {
        let parts: Vec<&str> = copy_to.split('/').collect();
        if parts.len() != 2
            || parts
                .iter()
                .any(|part| part.is_empty() || part.contains(char::is_whitespace))
        {
            return Err(format!(
                "copy_to should be a GitHub repository as owner/name, such as \"kyroco/landfall\"; mend it in {} or in --copy-to.",
                file.display()
            ));
        }
    }
    Ok(settings)
}

fn serve(args: &[String]) -> Result<(), String> {
    let place = place(args)?;
    let settings = server_settings(args, &place)?;
    let data = place.data.clone();
    std::fs::create_dir_all(&data).map_err(|e| {
        format!(
            "Could not make the data folder {} ({e}); give --data a folder Landfall may write.",
            data.display()
        )
    })?;
    if let Some(name) = flag(args, "--remote") {
        return serve_remote(&place, &settings, &name);
    }
    if lock::tunnel_unlocked(&data) {
        return Err(
            "This server's Cloudflare Tunnel was set up with no lock at Cloudflare's edge; run the setup line again, which adds the lock, and the server starts by itself after."
                .to_string(),
        );
    }
    let git: Arc<dyn GitWork> = Arc::new(
        landfall_git::Git::open(&place.repo.git_folder, &settings.branch).map_err(|_| {
            format!(
                "branch should be a branch name git accepts, such as \"main\"; mend it in {} or in --branch.",
                data.join(SERVER_SETTINGS).display()
            )
        })?,
    );
    let tip = git.tip().map_err(|_| {
        format!(
            "The repository has no branch named {}; set branch in {} or give --branch a branch it has.",
            settings.branch,
            data.join(SERVER_SETTINGS).display()
        )
    })?;
    checks_read(&*git, &tip, &settings.branch)?;
    // With no key GitHub refuses every push, so the owner hears it now, not never.
    if let Some(repository) = &settings.copy_to
        && std::env::var(landfall_github::TOKEN_SETTING)
            .unwrap_or_default()
            .is_empty()
    {
        return Err(format!(
            "copy_to names {repository}, but {} is not set, so GitHub would refuse every copy; set it to a GitHub key that may push there, then start the server again.",
            landfall_github::TOKEN_SETTING
        ));
    }
    let copy_out = match &settings.copy_to {
        Some(repository) => {
            let github = landfall_github::GitHub::start(
                git.clone(),
                landfall_github::Settings {
                    repository: repository.clone(),
                    branch: settings.branch.clone(),
                },
                Duration::from_secs(60),
            )
            .map_err(|f| f.0)?;
            Some(Arc::new(github) as Arc<dyn landfall_core::CopyOut>)
        }
        None => None,
    };
    let link = HelperLink::new(&settings.branch, git.clone());
    let door = landfall_door::server::open(&settings.listen, link.clone())
        .map_err(|f| {
            format!(
                "{}; set listen in {} or give --listen an address of this machine that is free, such as \"{LISTEN}\".",
                f.0,
                data.join(SERVER_SETTINGS).display()
            )
        })?;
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
    let address = format!("http://{}", door.address());
    let mut said = format!("Landfall is listening at {address}\n");
    said += &format!(
        "It lands work on the branch {} of {}.\n",
        settings.branch,
        place.repo.git_folder.display()
    );
    match &settings.copy_to {
        Some(repository) => said += &format!("Each landing is copied to GitHub's {repository}.\n"),
        None => {
            said += &format!(
                "Landings are not copied to GitHub; set copy_to in {}, and {} to a GitHub key that may push there, to copy them.\n",
                data.join(SERVER_SETTINGS).display(),
                landfall_github::TOKEN_SETTING
            )
        }
    }
    if let Some(work) = &place.repo.work_folder
        && place.repo.branch.as_deref() == Some(settings.branch.as_str())
    {
        said += &format!(
            "Landfall moves {} as work lands, so do not commit on {} in {}; work in another clone, or on another branch.\n",
            settings.branch,
            settings.branch,
            work.display()
        );
    }
    said += &format!(
        "To connect agents, run this on each agent's machine, with a name of its own, and your tunnel's address in place of this one if it has one:\n    {}\n",
        connect(&address, "<name>")
    );
    // Said in one write, so a reader that stops after the first line never cuts the rest off.
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(said.as_bytes()).and_then(|()| out.flush());
    drop(out);
    door.serve(&Flow::new(parts).map_err(|f| f.0)?)
        .map_err(|f| f.0)
}

/// Says what is wrong with landfall.toml at `tip`, so a mistake in the checks
/// is found now by the owner, not later by every agent.
fn checks_read(
    git: &dyn GitWork,
    tip: &landfall_core::CommitId,
    branch: &str,
) -> Result<(), String> {
    if let Some(bytes) = git.read(tip, landfall_checks::SETTINGS).map_err(|f| f.0)? {
        landfall_checks::check_settings(&bytes).map_err(|f| {
            format!(
                "{} on the branch {branch}; mend it there, then start the server again.",
                f.0
            )
        })?;
    }
    Ok(())
}

/// Serves through the remote `name` of the repository: agents hand work in on
/// their own branches there, and the answers go back there (ADR-0024).
fn serve_remote(place: &Place, settings: &ServerSettings, name: &str) -> Result<(), String> {
    let data = &place.data;
    if settings.copy_to.is_some() {
        return Err(format!(
            "copy_to is not used with --remote, since Landfall pushes the shared branch to the remote itself; take copy_to out of {}, then start the server again.",
            data.join(SERVER_SETTINGS).display()
        ));
    }
    let url = Command::new("git")
        .arg("--git-dir")
        .arg(&place.repo.git_folder)
        .args(["remote", "get-url", name])
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|url| !url.is_empty())
        .ok_or_else(|| {
            format!(
                "The repository has no remote named {name}; give --remote one that `git remote` lists, such as origin."
            )
        })?;
    let git: Arc<dyn GitWork> = Arc::new(
        landfall_git::Git::open(&place.repo.git_folder, &settings.branch).map_err(|f| f.0)?,
    );
    // The server runs no check with --remote, so it reads no landfall.toml; the agents' side does.
    git.tip().map_err(|_| {
        format!(
            "The repository has no branch named {}; set branch in {} or give --branch a branch it has.",
            settings.branch,
            data.join(SERVER_SETTINGS).display()
        )
    })?;
    let results: Arc<dyn landfall_core::ResultStore> = Arc::new(
        landfall_results::SqliteResults::open(&data.join("results.sqlite")).map_err(|f| f.0)?,
    );
    let remote =
        landfall_door::remote::open(data, &url, &settings.branch, git.clone()).map_err(|f| f.0)?;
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
    let mut said = format!(
        "Landfall takes work in through the remote {name}, and lands it on the branch {} of {}.\n",
        settings.branch,
        place.repo.git_folder.display()
    );
    if let Some(work) = &place.repo.work_folder
        && place.repo.branch.as_deref() == Some(settings.branch.as_str())
    {
        said += &format!(
            "Landfall moves {} as work lands, so do not commit on {} in {}; work in another clone, or on another branch.\n",
            settings.branch,
            settings.branch,
            work.display()
        );
    }
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(said.as_bytes()).and_then(|()| out.flush());
    drop(out);
    landfall_door::remote::RemoteDoor::new(remote, results)
        .serve(&Flow::new(parts).map_err(|f| f.0)?)
        .map_err(|f| f.0)
}

/// Where the newest release's install script is downloaded from.
const INSTALL: &str = "https://github.com/kyroco/landfall/releases/latest/download/install.sh";

/// The one command an agent's machine runs to install Landfall and reach the server at `address`.
fn connect(address: &str, name: &str) -> String {
    format!("curl -fsSL {INSTALL} | sh -s -- connect --server {address} --name {name}")
}

fn init(args: &[String]) -> Result<(), String> {
    let place = place(args)?;
    let mut said = String::new();
    match &place.repo.work_folder {
        Some(work) => {
            let file = work.join(landfall_checks::SETTINGS);
            if write_new(&file, CHECKS_TEMPLATE)? {
                said += &format!(
                    "Wrote {}: fill in your checks, then commit it on the branch agents land on.\n",
                    file.display()
                );
            } else {
                said += &format!(
                    "{} is already there, so it was left as it is.\n",
                    file.display()
                );
            }
        }
        None => {
            said += &format!(
                "This repository has no working folder, so {} was not written; run init in a clone, and commit it there.\n",
                landfall_checks::SETTINGS
            )
        }
    }
    let file = place.data.join(SERVER_SETTINGS);
    let branch = place.repo.branch.as_deref().unwrap_or("main");
    let text = format!(
        "# The Landfall server's own settings. A flag given to landfall-server serve\n\
         # wins over this file. The key for GitHub is never kept here: it is read\n\
         # from the machine setting LANDFALL_GITHUB_TOKEN.\n\
         \n\
         # The branch agents land their work on.\n\
         branch = \"{branch}\"\n\
         \n\
         # The address the server listens at; a tunnel to agents points here.\n\
         listen = \"{LISTEN}\"\n\
         \n\
         # The GitHub repository each landing is copied to, as owner/name; remove the # to copy.\n\
         # copy_to = \"owner/name\"\n"
    );
    std::fs::create_dir_all(&place.data).map_err(|e| {
        format!(
            "Could not make the data folder {} ({e}); give --data a folder Landfall may write.",
            place.data.display()
        )
    })?;
    if write_new(&file, &text)? {
        said += &format!(
            "Wrote {}: the server's own settings, each with what it does.\n",
            file.display()
        );
    } else {
        said += &format!(
            "{} is already there, so it was left as it is.\n",
            file.display()
        );
    }
    print!("{said}");
    Ok(())
}

/// Writes `text` to `file` only when no such file is there, and says whether it wrote.
fn write_new(file: &Path, text: &str) -> Result<bool, String> {
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(file)
    {
        Ok(mut new) => new.write_all(text.as_bytes()).map(|()| true).map_err(|e| {
            format!(
                "Could not write {} ({e}); check who may write there, then run init again.",
                file.display()
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(format!(
            "Could not write {} ({e}); check who may write there, then run init again.",
            file.display()
        )),
    }
}
