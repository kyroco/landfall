//! The `landfall-server` program, the one that keeps the repository. Run in a
//! clone, it takes work in through the clone's remote (ADR-0024), picking each
//! part the server uses once and handing them to the core, and it holds the
//! owner's other commands: staying up after a restart (stay_up.rs), showing
//! what the server is doing (watch.rs), changing its settings on a screen
//! (config.rs), and writing the checks file.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::Arc;
use std::time::Duration;

use landfall_core::{CommitId, Flow, FrontDoor, GitWork, Move, Parts};

mod config;
#[path = "../../flags.rs"]
mod flags;
mod keys;
#[path = "../../notice.rs"]
mod notice;
mod saved;
mod stay_up;
mod toml_file;
mod update;
mod watch;

const USAGE: &str = "\
landfall-server start --stay-up   start the server, and again after each restart
landfall-server start             run the server in this terminal
landfall-server stop              stop the server that --stay-up started
landfall-server watch             show what the server is doing, and what it did
landfall-server config            change the server's settings, and the repository's, on a screen
landfall-server init              write the checks file, landfall.toml
landfall-server --version         show which version this is

Run each in a clone of the repository. For flags: landfall-server <command> --help
";

/// The flags of one command, shown for `landfall-server <command> --help`.
fn flags_of(command: &str) -> Option<&'static str> {
    Some(match command {
        "start" | "serve" => {
            "\
landfall-server start [--stay-up] [--remote <name>] [--branch <name>] [--check-github-every <time>] [--agent-limit <time>] [--ssh-key <file>] [--agents-run-tests-without-sandbox] [--fixing-agent-may-run <command>]... [--repo <path>]
  --stay-up  run in the background, now and after each restart
  --agents-run-tests-without-sandbox  on a machine where Claude Code's sandbox can't run, let the merge and fixing agents run the tests and checks anyway (off: they run none, and Landfall runs them after each landing; with the sandbox, this changes nothing)
  --fixing-agent-may-run  one more command the fixing agent may run, exactly as written, such as 'node site/build.mjs'; give it once for each command, and those given take the place of the ones saved before (none; where the agents run no tests, it runs none of these either)
  --ssh-key  the SSH key file Landfall signs in to the remote with, in place of this machine's own sign-in
  --agent-limit  how long a merge agent, or one command after a landing, may run before it is asked to stop, such as 20m or 90s (10m)
  --check-github-every  how long to wait between two checks of GitHub for new work, from 2s to 1m (10s)
  --remote   the remote work comes in through (origin)
  --branch   the shared branch (landing when the remote has it, else its default branch)
  --repo     the clone to run in, when it is not this folder
"
        }
        "watch" => {
            "\
landfall-server watch [--last <time>] [--remote <name>] [--repo <path>]
  --last    how far back to show what was done, such as 2h, 45m or 90s (30m)
  --remote  the remote the server takes work in through (origin)
  --repo    a clone of the repository, when it is not this folder
"
        }
        "stop" | "init" | "config" => {
            "\
landfall-server stop | init | config  [--repo <path>]
  --repo  the clone to run in, when it is not this folder
"
        }
        _ => return None,
    })
}

/// The sentence for an agent's command typed at this program.
fn agent_command(command: &str) -> Option<String> {
    match command {
        "check" | "done" | "state" | "wait" | "helper" | "mcp" => Some(format!(
            "{command} is an agent's command; run landfall {command}."
        )),
        _ => None,
    }
}

/// How the server's first line starts, once it has reached the remote and takes work in.
pub(crate) const TAKING: &str = "Landfall is taking work in";

/// The option for how often the server looks at the remote for new work.
pub(crate) const CHECK_EVERY: &str = "--check-github-every";

/// The remote work comes in through unless the owner names another.
pub(crate) const ORIGIN: &str = "origin";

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

# What the server runs after each landing, on its own machine, with no
# database. list prints one test name a line: every one when $1 is empty, else
# those that may have changed since the commit $1. run gets test names as $1
# and on, and ends with exit code 77 when they cannot run without something
# this machine lacks. A line it prints that starts with
# "landfall: cannot run here:" says why. Each check is run whole at every run.
# With helpers set, what broke and nobody took on is fixed by a Claude agent,
# which may start up to that many helpers. Leave it out and Landfall only says
# what broke.
# [after_landing]
# list = "ls tests/*.sh"
# run = "for test in \"$@\"; do sh \"$test\" || exit 1; done"
# runners = 2
# together = 50
# helpers = 3
# [after_landing.checks]
# lint = "cargo clippy -- -D warnings"
"#;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(flags) = args
        .first()
        .filter(|_| args[1..].iter().any(|arg| arg == "--help"))
        .and_then(|command| flags_of(command))
    {
        print!("{flags}");
        return ExitCode::SUCCESS;
    }
    let in_a_clone = flags::Takes {
        valued: &["--repo", "--data"],
        alone: &[],
        words: 0,
    };
    let start = flags::Takes {
        valued: &[
            "--repo",
            "--data",
            "--remote",
            "--branch",
            CHECK_EVERY,
            "--agent-limit",
            "--ssh-key",
            landfall_merge::FIXING_AGENT_MAY_RUN,
        ],
        alone: &[
            "--stay-up",
            landfall_merge::TESTS_WITHOUT_SANDBOX,
            stay_up::IN_BACKGROUND,
        ],
        words: 0,
    };
    let watching = flags::Takes {
        valued: &["--repo", "--data", "--remote", "--last"],
        alone: &[],
        words: 0,
    };
    let given = |command: &str, takes: &flags::Takes| {
        flags::checked(&format!("landfall-server {command}"), &args[1..], takes)
    };
    let ended = match args.first().map(String::as_str) {
        // serve is the old name, kept so a launch agent written before 0.2.3 still starts.
        Some("start" | "serve") => given("start", &start).and_then(|args| serve(&args)),
        Some("stop") => given("stop", &in_a_clone)
            .and_then(|args| place(&args))
            .and_then(|place| stay_up::stop(&place)),
        Some("watch") => given("watch", &watching).and_then(|args| watch(&args)),
        Some("config") => given("config", &in_a_clone)
            .and_then(|args| config::terminal().and_then(|()| place(&args)))
            .and_then(|place| config::config(&place)),
        Some("init") => given("init", &in_a_clone).and_then(|args| init(&args)),
        Some("--version" | "version") => {
            println!("landfall-server {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("--help" | "help") => {
            print!("{USAGE}");
            Ok(())
        }
        Some(other) => Err(agent_command(other).unwrap_or_else(|| {
            format!(
                "landfall-server has no command {other:?}.\n\n{}",
                USAGE.trim_end()
            )
        })),
        None => Err(USAGE.trim_end().to_string()),
    };
    match ended {
        Ok(()) => ExitCode::SUCCESS,
        Err(sentence) => {
            say(&args)(&sentence);
            ExitCode::from(2)
        }
    }
}

