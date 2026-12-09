//! `landfall-server setup`: one command that makes a Mac serve one GitHub
//! repository to cloud agents. It installs what is missing, keeps the
//! server's own copy, locks the address at Cloudflare's edge with a machine
//! key, starts the server and a Cloudflare Tunnel at login, makes the
//! server's one token for agents, and checks its own work. It stops only
//! where the owner's own hands are needed: signing in, copying one Cloudflare
//! API token, and pasting into the cloud's settings.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use landfall_core::{CommitId, Fault, GitWork, Move};
use landfall_door::token;

use crate::lock;
use crate::{INSTALL, LISTEN, SERVER_SETTINGS};

/// Is there while the server's new token is on the clipboard and setup waits for the owner to paste it.
const WAITING: &str = "setup-waiting";

const USAGE: &str = "landfall-server setup <owner/name> --address <host name> [--branch <name>] [--folder <path>] [--listen <address>]";

/// What the owner asked for.
struct Asked {
    repository: String,
    /// The repository's own name, which names the launch agents, the tunnel and the folder.
    name: String,
    address: String,
    branch: Option<String>,
    folder: PathBuf,
    /// Where the server listens on this Mac, and where the tunnel points.
    listen: String,
}

fn asked(args: &[String], home: &Path) -> Result<Asked, String> {
    let repository = args
        .first()
        .filter(|arg| !arg.starts_with("--"))
        .cloned()
        .ok_or_else(|| format!("setup needs the GitHub repository it serves; run {USAGE}."))?;
    let name = match repository.split('/').collect::<Vec<_>>()[..] {
        [owner, name]
            if !owner.is_empty()
                && !name.is_empty()
                && (owner.to_string() + name)
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) =>
        {
            name.to_string()
        }
        _ => {
            return Err(format!(
                "{repository:?} should be a GitHub repository as owner/name, such as kyroco/masthead; run {USAGE}."
            ));
        }
    };
    let address = crate::flag(args, "--address")
        .filter(|host| {
            !host.is_empty()
                && host
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-.".contains(c))
        })
        .ok_or_else(|| {
            format!(
                "setup needs --address, the host name agents reach the server at, such as landfall.example.com, in a domain your Cloudflare account holds; run {USAGE}."
            )
        })?;
    let folder = crate::flag(args, "--folder")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("landfall").join(format!("{name}.git")));
    let listen = crate::flag(args, "--listen").unwrap_or_else(|| LISTEN.to_string());
    if listen.parse::<std::net::SocketAddr>().is_err() {
        return Err(format!(
            "--listen should be an address with a port, such as {LISTEN}; run {USAGE}."
        ));
    }
    Ok(Asked {
        listen,
        repository,
        name,
        address,
        branch: crate::flag(args, "--branch"),
        folder,
    })
}

