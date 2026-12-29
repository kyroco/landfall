//! `landfall-server start --stay-up` and `landfall-server stop`: a Mac launch
//! agent, or on Linux a systemd user service, that runs the server for one
//! clone now and after each restart, and taking away what the Cloudflare setup
//! of Landfall 0.1.2 to 0.1.4 left.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::Place;

/// The flag the launch agent or the service starts the server with, so it names the right way to stop it.
pub const IN_BACKGROUND: &str = "--in-background";

/// How long start --stay-up waits to see the background server reach the remote.
const WAIT: Duration = Duration::from_secs(10);

fn home() -> Result<PathBuf, String> {
    std::env::var_os("HOME").map(PathBuf::from).ok_or_else(|| {
        "HOME is not set, so Landfall cannot find your launch agents; run it in your own Terminal."
            .to_string()
    })
}

fn agents(home: &Path) -> PathBuf {
    home.join("Library/LaunchAgents")
}

/// Runs `program` with `args`, saying nothing, and hands back whether it ended well.
fn quietly(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Runs systemctl for the person's own services. A shell with no login of its own, such as one from sudo, does not say where their systemd is, so this does.
fn systemctl(args: &[&str]) -> bool {
    let mut command = Command::new("systemctl");
    if std::env::var_os("XDG_RUNTIME_DIR").is_none() {
        command.env("XDG_RUNTIME_DIR", format!("/run/user/{}", uid()));
    }
    command
        .arg("--user")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// What keeps a background server running on this machine: a Mac's launchd, or systemd on Linux.
#[derive(Clone, Copy)]
enum Keeper {
    Launchd,
    Systemd,
}

impl Keeper {
    /// launchd where its launchctl is found, which is only on a Mac.
    fn here() -> Self {
        let path = std::env::var_os("PATH").unwrap_or_default();
        if std::env::split_paths(&path).any(|folder| folder.join("launchctl").is_file()) {
            Keeper::Launchd
        } else {
            Keeper::Systemd
        }
    }

    /// The setup file of the server `label`.
    fn setup(self, home: &Path, label: &str) -> PathBuf {
        match self {
            Keeper::Launchd => agents(home).join(format!("{label}.plist")),
            Keeper::Systemd => services(home).join(format!("{label}.service")),
        }
    }

    /// `arg` as the setup file holds it, so a setup can be told by the folder it runs in.
    fn arg(self, arg: &str) -> String {
        match self {
            Keeper::Launchd => format!("<string>{}</string>", xml(arg)),
            // systemd reads $ in a command as a variable.
            Keeper::Systemd => quoted(&arg.replace('$', "$$")),
        }
    }

    /// The setup file's whole text: the server `label` runs `program` with the settings `envs`, and writes to `log`.
    fn text(self, label: &str, program: &[String], envs: &[(&str, String)], log: &Path) -> String {
        let kept_in = log.parent().unwrap_or(log).display().to_string();
        let log = log.display().to_string();
        match self {
            Keeper::Launchd => {
                let program: String = program
                    .iter()
                    .map(|arg| format!("    {}\n", self.arg(arg)))
                    .collect();
                let settings: String = envs
                    .iter()
                    .map(|(name, value)| {
                        format!(
                            "    <key>{name}</key>\n    <string>{}</string>\n",
                            xml(value)
                        )
                    })
                    .collect();
                let log_at = xml(&log);
                format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \x20 <key>Label</key>\n  <string>{label}</string>\n\
         \x20 <key>ProgramArguments</key>\n  <array>\n{program}  </array>\n\
         \x20 <key>EnvironmentVariables</key>\n  <dict>\n{settings}  </dict>\n\
         \x20 <key>RunAtLoad</key>\n  <true/>\n\
         \x20 <key>KeepAlive</key>\n  <true/>\n\
         \x20 <key>StandardOutPath</key>\n  <string>{log_at}</string>\n\
         \x20 <key>StandardErrorPath</key>\n  <string>{log_at}</string>\n\
         </dict>\n\
         </plist>\n"
                )
            }
            Keeper::Systemd => {
                // The program's own path is the one word in which systemd leaves $ as it is.
                let program: Vec<String> = program
                    .iter()
                    .enumerate()
                    .map(|(at, arg)| if at == 0 { quoted(arg) } else { self.arg(arg) })
                    .collect();
                let settings: String = envs
                    .iter()
                    .map(|(name, value)| {
                        format!("Environment={}\n", quoted(&format!("{name}={value}")))
                    })
                    .collect();
                // No limit on how often it is started again, as launchd has none, so a server that waits for the network comes back.
                // systemd cannot open a log whose folder is gone, as with a clone moved or made anew, so it is told not to start the server then.
                format!(
                    "[Unit]\nDescription={label}\nConditionPathExists={kept_in}\nStartLimitIntervalSec=0\n\n\
                     [Service]\nExecStart={}\n{settings}\
                     StandardOutput=append:{log}\nStandardError=append:{log}\n\
                     Restart=always\nRestartSec=10\n\n\
                     [Install]\nWantedBy=default.target\n",
                    program.join(" "),
                    kept_in = kept_in.replace('%', "%%"),
                    log = log.replace('%', "%%"),
                )
            }
        }
    }

    /// Starts the server `label` now and at each login, from its setup file at `setup`.
    fn run(self, label: &str, setup: &Path) -> bool {
        match self {
            Keeper::Launchd => {
                self.end(label);
                quietly(
                    "launchctl",
                    &[
                        "bootstrap",
                        &format!("gui/{}", uid()),
                        &setup.display().to_string(),
                    ],
                )
            }
            Keeper::Systemd => {
                let unit = format!("{label}.service");
                systemctl(&["daemon-reload"])
                    && systemctl(&["enable", &unit])
                    && systemctl(&["restart", &unit])
            }
        }
    }

    /// Stops the server `label`, which may not be running at all, and hands back false when it may still be: launchd refuses only what it does not run, and systemd only when it was not reached.
    fn end(self, label: &str) -> bool {
        match self {
            Keeper::Launchd => {
                quietly("launchctl", &["bootout", &format!("gui/{}/{label}", uid())]);
                true
            }
            Keeper::Systemd => systemctl(&["stop", &format!("{label}.service")]),
        }
    }

    /// Removes the setup file at `setup`, so the server is not started at the next login.
    fn forget(self, setup: &Path) -> std::io::Result<()> {
        std::fs::remove_file(setup)?;
        if let (Keeper::Systemd, Some(folder), Some(unit)) =
            (self, setup.parent(), setup.file_name())
        {
            // The link that enable made, which systemctl can no longer take away once the file is gone.
            let _ = std::fs::remove_file(folder.join("default.target.wants").join(unit));
            systemctl(&["daemon-reload"]);
        }
        Ok(())
    }
}

/// Where a person's own systemd services are.
fn services(home: &Path) -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|config| config.is_absolute())
        .unwrap_or_else(|| home.join(".config"))
        .join("systemd/user")
}