/// Whether the server was started by the setup that --stay-up wrote.
fn background(args: &[String]) -> bool {
    args.iter().any(|arg| arg == stay_up::IN_BACKGROUND)
}

/// How the server says a sentence: in its log, after the time, when the launch agent started it, else plainly.
fn say(args: &[String]) -> fn(&str) {
    if background(args) {
        landfall_door::remote::say
    } else {
        |sentence| eprintln!("{sentence}")
    }
}

/// What start says when the shared branch's landfall.toml runs something after a landing and leaves fixing off: that Landfall can fix what breaks, and how to turn it on (LAND-131).
fn fixing_off(branch: &str) -> String {
    format!(
        "Landfall can also fix what breaks after a landing: add `helpers = 3` under [after_landing] in landfall.toml on {branch}, and when nobody has claimed a break, the server starts a Claude agent on it that may bring in up to 3 helpers. Without it, Landfall only says what broke."
    )
}

/// What start says when no --branch was given and the remote has no landing branch, so work lands on its default branch: that it does, and what to do about it (LAND-150).
fn on_the_default_branch(remote: &str, branch: &str) -> String {
    format!(
        "Work lands on {branch}, the default branch of {remote}, since {remote} has no branch named landing. If you deploy from {branch}, or want to choose when landed work reaches it, run `git fetch {remote} && git push {remote} {remote}/{branch}:refs/heads/landing` and start again; to keep landing on {branch}, start with `--branch {branch}` and this is not said again."
    )
}

/// What start says when the shared branch's landfall.toml names nothing to run after a landing, or there is none: that nothing is tested, and how to name the tests (LAND-150).
fn tested_nothing(branch: &str) -> String {
    format!(
        "Nothing is tested after a landing, since landfall.toml on {branch} names nothing to run after one: name your tests under [after_landing.checks] in landfall.toml, which `landfall-server init` writes for you to fill in, and commit it on {branch}."
    )
}

/// What start says, where it was typed, about the shared branch's landfall.toml, `settings` (None when there is none): that nothing is tested after a landing, or that Landfall can fix what breaks.
fn about_settings(settings: Option<&[u8]>, branch: &str) -> Option<String> {
    let settings = settings.unwrap_or_default();
    if landfall_merge::tests_nothing(settings) {
        Some(tested_nothing(branch))
    } else if landfall_merge::fixes_nothing(settings) {
        Some(fixing_off(branch))
    } else {
        None
    }
}

/// The shared branch's landfall.toml in the newer of the two copies this machine holds, for start --stay-up, which fetches nothing itself: the server's own copy, which every landing goes through, unless the clone's last fetch holds commits the copy lacks, as after a push from the clone while no server ran, and then only while that fetch is the tip of the remote at `url`. Some(None) when that copy holds no landfall.toml, and None when neither copy can be trusted.
fn last_seen_settings(
    place: &Place,
    remote: &str,
    url: &str,
    ssh: Option<&str>,
    branch: &str,
) -> Option<Option<Vec<u8>>> {
    let fetched = format!("refs/remotes/{remote}/{branch}");
    let in_clone = git(
        place.folder(),
        &["rev-parse", "--verify", "--quiet", &fetched],
        None,
    )
    .ok()
    .map(CommitId);
    let copy = place.data.join("repo.git");
    if copy.join("HEAD").is_file() {
        let copy = landfall_git::Git::open(&copy, branch).ok()?;
        let tip = copy.tip().ok()?;
        if in_clone
            .as_ref()
            .is_none_or(|fetched| copy.holds(&tip, fetched).unwrap_or(false))
        {
            return copy.read(&tip, "landfall.toml").ok();
        }
    }
    // A branch the clone never fetched says nothing either way, and nor does a fetch older than the remote's tip, which may hold a landfall.toml since changed.
    let in_clone = in_clone?;
    let tip = git(
        place.folder(),
        &["ls-remote", url, &format!("refs/heads/{branch}")],
        ssh,
    )
    .ok()?;
    if tip.split_whitespace().next() != Some(in_clone.0.as_str()) {
        return None;
    }
    Some(
        git(
            place.folder(),
            &["show", &format!("{fetched}:landfall.toml")],
            None,
        )
        .ok()
        .map(String::into_bytes),
    )
}

/// The time `said` gives for `flag`: minutes with m or no letter, hours with h, seconds with s.
fn time(flag: &str, said: &str) -> Result<Duration, String> {
    let (number, unit) = match (said.strip_suffix('s'), said.strip_suffix('h')) {
        (Some(number), _) => (number, 1),
        (_, Some(number)) => (number, 3600),
        _ => (said.strip_suffix('m').unwrap_or(said), 60),
    };
    match number
        .parse::<u64>()
        .ok()
        .and_then(|count| count.checked_mul(unit))
    {
        Some(secs) if secs > 0 => Ok(Duration::from_secs(secs)),
        _ => Err(format!(
            "{flag} takes a time such as 20m or 90s, not {said:?}."
        )),
    }
}