pub fn setup(args: &[String]) -> Result<(), String> {
    let home = PathBuf::from(std::env::var_os("HOME").ok_or_else(|| {
        "HOME is not set, so setup cannot tell where your files go; run it in your own Terminal."
            .to_string()
    })?);
    let asked = asked(args, &home)?;
    let server = std::env::current_exe().map_err(|e| {
        format!("Could not tell where landfall-server is ({e}); run it by its full path.")
    })?;
    let launch = Launch::new(&home)?;
    let server_label = format!("landfall.{}", asked.name);
    let tunnel_label = format!("landfall.{}.tunnel", asked.name);

    say("Finding Homebrew's gh and cloudflared, and installing what is missing.");
    let [gh, cloudflared] = tools()?;

    let branch = github(&gh, &asked)?;

    copy(&gh, &asked, &branch, &launch, &server_label)?;

    let data = asked.folder.join("landfall");
    std::fs::create_dir_all(&data).map_err(|e| {
        format!(
            "Could not make {} ({e}); check who may write there, then run setup again.",
            data.display()
        )
    })?;
    write(
        &data.join(SERVER_SETTINGS),
        &format!(
            "# The Landfall server's own settings, written by landfall-server setup; running\n\
             # setup again writes them again. The key for GitHub is read from gh at each start.\n\
             \n\
             # The branch agents land their work on.\n\
             branch = \"{branch}\"\n\
             \n\
             # The address the server listens at; the tunnel points here.\n\
             listen = \"{}\"\n\
             \n\
             # The GitHub repository each landing is copied to.\n\
             copy_to = \"{}\"\n",
            asked.listen, asked.repository
        ),
    )?;

    // The lock is in place before the tunnel can carry a single request, and before the server, which will not serve behind a tunnel without it (LAND-27).
    let stopped = |said: String| {
        format!(
            "{said}\nThe tunnel is stopped until the lock is in place; run the setup line again once this is mended."
        )
    };
    let lock = match lock::kept(&data, &asked.address) {
        Some(kept) => kept,
        None => {
            // A tunnel left running by an earlier setup has no lock, so it stops before anything can fail.
            launch.shut(&tunnel_label);
            let account = signed_in(&cloudflared, &home, &asked).map_err(stopped)?;
            lock::make(&asked.address, &asked.name, &data, &account).map_err(stopped)?
        }
    };
    lock::hand_over(&asked.address, &lock, &data).map_err(stopped)?;

    let log = server_log(&home, &asked.name);
    // An old log would hold an old start's lines, so the check below reads only this start's.
    let _ = std::fs::remove_file(&log);
    launch.start(
        &server_label,
        &[
            "/bin/sh".to_string(),
            "-c".to_string(),
            format!(
                "LANDFALL_GITHUB_TOKEN=\"$('{}' auth token)\" exec '{}' serve --repo '{}'",
                gh.display(),
                server.display(),
                asked.folder.display()
            ),
        ],
        &log,
    )?;
    say(&format!(
        "The server starts now and at each login ({server_label})."
    ));

    signed_in(&cloudflared, &home, &asked)?;
    tunnel(&cloudflared, &asked, &data, &launch, &tunnel_label, &lock)?;

    token_for(&asked, &data)?;

    let public = answers(
        &asked.listen,
        &asked.address,
        Some(&lock.key),
        &log,
        &tunnel_log(&home, &asked.name),
        &|| {
            launch.shut(&tunnel_label);
            lock::forget(&data);
        },
    )?;
    println!(
        "\nLandfall serves {} at {public}, and starts by itself when you log in.\n\
         Cloudflare turns away every request there without the machine key, and one with it reaches Landfall.\n\
         An agent's machine connects with the server's token and a name of its own:\n    \
         curl -fsSL {INSTALL} | sh -s -- connect --server {public} --name <name>\n\
         landfall-server stop turns Landfall off on this Mac until landfall-server start.",
        asked.repository
    );
    Ok(())
}

/// Prints one line of what setup is doing.
pub(crate) fn say(line: &str) {
    println!("· {line}");
}