/// `text` as one word of a systemd setup file, which reads % as the start of a name of its own.
fn quoted(text: &str) -> String {
    format!(
        "\"{}\"",
        text.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%")
    )
}

/// The background server's name for the clone at `folder`: its folder's name, and a hash of its whole path, since two clones can have folders of the same name.
fn label(folder: &Path) -> String {
    format!(
        "landfall-server.{}-{:016x}",
        crate::folder_name(folder),
        crate::fnv(folder.as_os_str().as_encoded_bytes())
    )
}

/// The setups written for the clone at `folder`, each its label and its setup file: by this release's name, and by the folder's name alone as Landfall 1.0.3 and older named them, each only when it runs that very folder, spelled as given or by its real path, as start wrote it from inside the clone.
fn setups(keeper: Keeper, home: &Path, folder: &Path) -> Vec<(String, PathBuf)> {
    let mut spellings = vec![folder.to_path_buf()];
    spellings.extend(
        std::fs::canonicalize(folder)
            .ok()
            .filter(|real| real != folder),
    );
    let mut found: Vec<(String, PathBuf)> = vec![];
    for folder in &spellings {
        let ours = keeper.arg(&folder.display().to_string());
        for label in [
            label(folder),
            format!("landfall-server.{}", crate::folder_name(folder)),
        ] {
            let setup = keeper.setup(home, &label);
            let runs_it = std::fs::read_to_string(&setup).is_ok_and(|text| text.contains(&ours));
            if runs_it && !found.iter().any(|(seen, _)| *seen == label) {
                found.push((label, setup));
            }
        }
    }
    found
}

/// Removes the setup files written for the clone at `repo`, and hands back the labels of those it removed.
fn take_setup_away(keeper: Keeper, home: &Path, repo: &Path) -> Vec<String> {
    setups(keeper, home, repo)
        .into_iter()
        .filter(|(_, setup)| keeper.forget(setup).is_ok())
        .map(|(label, _)| label)
        .collect()
}