/// The time `said` gives for `CHECK_EVERY`. Under 2 seconds is noise, and over a minute comes too near the 2 minutes an agent waits for its answer.
fn check_every(said: &str) -> Result<Duration, String> {
    time(CHECK_EVERY, said)
        .ok()
        .filter(|every| (Duration::from_secs(2)..=Duration::from_secs(60)).contains(every))
        .ok_or_else(|| {
            format!("{CHECK_EVERY} takes a time from 2s to 1m, such as 10s, not {said:?}.")
        })
}

/// Shows what this repository's server is doing, whichever clone or worktree of it on this machine the server runs in.
fn watch(args: &[String]) -> Result<(), String> {
    let place = place(args)?;
    let url = remote_url(&place, place.options.remote())?;
    let last = flag(args, "--last").unwrap_or_else(|| "30m".to_string());
    watch::watch(
        &names(&place, &url),
        time("--last", &last)?,
        &place.own().join("server.log"),
    )
}

/// The address of the clone's remote named `name`.
fn remote_url(place: &Place, name: &str) -> Result<String, String> {
    git(place.folder(), &["remote", "get-url", name], None).map_err(|_| {
        format!(
            "This clone has no remote named {name}; run this in a clone of the repository, or give --remote one that `git remote` lists."
        )
    })
}

/// The full path of the SSH key file `given` for --ssh-key, once it is known to be there and readable.
fn ssh_key(given: &str) -> Result<PathBuf, String> {
    let unread = |e: std::io::Error| {
        format!(
            "Landfall could not read the key {given} given to --ssh-key ({e}); give the path of a private key file this user may read."
        )
    };
    let key = std::fs::canonicalize(given).map_err(unread)?;
    // Read once only to prove it can be; what it holds is never kept or written.
    std::fs::read(&key).map_err(unread)?;
    Ok(key)
}

/// Says so when the key at `key` would not be used, since the remote `name` at `url` is not reached over ssh.
fn used_by(key: &Path, name: &str, url: &str) -> Result<(), String> {
    if over_ssh(url) {
        return Ok(());
    }
    Err(format!(
        "The key {} given to --ssh-key is used only over ssh, and {name} is not reached over ssh; set {name} to the repository's ssh address, such as git@github.com:owner/repo.git, then start again.",
        key.display()
    ))
}

/// Whether git reaches the remote at `url` through ssh, the only way an SSH key is used.
fn over_ssh(url: &str) -> bool {
    match url.split_once("://") {
        Some((scheme, _)) => ["ssh", "git+ssh", "ssh+git"].contains(&scheme),
        // A short address such as git@host:path is ssh, as git reads it, when a colon comes before any slash.
        None => url
            .find(':')
            .is_some_and(|colon| !url[..colon].contains('/')),
    }
}

/// The value given after `flag`, if any, in args `flags::checked` has read.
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
    /// The server's options: those typed, over those saved.
    options: saved::Options,
    /// The options saved here before, if any were.
    saved: Option<saved::Options>,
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

    /// The clone's own Landfall folder, which holds the saved options and the background server's log, even when the data is kept elsewhere.
    pub(crate) fn own(&self) -> PathBuf {
        self.repo.git_folder.join("landfall")
    }

    /// The clone's folder name, with every character a path or a launch agent's name could trip over made a dash.
    pub(crate) fn name(&self) -> String {
        folder_name(self.folder())
    }
}

/// A clone's folder name, with every character a path or a launch agent's name could trip over made a dash.
pub(crate) fn folder_name(folder: &Path) -> String {
    folder
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-_.".contains(c) {
                c
            } else {
                '-'
            }
        })
        .collect()
}

/// Where the built copies of this clone's repository are kept: in the owner's home folder, since Claude Code lets no agent change a file anywhere under a .git folder.
fn built_copies(place: &Place) -> Result<PathBuf, String> {
    // Asks the system when HOME is not set, as it may not be for a service on Linux.
    let home = std::env::home_dir().ok_or(
        "Landfall found no home folder to keep its built copies of the repository in; set HOME.",
    )?;
    let data = std::fs::canonicalize(&place.data).unwrap_or_else(|_| place.data.clone());
    // Two clones can have folders of the same name, so the whole path is hashed too.
    let hash = fnv(data.as_os_str().as_encoded_bytes());
    let name = place.name();
    Ok(home
        .join(".landfall/copies")
        .join(format!("{name}-{hash:016x}")))
}

/// Whether `folder` may still hold a repository of its own: a clone's .git, a bare repository's HEAD, or a worktree's .git file whose git folder is still there. Only one where none is there at all holds none, and one that cannot be read for now may.
fn holds_a_repository(folder: &Path) -> bool {
    let there =
        |at: &Path| !std::fs::metadata(at).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    let dot_git = folder.join(".git");
    if std::fs::metadata(&dot_git).is_ok_and(|meta| meta.is_file()) {
        // A worktree's .git names its git folder, which goes with the clone it belongs to.
        return std::fs::read_to_string(&dot_git).map_or(true, |text| {
            text.lines()
                .find_map(|line| line.strip_prefix("gitdir: "))
                .is_none_or(|named| there(&folder.join(named.trim()).join("HEAD")))
        });
    }
    there(&dot_git.join("HEAD")) || there(&folder.join("HEAD"))
}

