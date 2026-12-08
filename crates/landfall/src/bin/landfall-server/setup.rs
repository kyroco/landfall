//! `landfall-server setup`: one command that makes a Mac serve one GitHub
//! repository to cloud agents. It installs what is missing, keeps the
//! server's own copy, starts the server and a Cloudflare Tunnel at login,
//! makes the agents, and checks its own work. It stops only where the owner's
//! own hands are needed: signing in, and pasting tokens into the cloud's settings.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use landfall_door::agents;

use crate::{INSTALL, LISTEN, SERVER_SETTINGS};

const USAGE: &str = "landfall-server setup <owner/name> --address <host name> [--branch <name>] [--agents <count>] [--folder <path>]";

/// What the owner asked for.
struct Asked {
    repository: String,
    /// The repository's own name, which names the launch agents, the tunnel and the folder.
    name: String,
    address: String,
    branch: Option<String>,
    agents: usize,
    folder: PathBuf,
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
    let agents = match crate::flag(args, "--agents") {
        Some(count) => count
            .parse()
            .map_err(|_| format!("--agents should be a count, such as 6; run {USAGE}."))?,
        None => 0,
    };
    let folder = crate::flag(args, "--folder")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("landfall").join(format!("{name}.git")));
    Ok(Asked {
        repository,
        name,
        address,
        branch: crate::flag(args, "--branch"),
        agents,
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
    let uid = output(Command::new("id").arg("-u"), "tell your user id")?;
    let launch = Launch {
        home: home.clone(),
        uid,
    };
    let server_label = format!("landfall.{}", asked.name);
    let tunnel_label = format!("landfall.{}.tunnel", asked.name);

    say("Finding Homebrew's gh and cloudflared, and installing what is missing.");
    let [gh, cloudflared] = tools()?;

    let branch = github(&gh, &asked)?;

    // The server is stopped so its branch can be brought level with GitHub underneath it.
    launch.stop(&server_label);
    copy(&gh, &asked, &branch)?;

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
             listen = \"{LISTEN}\"\n\
             \n\
             # The GitHub repository each landing is copied to.\n\
             copy_to = \"{}\"\n",
            asked.repository
        ),
    )?;

    let log = home
        .join("Library/Logs")
        .join(format!("landfall-{}.log", asked.name));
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

    tunnel(&cloudflared, &asked, &data, &launch, &tunnel_label)?;

    agents_for(&asked, &data)?;

    check(&asked, &log)
}

/// Prints one line of what setup is doing.
fn say(line: &str) {
    println!("· {line}");
}