/// Tells the owner `said` once, in a notice on the Mac.
fn notify(said: &str) {
    let script = format!(
        "display notification \"{}\" with title \"Landfall\"",
        said.replace('\\', "\\\\").replace('"', "\\\"")
    );
    let _ = Command::new("osascript")
        .args(["-e", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Takes away the setup of a clone that is gone, when it is the one written for that very folder: its setup file, the server log launchd opened for it and every folder launchd made to hold that log, so nothing is left that looks like the clone. The owner is told once, in a notice on the Mac, and the agent is stopped last, since stopping it ends this server.
pub fn clone_gone(repo: &Path, data: Option<PathBuf>) {
    let Ok(home) = home() else { return };
    let keeper = Keeper::here();
    let labels = take_setup_away(keeper, &home, repo);
    if labels.is_empty() {
        return;
    }
    let data = data.unwrap_or_else(|| repo.join(".git/landfall"));
    let _ = std::fs::remove_file(data.join("server.log"));
    // Only empty folders are removed, so anything else under the clone's old place stays.
    let mut folder = data.as_path();
    while folder.starts_with(repo) && std::fs::remove_dir(folder).is_ok() {
        let Some(parent) = folder.parent() else { break };
        folder = parent;
    }
    notify(&format!(
        "{} is gone, so its Landfall server stopped and will not start again. To serve the repository from another clone, run landfall-server start --stay-up there.",
        repo.display()
    ));
    for label in labels {
        keeper.end(&label);
    }
}

/// Takes away the setup of the clone at `repo`, left from before only one server could run for a repository, once the clone at `serving` already serves it, so it is not started again every ten seconds. The owner is told once, in a notice on the Mac, and the agent is stopped last, since stopping it ends this server.
pub fn another_serves(repo: &Path, serving: &str) {
    let Ok(home) = home() else { return };
    let keeper = Keeper::here();
    let labels = take_setup_away(keeper, &home, repo);
    if labels.is_empty() {
        return;
    }
    notify(&format!(
        "The clone at {serving} already serves the repository of {}, so the Landfall server set up there stopped and will not start again.",
        repo.display()
    ));
    for label in labels {
        keeper.end(&label);
    }
}

fn uid() -> String {
    Command::new("id")
        .arg("-u")
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .unwrap_or_default()
}

/// Whether this machine already keeps the person's services after they log out, as it does once an administrator said so.
fn lingers() -> bool {
    Command::new("loginctl")
        .args(["show-user", &uid(), "--property=Linger"])
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|out| out.stdout.trim_ascii() == b"Linger=yes")
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Writes the setup that runs start for this clone at each login and again if it stops, and starts it now.
pub fn start(
    place: &Place,
    remote: &str,
    branch: &str,
    every: Option<Duration>,
    limit: Option<&str>,
    key: Option<&Path>,
    unsandboxed: bool,
) -> Result<(), String> {
    let home = home()?;
    let keeper = Keeper::here();
    let me = crate::update::program()
        .ok_or("Could not tell where landfall-server is; run it by its full path.")?;
    let label = label(place.folder());
    let setup = keeper.setup(&home, &label);
    // A setup this clone got from Landfall 1.0.3 or older goes by the folder's name alone, and this one takes its place.
    for (old, at) in setups(keeper, &home, place.folder()) {
        if old != label {
            keeper.end(&old);
            let _ = keeper.forget(&at);
        }
    }
    let log = place.data().join("server.log");
    // Only what the owner gave is kept, so a server without it follows each version's own time.
    let given_every = every.map(|every| {
        [
            crate::CHECK_EVERY.to_string(),
            format!("{}s", every.as_secs()),
        ]
    });
    let limit = limit.map(|limit| ["--agent-limit".to_string(), limit.to_string()]);
    let key = key.map(|key| ["--ssh-key".to_string(), key.display().to_string()]);
    let program: Vec<String> = [
        me.display().to_string(),
        "start".to_string(),
        "--repo".to_string(),
        place.folder().display().to_string(),
        "--data".to_string(),
        place.data().display().to_string(),
        "--remote".to_string(),
        remote.to_string(),
        "--branch".to_string(),
        branch.to_string(),
    ]
    .into_iter()
    .chain(given_every.into_iter().flatten())
    .chain(limit.into_iter().flatten())
    .chain(key.into_iter().flatten())
    .chain(unsandboxed.then(|| landfall_merge::TESTS_WITHOUT_SANDBOX.to_string()))
    .chain([IN_BACKGROUND.to_string()])
    .collect();
    // The same PATH and SSH agent as this shell, so the server finds the same git and signs in as it does.
    let envs: Vec<(&str, String)> = ["PATH", "SSH_AUTH_SOCK"]
        .into_iter()
        .filter_map(|name| Some((name, std::env::var(name).ok()?)))
        // The Mac's own agent socket moves at each restart, and launchd hands the new one to the server itself.
        .filter(|(_, value)| !value.contains("/com.apple.launchd."))
        .collect();
    let text = keeper.text(&label, &program, &envs, &log);
    let folder = setup.parent().unwrap_or(&home);
    let wrote = std::fs::create_dir_all(folder)
        .and_then(|()| std::fs::create_dir_all(place.data()))
        .and_then(|()| std::fs::write(&setup, text));
    wrote.map_err(|e| {
        format!(
            "Could not write {} ({e}); check who may write there, then run the same command again.",
            setup.display()
        )
    })?;
    let before = std::fs::metadata(&log).map(|meta| meta.len()).unwrap_or(0);
    if !keeper.run(&label, &setup) {
        let _ = keeper.forget(&setup);
        return Err(
            "Staying up after a restart needs launchd on a Mac, or on Linux systemd running for your user, and it did not start the server; on this machine, run landfall-server start from your own service manager."
                .to_string(),
        );
    }
    // A Linux machine ends a person's services when they log out, unless it is told to keep them, which some allow only an administrator to do.
    if matches!(keeper, Keeper::Systemd) && !quietly("loginctl", &["enable-linger"]) && !lingers() {
        println!(
            "This machine stops the server when you log out. To keep it running, and start it with the machine, run once: sudo loginctl enable-linger \"$USER\""
        );
    }
    let stop = "landfall-server stop, in this clone, stops it";
    let waited = std::time::Instant::now();
    while waited.elapsed() < WAIT {
        let said = std::fs::read(&log).unwrap_or_default();
        let said = String::from_utf8_lossy(said.get(before as usize..).unwrap_or_default());
        if said.contains(crate::TAKING) {
            println!(
                "Landfall reached {remote} and is running in the background, and starts again after each restart; it writes to {}. {stop}.",
                log.display()
            );
            return Ok(());
        }
        let unreached = said
            .lines()
            .find_map(|line| line.split_once(landfall_door::remote::UNREACHED));
        if let Some((_, why)) = unreached {
            return Err(format!(
                "Landfall started in the background but could not reach {remote}: {}. It tries again every {} seconds and writes to {}; {stop}.",
                why.trim_start_matches(':').trim(),
                every.unwrap_or(landfall_door::remote::EVERY).as_secs(),
                log.display()
            ));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let said = std::fs::read(&log).unwrap_or_default();
    let said = String::from_utf8_lossy(said.get(before as usize..).unwrap_or_default());
    // A server that stopped before reaching the remote says why last, so that is passed on; a first copy of a big repository may still be under way.
    let last = said
        .lines()
        .last()
        .map(|line| format!(" It last said: {}", line.trim()))
        .unwrap_or_default();
    println!(
        "Landfall started in the background but has not reached {remote} after {} seconds; it writes to {}, and {stop}.{last}",
        WAIT.as_secs(),
        log.display()
    );
    Ok(())
}

pub fn stop(place: &Place) -> Result<(), String> {
    let keeper = Keeper::here();
    let found = setups(keeper, &home()?, place.folder());
    if found.is_empty() {
        // No background server is what stop asks for, so this ends as a success and a following start still runs.
        println!(
            "Landfall was not started with --stay-up for this clone, so there is nothing to stop; a server started with start alone stops with Ctrl-C in its terminal, or with the service manager that started it, such as systemctl --user stop."
        );
        return Ok(());
    }
    if !found.iter().all(|(label, _)| keeper.end(label)) {
        return Err(
            "Landfall is still running, because systemd did not answer for your user; log in as the user who started it, then run landfall-server stop again."
                .to_string(),
        );
    }
    // What the runners had started does not end with the server, so it is ended here.
    landfall_merge::end_left_running(&place.data().join("merge.git"));
    for (_, setup) in &found {
        keeper.forget(setup).map_err(|e| {
            format!(
                "Landfall is stopped, but {} could not be removed ({e}), so it starts again at the next restart; remove that file.",
                setup.display()
            )
        })?;
    }
    println!("Landfall is stopped, and stays stopped after a restart.");
    Ok(())
}

/// Stops and removes the launch agents the setup of Landfall 0.1.2 to 0.1.4
/// made, its server and its Cloudflare tunnel, which the new way needs neither of.
pub fn retire_old_setup() {
    let Ok(home) = home() else { return };
    let mut gone = vec![];
    for folder in [agents(&home), home.join("landfall/off")] {
        for file in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let file_name = file.file_name().to_string_lossy().into_owned();
            let Some(label) = file_name
                .strip_prefix("landfall.")
                .and_then(|rest| rest.strip_suffix(".plist"))
                .map(|rest| format!("landfall.{rest}"))
            else {
                continue;
            };
            Keeper::Launchd.end(&label);
            if std::fs::remove_file(file.path()).is_ok() && !gone.contains(&label) {
                gone.push(label);
            }
        }
    }
    if !gone.is_empty() {
        println!(
            "The server and Cloudflare tunnel that the old Landfall setup started at each login ({}) are stopped and removed; the tunnel and its lock stay listed in your Cloudflare account until you delete them there.",
            gone.join(", ")
        );
    }
}