fn place(args: &[String]) -> Result<Place, String> {
    let start = match flag(args, "--repo") {
        // Whole, since git is run in the clone with paths that start from here.
        Some(path) => std::path::absolute(&path).unwrap_or(PathBuf::from(path)),
        None => std::env::current_dir().map_err(|e| {
            format!("Could not tell which folder this is ({e}); give --repo the clone's path.")
        })?,
    };
    let repo = landfall_git::Git::find(&start).map_err(|fault| {
        if holds_a_repository(&start) {
            format!(
                "Landfall could not open the clone at {} ({}); fix what git says, then start again.",
                start.display(),
                fault.0
            )
        } else {
            format!(
                "{} is not in a git repository; run this in a clone of the repository Landfall serves, or give --repo its path.",
                start.display()
            )
        }
    })?;
    let own = repo.git_folder.join("landfall");
    let kept = saved::Options::read(&own)?;
    let saved = kept.clone();
    let options = match kept {
        // A setup file is written once, so what it names is older than what was saved since.
        Some(kept) if background(args) => kept,
        // Also those in the setup of an older Landfall, which saved none. It names a branch whether or not the owner chose one, and the server goes on landing there.
        kept => saved::Options::typed(args).over(kept.unwrap_or_default()),
    }
    .plain(&own);
    let data = options.data.as_ref().map_or(own, PathBuf::from);
    let mut place = Place {
        repo,
        data,
        options,
        saved,
    };
    // A remote the clone does not have is refused by whatever needs it.
    if let Ok(url) = remote_url(&place, place.options.remote()) {
        place.data = saved::data_of(place.data.clone(), &names(&place, &url), &|from| {
            names(&place, from)
        });
    }
    Ok(place)
}

/// Runs git in `folder`, signing in through `ssh` when the server has a key of its own, and hands back what it printed, or what it said was wrong.
fn git(folder: &Path, args: &[&str], ssh: Option<&str>) -> Result<String, String> {
    // What reaches the remote is ended when the remote goes silent, so a server starting on a bad network ends and is started again.
    if let Some(at) = args
        .iter()
        .position(|arg| ["ls-remote", "fetch", "push"].contains(arg))
    {
        let mut git = Command::new("git");
        git.arg("-C").arg(folder).args(&args[..=at]);
        if args[at] != "ls-remote" {
            git.arg("--progress");
        }
        git.args(&args[at + 1..])
            .envs(ssh.map(|ssh| ("GIT_SSH_COMMAND", ssh)));
        return landfall_door::remote::watched(git, args[at])
            .0
            .map_err(|fault| fault.0);
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(args)
        .envs(ssh.map(|ssh| ("GIT_SSH_COMMAND", ssh)))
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

/// How many files the server, and each program it runs, may have open at once.
const OPEN_FILES: libc::rlim_t = 10240;

/// Raises the limit on open files to `OPEN_FILES`, or as near as the machine allows, since macOS starts a background program with 256 and a type check can need thousands.
fn open_more_files() {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: both calls only read or write `limit`, which outlives them.
    unsafe {
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) == 0 && limit.rlim_cur < OPEN_FILES {
            limit.rlim_cur = OPEN_FILES.min(limit.rlim_max);
            // A machine that refuses leaves the limit as it was, and the server works as before.
            libc::setrlimit(libc::RLIMIT_NOFILE, &limit);
        }
    }
}

/// FNV-1a, which every version of Landfall works out alike, so a name made from it stays the same across releases.
fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The host ssh reaches for `host`, which the SSH settings may give a nickname, such as github-work for github.com; `host` itself when ssh does not say.
fn ssh_host(host: &str) -> String {
    // A host that reads as a flag is never handed to ssh.
    if host.starts_with('-') {
        return host.to_string();
    }
    Command::new("ssh")
        .args(["-G", host])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .find_map(|line| line.strip_prefix("hostname ").map(str::to_string))
        })
        .unwrap_or_else(|| host.to_string())
}

/// The repository a remote address names, the same however a clone spells it: `git@github.com:owner/repo.git`, `https://github.com/owner/repo` and `ssh://git@github.com/owner/repo/` are all `github.com/owner/repo`. A remote in a folder on this machine is that folder's full path, read from `folder`, the clone.
fn repository(url: &str, folder: &Path) -> String {
    let local = |path: &str| {
        let path = folder.join(path);
        std::fs::canonicalize(&path)
            .unwrap_or(path)
            .display()
            .to_string()
    };
    let (host, path) = match url.split_once("://") {
        Some(("file", path)) => return local(path),
        // The part before the first slash is who signs in, the host and its port; only the host names the repository.
        Some((_, rest)) => {
            let (at, path) = rest.split_once('/').unwrap_or((rest, ""));
            let host = at.rsplit_once('@').map_or(at, |(_, host)| host);
            (host.split(':').next().unwrap_or(host), path)
        }
        None if over_ssh(url) => {
            let (at, path) = url.split_once(':').unwrap_or((url, ""));
            (at.rsplit_once('@').map_or(at, |(_, host)| host), path)
        }
        None => return local(url),
    };
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    // GitHub and the other hosts take owner and repository in any case.
    format!("{host}/{path}").to_lowercase()
}