/// Stops and asks the owner to do something only they can, then waits for Return.
fn ask(line: &str) -> Result<(), String> {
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
fn output(command: &mut Command, what: &str) -> Result<String, String> {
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
/// GitHub's when nothing has landed through Landfall since.
fn copy(gh: &Path, asked: &Asked, branch: &str) -> Result<(), String> {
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
    output(
        &mut git(&[
            "fetch",
            "--quiet",
            "origin",
            &format!("refs/heads/{branch}"),
        ]),
        &format!("read the branch {branch} from GitHub"),
    )
    .map_err(|e| format!("{e}\nCheck the branch name given to --branch, then run setup again."))?;
    let github = output(
        &mut git(&["rev-parse", "FETCH_HEAD"]),
        "read GitHub's commit",
    )?;
    let local = output(
        &mut git(&[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ]),
        "read Landfall's branch",
    )
    .unwrap_or_default();
    let level = local.is_empty()
        || local == github
        || git(&["merge-base", "--is-ancestor", &local, &github])
            .stdin(Stdio::null())
            .status()
            .is_ok_and(|ended| ended.success());
    if level {
        if local != github {
            output(
                &mut git(&["update-ref", &format!("refs/heads/{branch}"), &github]),
                "bring Landfall's branch level with GitHub",
            )?;
        }
        say(&format!(
            "Landfall's {branch} is at GitHub's commit {}.",
            &github[..12.min(github.len())]
        ));
    } else {
        say(&format!(
            "Landfall's {branch} holds landings GitHub does not have yet, so it was left as it is; the copy to GitHub catches up."
        ));
    }
    Ok(())
}

/// Starts and stops the owner's launch agents.
struct Launch {
    home: PathBuf,
    uid: String,
}

impl Launch {
    fn stop(&self, label: &str) {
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
        let agents = self.home.join("Library/LaunchAgents");
        let _ = std::fs::create_dir_all(&agents);
        if let Some(logs) = log.parent() {
            let _ = std::fs::create_dir_all(logs);
        }
        let plist = agents.join(format!("{label}.plist"));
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
        self.stop(label);
        output(
            Command::new("launchctl")
                .args(["bootstrap", &format!("gui/{}", self.uid)])
                .arg(&plist),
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
) -> Result<(), String> {
    let cloudflare = launch.home.join(".cloudflared");
    if !cloudflare.join("cert.pem").is_file() {
        println!(
            "\n>> Sign in to Cloudflare: your browser opens; pick the domain {} belongs to and approve.",
            asked.address
        );
        talk(
            Command::new(cloudflared).args(["tunnel", "login"]),
            "sign in to Cloudflare",
        )?;
    }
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
    output(
        Command::new(cloudflared).args([
            "tunnel",
            "route",
            "dns",
            "--overwrite-dns",
            &name,
            &asked.address,
        ]),
        &format!("point {} at the tunnel in Cloudflare", asked.address),
    )?;
    let config = data.join("tunnel.yml");
    write(
        &config,
        &format!(
            "# Written by landfall-server setup.\n\
             tunnel: {id}\n\
             credentials-file: {}\n\
             ingress:\n\
             \x20 - hostname: {}\n\
             \x20   service: http://{LISTEN}\n\
             \x20 - service: http_status:404\n",
            key.display(),
            asked.address
        ),
    )?;
    let log = launch
        .home
        .join("Library/Logs")
        .join(format!("landfall-{}-tunnel.log", asked.name));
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

/// Makes the agents w1 to wN that are not there yet, and puts each new token
/// on the clipboard for the owner to paste into the cloud's settings, never on screen.
fn agents_for(asked: &Asked, data: &Path) -> Result<(), String> {
    let held = agents::names(data).map_err(|f| format!("{}; run setup again.", f.0))?;
    let new: Vec<String> = (1..=asked.agents)
        .map(|n| format!("w{n}"))
        .filter(|name| !held.contains(name))
        .collect();
    let kept = asked.agents - new.len();
    if kept > 0 {
        say(&format!(
            "{kept} agent(s) already have a token, and keep it."
        ));
    }
    if new.is_empty() {
        return Ok(());
    }
    println!(
        "\n>> Next, each new agent's token goes on your clipboard, one at a time. In Claude, open the project's settings, then Cloud environment, then the gear beside the environment your agents use. There:\n   - under Network access, add {} to Allowed domains;\n   - under Environment variables, add one line per agent, as setup asks.",
        asked.address
    );
    for name in &new {
        let token = agents::add(data, name).map_err(|f| format!("{}; run setup again.", f.0))?;
        clipboard(&token)?;
        ask(&format!(
            "{name}'s token is on your clipboard: add the line LANDFALL_TOKEN_{}= and paste after the =.",
            name.to_uppercase()
        ))?;
    }
    clipboard("")?;
    say("The clipboard is empty again.");
    Ok(())
}

fn clipboard(text: &str) -> Result<(), String> {
    let mut copy = Command::new("pbcopy")
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not use the clipboard with pbcopy ({e}); run setup again."))?;
    copy.stdin
        .take()
        .map(|mut input| input.write_all(text.as_bytes()))
        .transpose()
        .map_err(|e| format!("Could not use the clipboard ({e}); run setup again."))?;
    copy.wait()
        .map_err(|e| format!("Could not use the clipboard ({e}); run setup again."))?;
    Ok(())
}

/// Shows the server answering on this Mac and through the tunnel, and says what is not working if anything is not.
fn check(asked: &Asked, log: &Path) -> Result<(), String> {
    // Tests set a shorter wait, since nothing there makes a real tunnel.
    let wait = std::env::var("LANDFALL_SETUP_WAIT")
        .ok()
        .and_then(|seconds| seconds.parse().ok())
        .map_or(Duration::from_secs(120), Duration::from_secs);
    say("Checking the server answers on this Mac.");
    if !refused_unasked(&format!("http://{LISTEN}/ask"), Duration::from_secs(20)) {
        let said = std::fs::read_to_string(log).unwrap_or_default();
        return Err(format!(
            "The server did not answer on this Mac. Its log, {}, says:\n{}",
            log.display(),
            indent(
                said.lines()
                    .rev()
                    .take(5)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join("\n")
                    .as_str()
            )
        ));
    }
    let public = format!("https://{}", asked.address);
    say(&format!(
        "Checking the server answers at {public}; a new address can take a minute or two."
    ));
    if !refused_unasked(&format!("{public}/ask"), wait) {
        return Err(format!(
            "The server answers on this Mac, but not yet at {public}. If the address is new, wait a few minutes and run the same line again; it changes nothing that is already right. The tunnel's log is in ~/Library/Logs."
        ));
    }
    println!(
        "\nLandfall serves {} at {public}, and starts by itself when you log in.\n\
         A request with no token is refused there, as it should be.\n\
         An agent's machine connects with its own token, for w1:\n    \
         curl -fsSL {INSTALL} | LANDFALL_TOKEN=\"$LANDFALL_TOKEN_W1\" sh -s -- connect --server {public} --name w1",
        asked.repository
    );
    Ok(())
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