/// Stops and asks the owner to do something only they can, then waits for Return.
pub(crate) fn ask(line: &str) -> Result<(), String> {
    print!("\n>> {line}\n   Press Return when it is done. ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    // Run from curl's pipe, standard input is spent, so the owner's Terminal is read instead.
    let read = std::io::stdin().lock().read_line(&mut answer).unwrap_or(0);
    if read == 0 {
        let tty = std::fs::File::open("/dev/tty").map_err(|_| {
            "setup needs you to answer in a Terminal; run the same line in Terminal.".to_string()
        })?;
        std::io::BufReader::new(tty)
            .read_line(&mut answer)
            .map_err(|e| format!("Could not read your answer ({e}); run setup again."))?;
    }
    println!();
    Ok(())
}

/// The owner's Terminal for a program that asks them something, or this program's own input.
fn terminal() -> Stdio {
    std::fs::File::open("/dev/tty").map_or_else(|_| Stdio::inherit(), Stdio::from)
}

/// Runs `command` and hands back what it printed, or a sentence saying what failed while doing `what`.
pub(crate) fn output(command: &mut Command, what: &str) -> Result<String, String> {
    let out = command
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Could not {what} ({e}); run setup again."))?;
    if !out.status.success() {
        return Err(format!(
            "Could not {what}; it said:\n{}",
            indent(&String::from_utf8_lossy(&out.stderr))
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Runs a program that talks to the owner in their Terminal, and stops setup if it fails.
fn talk(command: &mut Command, what: &str) -> Result<(), String> {
    let ended = command
        .stdin(terminal())
        .status()
        .map_err(|e| format!("Could not {what} ({e}); run setup again."))?;
    if ended.success() {
        Ok(())
    } else {
        Err(format!(
            "Could not {what}; mend what it said above, then run setup again."
        ))
    }
}

fn indent(text: &str) -> String {
    text.lines()
        .map(|line| format!("    {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn write(file: &Path, text: &str) -> Result<(), String> {
    std::fs::write(file, text).map_err(|e| {
        format!(
            "Could not write {} ({e}); check who may write there, then run setup again.",
            file.display()
        )
    })
}

/// Where `program` is: on PATH, or where Homebrew puts it, since a launch agent has neither PATH.
fn find(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from))
        .map(|dir| dir.join(program))
        .find(|file| file.is_file())
}

/// GitHub's command line and Cloudflare's, installed with Homebrew when missing.
fn tools() -> Result<[PathBuf; 2], String> {
    let missing: Vec<&str> = ["gh", "cloudflared"]
        .into_iter()
        .filter(|program| find(program).is_none())
        .collect();
    if !missing.is_empty() {
        let brew = find("brew").ok_or_else(|| {
            "Homebrew is not installed, and setup installs gh and cloudflared with it; install it from https://brew.sh, then run the same line again.".to_string()
        })?;
        talk(
            Command::new(brew).arg("install").args(&missing),
            &format!("install {} with Homebrew", missing.join(" and ")),
        )?;
    }
    let found = |program| {
        find(program).ok_or_else(|| {
            format!("Homebrew installed {program}, but setup cannot find it; open a new Terminal and run the same line again.")
        })
    };
    Ok([found("gh")?, found("cloudflared")?])
}

/// Signs the owner in to GitHub with gh when needed, makes sure gh may push
/// workflow files too, and hands back the branch agents land on.
fn github(gh: &Path, asked: &Asked) -> Result<String, String> {
    say("Checking you are signed in to GitHub with gh.");
    let signed_in = Command::new(gh)
        .args(["auth", "status", "--hostname", "github.com"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|ended| ended.success());
    if !signed_in {
        println!(
            "\n>> Sign in to GitHub: gh shows a code, then opens your browser; paste the code there and approve."
        );
        talk(
            Command::new(gh).args([
                "auth",
                "login",
                "--hostname",
                "github.com",
                "--web",
                "--git-protocol",
                "https",
                "--scopes",
                "workflow",
            ]),
            "sign in to GitHub with gh",
        )?;
    }
    // A landing that changes a workflow file is refused by GitHub without this scope.
    let headers = output(
        Command::new(gh).args(["api", "--include", "user"]),
        "ask GitHub who you are",
    )?;
    let scopes = headers
        .lines()
        .find(|line| line.to_ascii_lowercase().starts_with("x-oauth-scopes:"));
    if let Some(scopes) = scopes
        && !scopes
            .split([':', ',', ' '])
            .any(|scope| scope == "workflow")
    {
        println!(
            "\n>> GitHub must also let Landfall copy changes to workflow files: gh shows a code and opens your browser again; approve it."
        );
        talk(
            Command::new(gh).args([
                "auth",
                "refresh",
                "--hostname",
                "github.com",
                "--scopes",
                "workflow",
            ]),
            "add the workflow scope to gh's sign-in",
        )?;
    }
    let repo = format!("repos/{}", asked.repository);
    let push = output(
        Command::new(gh).args(["api", &repo, "--jq", ".permissions.push"]),
        &format!("find {} on GitHub", asked.repository),
    )?;
    if push != "true" {
        return Err(format!(
            "Your GitHub account may not push to {}, and Landfall copies each landing there with it; ask for write access, then run setup again.",
            asked.repository
        ));
    }
    match &asked.branch {
        Some(branch) => Ok(branch.clone()),
        None => output(
            Command::new(gh).args(["api", &repo, "--jq", ".default_branch"]),
            &format!("read {}'s default branch", asked.repository),
        ),
    }
}

/// Keeps the server's own bare copy, and brings its branch level with
/// GitHub's when nothing has landed through Landfall since GitHub last held it.
/// The server is stopped only when its branch must move.
fn copy(
    gh: &Path,
    asked: &Asked,
    branch: &str,
    launch: &Launch,
    label: &str,
) -> Result<(), String> {
    let folder = &asked.folder;
    let git = |args: &[&str]| {
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(folder)
            // gh lends git the sign-in it already has, and nothing is written to git's own settings.
            .args(["-c", "credential.helper="])
            .arg("-c")
            .arg(format!(
                "credential.helper=!'{}' auth git-credential",
                gh.display()
            ))
            .args(args);
        command
    };
    if !folder.join("HEAD").is_file() {
        say(&format!(
            "Making Landfall's own copy of {} in {}.",
            asked.repository,
            folder.display()
        ));
        if let Some(parent) = folder.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        output(
            Command::new(gh)
                .args(["repo", "clone", &asked.repository])
                .arg(folder)
                .args(["--", "--bare", "--quiet"]),
            &format!("copy {} from GitHub", asked.repository),
        )?;
    }
    let shared = format!("refs/heads/{branch}");
    let repo = || {
        landfall_git::Git::open(folder, branch).map_err(|f| {
            format!(
                "Could not open {} ({f}); run setup again.",
                folder.display()
            )
        })
    };
    // The fetch only brings GitHub's commits in; the branch is read and moved by the git part below.
    let into = if repo()?.tip().is_ok() {
        shared.clone()
    } else {
        // A branch made on GitHub after the copy is made here as a clone would have made it.
        format!("{shared}:{shared}")
    };
    output(
        &mut git(&["fetch", "--quiet", "origin", &into]),
        &format!("read the branch {branch} from GitHub"),
    )
    .map_err(|e| format!("{e}\nCheck the branch name given to --branch, then run setup again."))?;
    let github = CommitId(output(
        &mut git(&["rev-parse", "FETCH_HEAD"]),
        "read GitHub's commit",
    )?);
    let short = &github.0[..12.min(github.0.len())];
    let repo = repo()?;
    let faulted = |f: Fault| format!("Could not read Landfall's copy ({f}); run setup again.");
    let tip = repo.tip().map_err(faulted)?;
    if tip == github {
        say(&format!(
            "Landfall's {branch} is at GitHub's commit {short}."
        ));
        return Ok(());
    }
    // The copy's mark is where GitHub was last seen holding every landing, so a tip still there means nothing landed since.
    match repo.copy_mark().map_err(faulted)? {
        Some(mark) if mark != tip => {
            if let Some(ahead) = repo.landings_between(&github, &tip).map_err(faulted)? {
                say(&format!(
                    "Landfall's {branch} holds {ahead} landing(s) GitHub does not have yet; the server copies them to GitHub."
                ));
                return Ok(());
            }
            let landed = repo
                .landings_between(&mark, &tip)
                .map_err(faulted)?
                .map_or("landings".to_string(), |n| format!("{n} landing(s)"));
            Err(format!(
                "Landfall's {branch} holds {landed} GitHub does not have, and GitHub's {branch} now holds commits Landfall does not, so nothing Landfall lands reaches GitHub until the two agree. Setup left both as they are and the server running; joining them is not something setup can do yet."
            ))
        }
        _ => {
            launch.stop(label);
            match repo.move_shared(&tip, &github).map_err(faulted)? {
                Move::Moved => {}
                Move::SomeoneMovedIt => {
                    return Err(format!(
                        "Landfall's {branch} moved while setup was bringing it level; run setup again."
                    ));
                }
            }
            repo.set_copy_mark(&github).map_err(faulted)?;
            say(&format!(
                "Nothing landed through Landfall since GitHub last held its {branch}, so Landfall's copy was brought level with GitHub's commit {short}."
            ));
            Ok(())
        }
    }
}

/// Starts and stops the owner's launch agents.
pub(crate) struct Launch {
    pub(crate) home: PathBuf,
    uid: String,
}

impl Launch {
    pub(crate) fn new(home: &Path) -> Result<Launch, String> {
        Ok(Launch {
            home: home.to_path_buf(),
            uid: output(Command::new("id").arg("-u"), "tell your user id")?,
        })
    }

    /// Where the launch agent `label` is kept while it is on.
    pub(crate) fn plist(&self, label: &str) -> PathBuf {
        self.home
            .join(format!("Library/LaunchAgents/{label}.plist"))
    }

    /// Where `landfall-server stop` keeps the launch agent `label`, so it does not start at login.
    pub(crate) fn off(&self, label: &str) -> PathBuf {
        self.home.join(format!("landfall/off/{label}.plist"))
    }

    /// Stops the launch agent `label` and keeps it off at login.
    pub(crate) fn shut(&self, label: &str) {
        self.stop(label);
        let off = self.off(label);
        if let Some(folder) = off.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        let _ = std::fs::rename(self.plist(label), off);
    }

    pub(crate) fn stop(&self, label: &str) {
        // Nothing to stop the first time, so a failure here says nothing.
        let _ = Command::new("launchctl")
            .args(["bootout", &format!("gui/{}/{label}", self.uid)])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    /// Writes a launch agent that runs `program` at login and again if it stops, and starts it now.
    fn start(&self, label: &str, program: &[String], log: &Path) -> Result<(), String> {
        let plist = self.plist(label);
        if let Some(agents) = plist.parent() {
            let _ = std::fs::create_dir_all(agents);
        }
        if let Some(logs) = log.parent() {
            let _ = std::fs::create_dir_all(logs);
        }
        // A copy put away by stop would come back over this one at the next start.
        let _ = std::fs::remove_file(self.off(label));
        let strings: String = program
            .iter()
            .map(|arg| format!("    <string>{}</string>\n", xml(arg)))
            .collect();
        let log = xml(&log.display().to_string());
        write(
            &plist,
            &format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
                 <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
                 <plist version=\"1.0\">\n\
                 <dict>\n\
                 \x20 <key>Label</key>\n  <string>{label}</string>\n\
                 \x20 <key>ProgramArguments</key>\n  <array>\n{strings}  </array>\n\
                 \x20 <key>RunAtLoad</key>\n  <true/>\n\
                 \x20 <key>KeepAlive</key>\n  <true/>\n\
                 \x20 <key>StandardOutPath</key>\n  <string>{log}</string>\n\
                 \x20 <key>StandardErrorPath</key>\n  <string>{log}</string>\n\
                 </dict>\n\
                 </plist>\n"
            ),
        )?;
        self.load(label)
    }

    /// Starts the launch agent `label` from its file, now and at each login.
    pub(crate) fn load(&self, label: &str) -> Result<(), String> {
        self.stop(label);
        output(
            Command::new("launchctl")
                .args(["bootstrap", &format!("gui/{}", self.uid)])
                .arg(self.plist(label)),
            &format!("start {label} with launchctl"),
        )?;
        Ok(())
    }
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Signs the owner in to Cloudflare when needed, makes the tunnel and its
/// address, and starts it at login.
fn tunnel(
    cloudflared: &Path,
    asked: &Asked,
    data: &Path,
    launch: &Launch,
    label: &str,
    lock: &lock::Lock,
) -> Result<(), String> {
    let cloudflare = launch.home.join(".cloudflared");
    let name = format!("landfall-{}", asked.name);
    let id = match tunnel_id(cloudflared, &name)? {
        Some(id) => id,
        None => {
            say(&format!("Making the Cloudflare Tunnel {name}."));
            output(
                Command::new(cloudflared).args(["tunnel", "create", &name]),
                &format!("make the Cloudflare Tunnel {name}"),
            )?;
            tunnel_id(cloudflared, &name)?.ok_or_else(|| {
                format!("cloudflared made the tunnel {name} but does not list it; run setup again.")
            })?
        }
    };
    let key = cloudflare.join(format!("{id}.json"));
    if !key.is_file() {
        return Err(format!(
            "The Cloudflare Tunnel {name} was made on another machine, so its key is not here; delete it with: {} tunnel delete {name}, then run setup again.",
            cloudflared.display()
        ));
    }
    say(&format!("Pointing {} at the tunnel.", asked.address));
    let routed = Command::new(cloudflared)
        .args([
            "tunnel",
            "route",
            "dns",
            "--overwrite-dns",
            &name,
            &asked.address,
        ])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Could not run cloudflared ({e}); run setup again."))?;
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&routed.stdout),
        String::from_utf8_lossy(&routed.stderr)
    );
    if !routed.status.success() {
        return Err(format!(
            "Could not point {} at the tunnel in Cloudflare; it said:\n{}",
            asked.address,
            indent(&said)
        ));
    }
    if under_another_domain(&said, &asked.address) {
        return Err(format!(
            "Cloudflare put {} under another domain, because this Mac is signed in to Cloudflare for that domain; it said:\n{}\nIn Cloudflare's DNS page, delete the record it made, then move {} aside and run setup again, picking the domain {} belongs to when your browser asks.",
            asked.address,
            indent(&said),
            cloudflare.join("cert.pem").display(),
            asked.address
        ));
    }
    let config = data.join("tunnel.yml");
    write(
        &config,
        &format!(
            "# Written by landfall-server setup.\n\
             tunnel: {id}\n\
             credentials-file: {}\n\
             ingress:\n\
             \x20 - hostname: {}\n\
             \x20   service: http://{}\n\
             \x20   # The tunnel passes on only requests Cloudflare Access let through for this lock.\n\
             \x20   originRequest:\n\
             \x20     access:\n\
             \x20       required: true\n\
             \x20       teamName: {}\n\
             \x20       audTag:\n\
             \x20         - {}\n\
             \x20 - service: http_status:404\n",
            key.display(),
            asked.address,
            asked.listen,
            lock.team,
            lock.aud
        ),
    )?;
    let log = tunnel_log(&launch.home, &asked.name);
    launch.start(
        label,
        &[
            cloudflared.display().to_string(),
            "tunnel".to_string(),
            "--no-autoupdate".to_string(),
            "--config".to_string(),
            config.display().to_string(),
            "run".to_string(),
            name,
        ],
        &log,
    )?;
    say(&format!(
        "The tunnel starts now and at each login ({label})."
    ));
    Ok(())
}

/// Where the server's launch agent writes what the server says.
pub(crate) fn server_log(home: &Path, name: &str) -> PathBuf {
    home.join("Library/Logs")
        .join(format!("landfall-{name}.log"))
}

/// Signs the owner in to Cloudflare when this Mac holds no sign-in Cloudflare
/// accepts, and gives back the account that sign-in is for.
fn signed_in(cloudflared: &Path, home: &Path, asked: &Asked) -> Result<String, String> {
    let cloudflare = home.join(".cloudflared");
    let sign_in = || {
        println!(
            "\n>> Sign in to Cloudflare: your browser opens; pick the domain {} belongs to and approve.",
            asked.address
        );
        talk(
            Command::new(cloudflared).args(["tunnel", "login"]),
            "sign in to Cloudflare",
        )
    };
    let cert = cloudflare.join("cert.pem");
    if !cert.is_file() {
        sign_in()?;
    }
    let name = format!("landfall-{}", asked.name);
    match tunnel_id(cloudflared, &name) {
        // Cloudflare refuses a sign-in it no longer knows, and cloudflared will not sign in over it.
        Err(said) if said.to_lowercase().contains("unauthorized") => {
            let kept = cloudflare.join("cert.pem.old");
            std::fs::rename(&cert, &kept).map_err(|e| {
                format!(
                    "Cloudflare refused the sign-in in {}, and setup could not put it aside ({e}); move it, then run setup again.",
                    cert.display()
                )
            })?;
            say(&format!(
                "Cloudflare no longer accepts the sign-in kept on this Mac; it is kept as {}, and you sign in again.",
                kept.display()
            ));
            sign_in()?;
            tunnel_id(cloudflared, &name)?;
        }
        listed => {
            listed?;
        }
    }
    account_in(&cert).ok_or_else(|| {
        format!(
            "The Cloudflare sign-in in {} does not say which account it is for; move it aside and run setup again, which signs you in anew.",
            cert.display()
        )
    })
}

/// The account a cloudflared sign-in file is for, which cloudflared keeps in its ARGO TUNNEL TOKEN block.
fn account_in(cert: &Path) -> Option<String> {
    use base64::Engine;
    let text = std::fs::read_to_string(cert).ok()?;
    let block: String = text
        .lines()
        .skip_while(|line| *line != "-----BEGIN ARGO TUNNEL TOKEN-----")
        .skip(1)
        .take_while(|line| !line.starts_with("-----END"))
        .collect();
    let token = base64::engine::general_purpose::STANDARD
        .decode(block)
        .ok()?;
    let token: serde_json::Value = serde_json::from_slice(&token).ok()?;
    token["accountID"]
        .as_str()
        .filter(|account| !account.is_empty() && account.chars().all(|c| c.is_ascii_alphanumeric()))
        .map(str::to_string)
}

/// Where the tunnel's launch agent writes what cloudflared says.
pub(crate) fn tunnel_log(home: &Path, name: &str) -> PathBuf {
    home.join("Library/Logs")
        .join(format!("landfall-{name}-tunnel.log"))
}

/// Whether cloudflared named `address` with more after it, as it does for a host name outside the signed-in domain.
fn under_another_domain(said: &str, address: &str) -> bool {
    said.match_indices(&format!("{address}."))
        .any(|(at, found)| {
            said[at + found.len()..]
                .chars()
                .next()
                .is_some_and(|next| next.is_ascii_alphanumeric())
        })
}

/// The last lines of `log`, indented, or a sentence saying it has none yet.
fn last_lines(log: &Path) -> String {
    let said = std::fs::read_to_string(log).unwrap_or_default();
    let lines: Vec<&str> = said.lines().collect();
    if lines.is_empty() {
        return "    (nothing yet)".to_string();
    }
    indent(&lines[lines.len().saturating_sub(5)..].join("\n"))
}

fn tunnel_id(cloudflared: &Path, name: &str) -> Result<Option<String>, String> {
    let listed = output(
        Command::new(cloudflared).args(["tunnel", "list", "--output", "json", "--name", name]),
        "list your Cloudflare Tunnels",
    )?;
    let listed: serde_json::Value = serde_json::from_str(if listed.is_empty() { "[]" } else { &listed })
        .map_err(|_| "cloudflared listed its tunnels in a form setup cannot read; update cloudflared with brew upgrade cloudflared, then run setup again.".to_string())?;
    Ok(listed
        .as_array()
        .into_iter()
        .flatten()
        .find(|tunnel| {
            tunnel["name"] == name
                && tunnel["deleted_at"]
                    .as_str()
                    .is_none_or(|at| at.starts_with("0001"))
        })
        .and_then(|tunnel| tunnel["id"].as_str())
        .map(str::to_string))
}

/// Makes the server's one token when it has none, and puts it on the
/// clipboard as the line the cloud's settings take, never on screen.
fn token_for(asked: &Asked, data: &Path) -> Result<(), String> {
    let faulted = |f: Fault| format!("{}; run setup again.", f.0);
    // A token whose paste was never confirmed is made again, since it may be nowhere.
    let waiting = data.join(WAITING);
    if token::exists(data) && !waiting.is_file() {
        say("The server keeps its token; every agent goes on using it.");
        return Ok(());
    }
    write(&waiting, "")?;
    let (made, put_away) = token::make(data).map_err(faulted)?;
    println!(
        "\nEvery cloud agent sends the server one token, the same for all, with a name of its own, so the server lets in your agents and turns everyone else away. \
         Setup made that token and put it on your clipboard as the line LANDFALL_TOKEN=..., which is not shown here.\n\
         In Claude, open Project settings, then Cloud environment, then the gear beside the environment your agents use: paste the line under Environment variables, add {} under Network access to Allowed domains, and save.",
        asked.address
    );
    if put_away {
        println!(
            "The tokens per agent from before are no longer used: remove the lines LANDFALL_TOKEN_W1 and the like there."
        );
    }
    let pasted = clipboard(&format!("LANDFALL_TOKEN={made}\n"))
        .and_then(|()| ask("Paste the line and save, as above."));
    if let Err(stopped) = pasted {
        let _ = clipboard("");
        return Err(stopped);
    }
    let _ = std::fs::remove_file(&waiting);
    clipboard("")?;
    say(&format!(
        "The clipboard is empty again. Running setup again keeps this token; landfall-server new-token --repo {} makes a new one, which shuts out the old.",
        asked.folder.display()
    ));
    Ok(())
}

/// Empties the clipboard after setup ends, however it ends, if it still holds `text`.
const GUARD: &str = "while kill -0 \"$1\" 2>/dev/null; do sleep 1; done; \
[ \"$(printf %s \"$(pbpaste)\" | shasum -a 256 | cut -c1-64)\" = \"$2\" ] && printf '' | pbcopy";

/// Puts `text` on the clipboard, and has it emptied after setup ends if it is still there, even when the owner stops setup.
pub(crate) fn clipboard(text: &str) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    use std::os::unix::process::CommandExt;
    if !text.is_empty() {
        let held: String = Sha256::digest(text.trim_end_matches('\n').as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        // Its own process group, so the Control-C that stops setup does not stop it too.
        let _ = Command::new("/bin/sh")
            .args(["-c", GUARD, "landfall-clipboard"])
            .arg(std::process::id().to_string())
            .arg(held)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
    put(text)
}

fn put(text: &str) -> Result<(), String> {
    let mut copy = Command::new("pbcopy")
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not use the clipboard with pbcopy ({e}); run setup again."))?;
    copy.stdin
        .take()
        .map(|mut input| input.write_all(text.as_bytes()))
        .transpose()
        .map_err(|e| format!("Could not use the clipboard ({e}); run setup again."))?;
    let ended = copy
        .wait()
        .map_err(|e| format!("Could not use the clipboard ({e}); run setup again."))?;
    if !ended.success() {
        return Err("pbcopy could not use the clipboard; run setup again.".to_string());
    }
    Ok(())
}

/// Shows the server answering on this Mac and through the tunnel, and says
/// what is not working if anything is not; gives back the public address.
pub(crate) fn answers(
    listen: &str,
    address: &str,
    key: Option<&str>,
    log: &Path,
    tunnel_log: &Path,
    shut: &dyn Fn(),
) -> Result<String, String> {
    // Tests set a shorter wait, since nothing there makes a real tunnel.
    let wait = std::env::var("LANDFALL_SETUP_WAIT")
        .ok()
        .and_then(|seconds| seconds.parse().ok())
        .map_or(Duration::from_secs(120), Duration::from_secs);
    say("Checking the server answers on this Mac.");
    let listening = format!("Landfall is listening at http://{listen}");
    let started = Instant::now();
    let first = loop {
        let said = std::fs::read_to_string(log).unwrap_or_default();
        match said.lines().next() {
            Some(first) => break first.to_string(),
            None if started.elapsed() >= Duration::from_secs(20) => break String::new(),
            None => std::thread::sleep(Duration::from_millis(200)),
        }
    };
    // Another program on the same address would answer the checks below in this server's place.
    if first != listening
        || !refused_unasked(&format!("http://{listen}/ask"), Duration::from_secs(20))
    {
        let said = std::fs::read_to_string(log).unwrap_or_default();
        let lines: Vec<&str> = said.lines().collect();
        return Err(format!(
            "The server did not answer on this Mac. Its log, {}, says:\n{}\nIf another program uses {listen}, give setup a free address, such as --listen {}.",
            log.display(),
            indent(&lines[lines.len().saturating_sub(5)..].join("\n")),
            next_address(listen)
        ));
    }
    let public = format!("https://{address}");
    // Tests point this at a stand-in for Cloudflare's edge.
    let reach = std::env::var("LANDFALL_SETUP_PUBLIC").unwrap_or_else(|_| public.clone());
    say(&format!(
        "Checking Cloudflare turns away a request to {public} without the machine key and lets one with it through; a new address can take a minute or two."
    ));
    match lock::prove(&reach, key.unwrap_or_default(), wait) {
        lock::Proof::Holds => Ok(public),
        lock::Proof::Open => {
            shut();
            Err(format!(
                "Landfall answered at {public} a request without the machine key, so anyone could reach it. Setup stopped the tunnel, which stays off, and forgot the lock; run the same line again to make the lock again."
            ))
        }
        lock::Proof::NotYet => Err(format!(
            "The server answers on this Mac, but not yet at {public} with the machine key. If the address is new, wait a few minutes and run the same line again; it changes nothing that is already right. The tunnel's log, {}, ends with:\n{}",
            tunnel_log.display(),
            last_lines(tunnel_log)
        )),
    }
}

/// The address one port above `listen`, to suggest when `listen` is taken.
fn next_address(listen: &str) -> String {
    listen
        .parse::<std::net::SocketAddr>()
        .map_or(listen.to_string(), |mut address| {
            address.set_port(address.port().wrapping_add(1));
            address.to_string()
        })
}

/// Whether `url` refuses a request with no token within `wait`: the answer a
/// running Landfall gives, and no other server would.
fn refused_unasked(url: &str, wait: Duration) -> bool {
    let http: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .into();
    let started = Instant::now();
    loop {
        if let Ok(response) = http.post(url).send(&b"{}"[..])
            && response.status().as_u16() == 401
        {
            return true;
        }
        if started.elapsed() >= wait {
            return false;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}