/// `text` as one word a shell reads back as it is, so a command given to be typed works with a path that holds a space.
fn shell_word(text: &str) -> String {
    if !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+:@%,=".contains(c))
    {
        return text.to_string();
    }
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Each name of the repository the remote address `url` names: as written, and over ssh with the host its SSH settings reach, which may be a nickname such as github-work, so clones that name one host two ways still share a name.
fn names(place: &Place, url: &str) -> Vec<String> {
    let written = repository(url, place.folder());
    let mut names = vec![written.clone()];
    if over_ssh(url)
        && let Some((host, rest)) = written.split_once('/')
    {
        let reached = format!("{}/{rest}", ssh_host(host).to_lowercase());
        if reached != written {
            names.push(reached);
        }
    }
    names
}

/// The folder where each server on this machine keeps its locks and its sockets, in the owner's home folder.
fn servers() -> Result<PathBuf, String> {
    let home = std::env::home_dir()
        .ok_or("Landfall found no home folder to keep its lock in; set HOME.")?;
    Ok(home.join(".landfall/servers"))
}

/// Where the lock of the server of `repository` is.
fn lock_file(repository: &str) -> Result<PathBuf, String> {
    let name = repository
        .rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or("repository")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>();
    Ok(servers()?.join(format!("{name}-{:016x}.lock", fnv(repository.as_bytes()))))
}

/// The clone the running server of `repository` was started in, or None when none runs.
fn served_in(repository: &str) -> Option<String> {
    let file = std::fs::File::open(lock_file(repository).ok()?).ok()?;
    if !matches!(
        file.try_lock_shared(),
        Err(std::fs::TryLockError::WouldBlock)
    ) {
        return None;
    }
    let holder = std::io::read_to_string(file).ok()?;
    holder.lines().nth(2).map(str::to_string)
}

/// Takes the one lock a repository's server holds while it runs, in the owner's home folder and named for `repository`, so a second server for the same repository is refused and told how to stop the first: from a worktree, or from another clone of it on this machine. The system lets the lock go when the server ends, however it ends.
fn lock(place: &Place, repository: &str, background: bool) -> Result<std::fs::File, String> {
    let servers = servers()?;
    std::fs::create_dir_all(&servers).map_err(|e| {
        format!(
            "Could not make the folder {} for Landfall's lock ({e}); check who may write there, then start again.",
            servers.display()
        )
    })?;
    let at = lock_file(repository)?;
    let unlockable = |e: std::io::Error| {
        format!(
            "Could not take Landfall's lock {} ({e}); check who may write there, then start again.",
            at.display()
        )
    };
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&at)
        .map_err(unlockable)?;
    match file.try_lock() {
        Ok(()) => {
            // Who holds it, read by the next start: the process, how it was started, and the clone it runs in.
            let how = if background { "background" } else { "terminal" };
            let holder = format!(
                "{}\n{how}\n{}\n",
                std::process::id(),
                place.folder().display()
            );
            file.set_len(0)
                .and_then(|()| file.write_all(holder.as_bytes()))
                .map_err(unlockable)?;
            Ok(file)
        }
        Err(std::fs::TryLockError::WouldBlock) => {
            let mut holder = String::new();
            let _ = std::io::Read::read_to_string(&mut file, &mut holder);
            let mut lines = holder.lines();
            let (pid, how, folder) = (lines.next(), lines.next(), lines.next());
            // A background server another clone's setup still starts, from before only one could run for a repository, takes that setup away once another background server holds the lock, or launchd starts it again every ten seconds; one in a terminal is left to end.
            if let (Some(serving), Some("background")) = (folder, how)
                && background
                && std::fs::canonicalize(serving).ok() != std::fs::canonicalize(place.folder()).ok()
            {
                stay_up::another_serves(place.folder(), serving);
            }
            let stop = match (pid, how, folder) {
                (Some(_), Some("background"), Some(folder)) => {
                    format!("landfall-server stop --repo {}", shell_word(folder))
                }
                (Some(pid), Some(_), _) => {
                    // A service manager starts a killed server again, so it is named before kill.
                    format!(
                        "Ctrl-C in the terminal it runs in, the service manager that started it (such as systemctl --user stop), or, when nothing starts it again, kill {pid}"
                    )
                }
                // Read in the moment before the other server wrote who it is.
                _ => "landfall-server stop, Ctrl-C in the terminal it runs in, or the service manager that started it".to_string(),
            };
            let started = match (pid, folder) {
                (Some(pid), Some(folder)) => format!(" (process {pid}, started in {folder})"),
                _ => String::new(),
            };
            Err(format!(
                "A Landfall server is already running for this repository{started}, and only one may run for a repository. Stop it first with: {stop}\nThen start this one again."
            ))
        }
        Err(std::fs::TryLockError::Error(e)) => Err(unlockable(e)),
    }
}

fn serve(args: &[String]) -> Result<(), String> {
    // Read before anything else, so a newer program put in place while this one starts is still seen.
    let replaced = update::Program::running();
    open_more_files();
    let background = background(args);
    let found = place(args);
    // Started by its launch agent, the server serves the very folder it was set up for: a clone that is gone would fail again every ten seconds for good, and one found in a folder above it would be some other repository.
    if let (true, Some(repo)) = (background, flag(args, "--repo")) {
        let same = |at: &Path| std::fs::canonicalize(at).ok();
        let here = found.as_ref().ok().and_then(|place| same(place.folder()));
        if here.is_none() || here != same(Path::new(&repo)) {
            // A clone still in its place that cannot be opened for now keeps its setup, and launchd starts the server again.
            if holds_a_repository(Path::new(&repo)) {
                return Err(match found {
                    Err(sentence) => sentence,
                    Ok(_) => format!(
                        "Landfall could not open the clone at {repo}; check who may read its .git folder, then start again."
                    ),
                });
            }
            stay_up::clone_gone(Path::new(&repo), flag(args, "--data").map(PathBuf::from));
            return Err(format!(
                "{repo} is no longer a clone of the repository, so its Landfall server stopped and will not start again."
            ));
        }
    }
    let place = found?;
    let mut options = place.options.clone();
    let every = match &options.check_github_every {
        Some(said) => check_every(said)?,
        None => landfall_door::remote::EVERY,
    };
    let name = options.remote().to_string();
    // A flag left with nothing after it was refused before, since it would quietly start the server on the machine's own sign-in.
    let key = options.ssh_key.as_deref().map(ssh_key).transpose()?;
    // The key's full path, since a later start may be typed in another folder.
    options.ssh_key = key.as_ref().map(|key| key.display().to_string());
    let ssh = key.as_deref().map(landfall_door::remote::ssh_command);
    let ssh = ssh.as_deref();
    let url = remote_url(&place, &name)?;
    let names = names(&place, &url);
    // Held until the server ends; with --stay-up it is only tried, and the server started in the background takes it.
    let one = names
        .iter()
        .map(|repository| lock(&place, repository, background))
        .collect::<Result<Vec<_>, _>>()?;
    stay_up::retire_old_setup();
    // Said with every failure to reach the remote, so a key the remote does not take is named.
    let signed_in = key
        .as_deref()
        .map(|key| format!(" Landfall signs in with the key {}.", key.display()))
        .unwrap_or_default();
    if let Some(key) = &key {
        used_by(key, &name, &url)?;
    }
    let limit = options
        .agent_limit
        .as_deref()
        .map(|said| time("--agent-limit", said))
        .transpose()?;
    // Started from the setup of an older Landfall, which saved no options and names a branch whether or not the owner chose it.
    if background && place.saved.is_none() {
        options.branch_from_setup = options.branch.is_some();
    }
    let older = options.branch_from_setup;
    let picked = || {
        landfall_door::branch::default_shared(&url, ssh)
            .map_err(|sentence| format!("{sentence}{signed_in}"))
    };
    // Where nobody chose a branch and the remote cannot say which, the one landed on before stands in until it can.
    let (mut branch, stands_in) = match options.branch.clone() {
        Some(branch) => (branch, false),
        None => match picked() {
            Ok(branch) => (branch, false),
            Err(sentence) => {
                let before = std::env::var(update::LANDED_ON).ok();
                let before = before.or_else(|| flag(args, "--branch"));
                (before.ok_or(sentence)?, true)
            }
        },
    };
    make_data(&place.data)?;
    // Saved before anything waits for the remote, so the screen of landfall-server config can show and mend them from now on, but not when this start is about to be refused, since the next one would be too.
    if place.saved.as_ref() != Some(&options) {
        if let Ok(None) = tip_of(&place, &url, &branch, ssh) {
            return Err(unread(&branch, &name, "no such branch"));
        }
        options.keep(&place.own())?;
    }
    // Said before --stay-up goes to the background, so the person who typed the command reads it.
    notice::at_start("landfall-server", say(args));
    // Said only where start was typed, and not to an owner who chose the branch with --branch; the launch agent always gives one.
    if !background && options.branch.is_none() && branch != "landing" {
        say(args)(&on_the_default_branch(&name, &branch));
    }
    // Said now, so the person who typed start reads it with or without --stay-up.
    let agents = landfall_merge::ready("claude");
    if let Err(sentence) = &agents {
        say(args)(sentence);
    }
    if args.iter().any(|arg| arg == "--stay-up") {
        // Said here, where it was typed, and not again by the server it hands to, whose last words --stay-up may show.
        if let Some(sentence) = last_seen_settings(&place, &name, &url, ssh, &branch)
            .and_then(|settings| about_settings(settings.as_deref(), &branch))
        {
            say(args)(&sentence);
        }
        drop(one);
        return stay_up::start(&place, &name, &branch, every);
    }
    // What the server goes on with when it starts again: its options are saved, so only where it runs and how it was started are named.
    let again = if background {
        args.to_vec()
    } else {
        vec!["--repo".to_string(), place.folder().display().to_string()]
    };
    let mut again = update::Again::new(
        replaced,
        again,
        place.own(),
        options.clone(),
        branch.clone(),
    );
    // A remote out of reach at start is waited for, so a server started at login comes up once the network does.
    let mut reach = landfall_door::remote::Reach::default();
    let pick = loop {
        let words = match git(place.folder(), &["ls-remote", &url, "HEAD"], ssh) {
            Ok(_) if !older && !stands_in => break None,
            Ok(_) => match landfall_door::branch::picked(&url, ssh) {
                // A branch the owner chose stays, also where the remote names none.
                Ok(pick) if pick.is_some() || !stands_in => break pick,
                Ok(_) => format!(
                    "{name} names no default branch; choose one with landfall-server config"
                ),
                Err(sentence) => sentence,
            },
            Err(words) if words.is_empty() => "git ls-remote failed".to_string(),
            Err(words) => words,
        };
        reach.failed(&format!("{words}{signed_in}"));
        std::thread::sleep(every);
        // Nothing is in hand yet, so a key or a remote the owner has just mended is used at once.
        if let Some(again) = again.as_ref().filter(|again| again.changed()) {
            again.go();
        }
    };
    reach.reached();
    if options.branch.is_none() {
        branch = pick.unwrap_or(branch);
    } else if older && !again.as_ref().is_some_and(update::Again::changed) {
        // The very branch Landfall picks by itself goes on being picked.
        options.branch = options
            .branch
            .filter(|branch| pick.as_ref() != Some(branch));
        options.branch_from_setup = false;
        options.keep(&place.own())?;
    }
    if let Some(again) = &mut again {
        (again.options, again.branch) = (options.clone(), branch.clone());
    }
    let data = &place.data;
    // What a server before this one left running is written down in the data folder it had.
    if let Some(before) = saved::ran_with(&place.own()).filter(|before| before != data) {
        landfall_merge::end_left_running(&before.join("merge.git"));
    }
    saved::runs_with(&place.own(), data)?;
    let git: Arc<dyn GitWork> = Arc::new(copy(&place, &url, &name, &branch, ssh)?);
    saved::holds(data, &names)?;
    // Read from the copy just brought level with the remote, and said only where start was typed: a start at login needs no word.
    if !background
        && let Some(sentence) = git
            .tip()
            .ok()
            .and_then(|tip| git.read(&tip, "landfall.toml").ok())
            .and_then(|settings| about_settings(settings.as_deref(), &branch))
    {
        say(args)(&sentence);
    }
    let results: Arc<dyn landfall_core::ResultStore> = Arc::new(
        landfall_results::SqliteResults::open(&data.join("results.sqlite")).map_err(|f| f.0)?,
    );
    let remote =
        landfall_door::remote::open(data, &url, &branch, git.clone(), ssh.map(str::to_string))
            .map_err(|f| f.0)?;
    let files = Arc::new(landfall_door::remote::HandIns(remote.clone()));
    let news =
        Arc::new(landfall_news::SqliteNews::open(&data.join("news.sqlite")).map_err(|f| f.0)?);
    let showing = Arc::new(watch::Showing::new(
        // The host as its SSH settings reach it, unless the address already names GitHub.
        names
            .iter()
            .find(|name| name.starts_with("github.com/"))
            .or(names.last())
            .map_or("", String::as_str),
        &branch,
        every,
        saved::Options {
            branch: Some(branch.clone()),
            ..options
        },
        news.clone(),
    ));
    // Known from the last run, also where no agent can start now and so nothing is run.
    let store = data.join("merge.git");
    landfall_core::Board::failing(&*showing, landfall_merge::failing(&store));
    landfall_core::Board::untested(&*showing, landfall_merge::untested(&store));
    // Work lands whether or not anybody can watch it.
    if let Err(sentence) = showing.answer(&names) {
        landfall_door::remote::say(&sentence);
    }
    // A merge agent, and the agent that learns how a folder is made ready, start only when claude can start here, since otherwise a text clash is answered as a clash and new work is not checked after landing.
    let (merger, checker, fixer): (
        Arc<dyn landfall_core::MergeStep>,
        Arc<dyn landfall_core::LandingCheck>,
        Arc<dyn landfall_core::Fixer>,
    ) = if agents.is_ok() {
        let agent = landfall_merge::AgentMerge::new(
            "claude".to_string(),
            data.join("merge.git"),
            built_copies(&place)?,
            git.clone(),
            landfall_door::remote::say,
        )
        .with_tests_without_sandbox(place.options.agents_run_tests_without_sandbox)
        .with_fixer_commands(place.options.fixing_agent_may_run.clone())
        .with_board(showing.clone());
        let agent = Arc::new(match limit {
            Some(limit) => agent.with_limit(limit),
            None => agent,
        });
        // A copy is made ready on a thread of its own, so the server answers at once while it builds.
        let ahead = agent.clone();
        std::thread::spawn(move || ahead.ready_ahead());
        let replacing = agent.clone();
        std::thread::spawn(move || replacing.replace_used_up());
        let merger: Arc<dyn landfall_core::MergeStep> = agent.clone();
        let checker: Arc<dyn landfall_core::LandingCheck> = agent.clone();
        (merger, checker, agent)
    } else {
        let merger: Arc<dyn landfall_core::MergeStep> =
            Arc::new(landfall_core::stand_in::StandInMergeStep);
        // What a stopped server left running is ended here too, since no agent part starts to end it.
        landfall_merge::end_left_running(&data.join("merge.git"));
        // With no agent to start, each landing's note still says it was not checked, so no reader waits for a check.
        let checker: Arc<dyn landfall_core::LandingCheck> = Arc::new(landfall_merge::NoAgent::new(
            git.clone(),
            landfall_door::remote::say,
        ));
        (
            merger,
            checker,
            Arc::new(landfall_core::stand_in::StandInFixer),
        )
    };
    let idle = showing.clone();
    let showing_idle = move || idle.idle();
    let parts = Parts {
        git,
        files,
        merger,
        checker,
        fixer,
        news,
        work: Arc::new(
            landfall_work::SqliteWork::open(&data.join("work.sqlite")).map_err(|f| f.0)?,
        ),
        board: showing,
    };
    if let Some(again) = again {
        update::follow(again, showing_idle, landfall_door::remote::say);
    }
    let stop = if background {
        "landfall-server stop, in this clone, stops it"
    } else {
        "Stop it with Ctrl-C here, or with the service manager that started it"
    };
    let opening = format!(
        "{TAKING} through {name} and landing it on {branch}. Agents run `landfall helper` in their own clone, on a branch of their own. {stop}."
    );
    let flow = Flow::new(parts).map_err(|f| f.0)?.held_until_published();
    landfall_door::remote::RemoteDoor::new(remote, results, every, opening)
        .serve(&flow)
        .map_err(|f| f.0)
}

/// Every tag of the remote, taken as the remote has it, so the server's copy and each agent's folder have the tags a person's clone has.
const TAGS: &str = "+refs/tags/*:refs/tags/*";

/// Fetches into Landfall's copy at `copy` with `args`, then has git do its own upkeep there, in the foreground, since upkeep left running in the background can hold the lock on packed refs just as the server moves the shared branch (LAND-87). Upkeep says nothing while it works, so it runs after the fetch rather than in it, where it would be ended as a remote gone silent.
fn fetch_into(copy: &Path, args: &[&str], ssh: Option<&str>) -> Result<String, String> {
    let fetch = [
        &["-c", "maintenance.auto=false", "-c", "gc.auto=0", "fetch"],
        args,
    ]
    .concat();
    let fetched = git(copy, &fetch, ssh)?;
    // Upkeep that fails leaves the copy as it was, as one inside the fetch did.
    let _ = git(
        copy,
        &[
            "-c",
            "maintenance.autoDetach=false",
            "-c",
            "gc.autoDetach=false",
            "maintenance",
            "run",
            "--auto",
            "--quiet",
        ],
        None,
    );
    Ok(fetched)
}

/// Takes away every lock file under `folder`, and says how many there were.
fn unlock(folder: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                unlock(&path)
            } else {
                unlock_file(&path)
            }
        })
        .sum()
}

/// Takes `file` away when it is a lock file, and says whether one was taken.
fn unlock_file(file: &Path) -> usize {
    let lock = file.extension().is_some_and(|ending| ending == "lock");
    usize::from(lock && std::fs::remove_file(file).is_ok())
}

/// The sentence for a shared branch that could not be read from the remote `name`, since git said `e`.
fn unread(branch: &str, name: &str, e: &str) -> String {
    let e = landfall_door::remote::plain(e);
    format!(
        "Could not read the branch {branch} from {name} ({e}); check this machine's network and git sign-in, and that {name} has {branch}, then run start again."
    )
}

fn make_data(data: &Path) -> Result<(), String> {
    std::fs::create_dir_all(data).map_err(|e| {
        format!(
            "Could not make the data folder {} ({e}); give --data a folder Landfall may write.",
            data.display()
        )
    })
}

/// The newest commit of `branch` on the remote at `url`, None when the remote has no such branch, or what git said when it could not be asked.
fn tip_of(
    place: &Place,
    url: &str,
    branch: &str,
    ssh: Option<&str>,
) -> Result<Option<CommitId>, String> {
    let shared = format!("refs/heads/{branch}");
    Ok(git(place.folder(), &["ls-remote", url, &shared], ssh)?
        .lines()
        .find_map(|line| line.strip_suffix(&format!("\t{shared}")))
        .map(|id| CommitId(id.to_string())))
}

/// The newest commit of `branch` on the remote `name` at `url`.
fn branch_at(
    place: &Place,
    url: &str,
    name: &str,
    branch: &str,
    ssh: Option<&str>,
) -> Result<CommitId, String> {
    tip_of(place, url, branch, ssh)
        .map_err(|e| unread(branch, name, &e))?
        .ok_or_else(|| unread(branch, name, "no such branch"))
}

/// The server's own bare copy of the repository in the data folder. It takes
/// its files from the clone the first time, but its shared branch only from
/// the remote, so the only commits it holds that the remote lacks are its own
/// landings, and the person's own clone and branches are never moved.
fn copy(
    place: &Place,
    url: &str,
    name: &str,
    branch: &str,
    ssh: Option<&str>,
) -> Result<landfall_git::Git, String> {
    let copy = place.data.join("repo.git");
    let again = "then run start again";
    let shared = format!("refs/heads/{branch}");
    let open = |at: &Path| {
        landfall_git::Git::open(at, branch).map_err(|_| {
            format!("{branch:?} is not a branch name git accepts; give --branch another, {again}.")
        })
    };
    let unreached = |e: String| unread(branch, name, &e);
    // Only this server writes in its copy, so a lock file found there as it starts was left by one ended in the middle of a write, and would refuse every landing and note from now on.
    let left = unlock(&copy.join("refs"))
        + unlock_file(&copy.join("packed-refs.lock"))
        + unlock_file(&copy.join("HEAD.lock"));
    if left > 0 {
        landfall_door::remote::say(&format!(
            "Landfall took away {left} lock files that a server ended in the middle of a write had left in its copy of the repository."
        ));
    }
    let theirs = branch_at(place, url, name, branch, ssh)?;
    if !copy.join("HEAD").is_file() {
        // Made beside it and moved in whole, so a copy cut off halfway is never taken for a finished one.
        let new = place.data.join("repo.git.new");
        let _ = std::fs::remove_dir_all(&new);
        let _ = std::fs::create_dir_all(&place.data);
        git(place.folder(), &["clone", "--bare", "--quiet", ".", &new.to_string_lossy()], None).map_err(
            |_| {
                format!(
                    "Could not make Landfall's copy of this clone in {}; check there is room and who may write there, {again}.",
                    copy.display()
                )
            },
        )?;
        // The clone's own shared branch may hold commits nobody handed in, so the remote's replaces it.
        fetch_into(
            &new,
            &["--quiet", url, &format!("+{shared}:{shared}"), TAGS],
            ssh,
        )
        .map_err(unreached)?;
        std::fs::rename(&new, &copy).map_err(|e| {
            format!(
                "Could not move Landfall's copy into {} ({e}); check who may write there, {again}.",
                copy.display()
            )
        })?;
        return open(&copy);
    }
    let repo = open(&copy)?;
    // The remote's branch in place of the one the copy has, if it has one.
    let anew = || {
        fetch_into(
            &copy,
            &["--quiet", url, &format!("+{shared}:{shared}"), TAGS],
            ssh,
        )
        .map_err(unreached)?;
        open(&copy)
    };
    let Ok(tip) = repo.tip() else {
        return anew();
    };
    fetch_into(&copy, &["--quiet", url, &shared, TAGS], ssh).map_err(unreached)?;
    let faulted =
        |f: landfall_core::Fault| format!("Could not read Landfall's copy ({f}); {again}.");
    if !repo.holds(&theirs, &tip).map_err(faulted)? {
        // A landing the remote lacks is a commit Landfall made, and only this copy has it. Any other commit came from the owner's clone, which the copy was made from, and nobody handed it in.
        let by = git(&copy, &["log", "-1", "--format=%ce", &tip.0], None)
            .map_err(|e| format!("Could not read Landfall's copy ({e}); {again}."))?;
        let in_clone = git(place.folder(), &["cat-file", "-e", &tip.0], None).is_ok();
        if by.trim() != "landfall@localhost" || in_clone {
            return anew();
        }
    }
    if repo.holds(&tip, &theirs).map_err(faulted)? {
        // Landings the remote has not had yet go out with the first push.
        return Ok(repo);
    }
    if !repo.holds(&theirs, &tip).map_err(faulted)? {
        return Err(format!(
            "{name}'s {branch} and Landfall's landings on it in {} each hold commits the other lacks, so Landfall cannot tell which is right; put the landings you need on {branch} at {name}, delete that copy, {again}.",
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

#[cfg(test)]
mod tests {
    use super::{check_every, repository};
    use std::path::Path;
    use std::time::Duration;

    #[pluck_rust::checks(super::check_every)]
    #[test]
    fn land_157_s3_only_a_time_from_two_seconds_to_a_minute_is_taken() {
        for (said, secs) in [("2s", 2), ("30s", 30), ("60s", 60), ("1m", 60)] {
            assert_eq!(check_every(said), Ok(Duration::from_secs(secs)), "{said}");
        }
        for said in ["5m", "61s", "1s", "0s", "soon", ""] {
            assert!(check_every(said).is_err(), "{said}");
        }
    }

    #[pluck_rust::checks(super::repository)]
    #[test]
    fn every_way_of_spelling_a_github_address_names_one_repository() {
        let folder = Path::new("/nowhere");
        for url in [
            "git@github.com:Kyroco/Korium.git",
            "https://github.com/kyroco/korium",
            "https://someone:secret@github.com/kyroco/korium.git",
            "ssh://git@github.com:22/kyroco/korium/",
            "git+ssh://github.com/kyroco/korium.git",
        ] {
            assert_eq!(repository(url, folder), "github.com/kyroco/korium", "{url}");
        }
        assert_ne!(
            repository("git@github.com:kyroco/kyroco-tools.git", folder),
            "github.com/kyroco/korium"
        );
    }
}
