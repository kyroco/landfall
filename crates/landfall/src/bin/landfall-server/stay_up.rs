//! `landfall-server start --stay-up` and `landfall-server stop`: a Mac launch
//! agent that runs the server for one clone now and after each restart, and
//! taking away what the Cloudflare setup of Landfall 0.1.2 to 0.1.4 left.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::Place;

/// The flag the launch agent starts the server with, so it names the right way to stop it.
pub const IN_BACKGROUND: &str = "--in-background";

/// How long start --stay-up waits to see the background server reach the remote.
const WAIT: std::time::Duration = std::time::Duration::from_secs(10);

fn home() -> Result<PathBuf, String> {
    std::env::var_os("HOME").map(PathBuf::from).ok_or_else(|| {
        "HOME is not set, so Landfall cannot find your launch agents; run it in your own Terminal."
            .to_string()
    })
}

fn agents(home: &Path) -> PathBuf {
    home.join("Library/LaunchAgents")
}

/// The launch agent's name for the clone at `folder`: its folder's name, and a hash of its whole path, since two clones can have folders of the same name.
fn label(folder: &Path) -> String {
    format!(
        "landfall-server.{}-{:016x}",
        crate::folder_name(folder),
        crate::fnv(folder.as_os_str().as_encoded_bytes())
    )
}

/// The launch agents written for the clone at `folder`, each its label and its setup file: by this release's name, and by the folder's name alone as Landfall 1.0.3 and older named them, each only when it runs that very folder, spelled as given or by its real path, as start wrote it from inside the clone.
fn setups(home: &Path, folder: &Path) -> Vec<(String, PathBuf)> {
    let mut spellings = vec![folder.to_path_buf()];
    spellings.extend(
        std::fs::canonicalize(folder)
            .ok()
            .filter(|real| real != folder),
    );
    let mut found: Vec<(String, PathBuf)> = vec![];
    for folder in &spellings {
        let ours = format!("<string>{}</string>", xml(&folder.display().to_string()));
        for label in [
            label(folder),
            format!("landfall-server.{}", crate::folder_name(folder)),
        ] {
            let plist = agents(home).join(format!("{label}.plist"));
            let runs_it = std::fs::read_to_string(&plist).is_ok_and(|text| text.contains(&ours));
            if runs_it && !found.iter().any(|(seen, _)| *seen == label) {
                found.push((label, plist));
            }
        }
    }
    found
}

/// Removes the setup files of the launch agents written for the clone at `repo`, and hands back the labels of those it removed.
fn take_setup_away(home: &Path, repo: &Path) -> Vec<String> {
    setups(home, repo)
        .into_iter()
        .filter(|(_, plist)| std::fs::remove_file(plist).is_ok())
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

/// Takes away the launch agent of a clone that is gone, when it is the one written for that very folder: its setup file, the server log launchd opened for it and every folder launchd made to hold that log, so nothing is left that looks like the clone. The owner is told once, in a notice on the Mac, and the agent is stopped last, since stopping it ends this server.
pub fn clone_gone(repo: &Path, data: Option<PathBuf>) {
    let Ok(home) = home() else { return };
    let labels = take_setup_away(&home, repo);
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
    labels.iter().for_each(|label| bootout(label));
}

/// Takes away the launch agent of the clone at `repo`, left from before only one server could run for a repository, once the clone at `serving` already serves it, so it is not started again every ten seconds. The owner is told once, in a notice on the Mac, and the agent is stopped last, since stopping it ends this server.
pub fn another_serves(repo: &Path, serving: &str) {
    let Ok(home) = home() else { return };
    let labels = take_setup_away(&home, repo);
    if labels.is_empty() {
        return;
    }
    notify(&format!(
        "The clone at {serving} already serves the repository of {}, so the Landfall server set up there stopped and will not start again.",
        repo.display()
    ));
    labels.iter().for_each(|label| bootout(label));
}

fn uid() -> String {
    Command::new("id")
        .arg("-u")
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .unwrap_or_default()
}

/// Stops the launch agent `label`, which may not be running at all.
fn bootout(label: &str) {
    let _ = Command::new("launchctl")
        .args(["bootout", &format!("gui/{}/{label}", uid())])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Writes the launch agent that runs start for this clone at each login and again if it stops, and starts it now.
pub fn start(
    place: &Place,
    remote: &str,
    branch: &str,
    limit: Option<&str>,
    key: Option<&Path>,
    unsandboxed: bool,
) -> Result<(), String> {
    let home = home()?;
    let me = std::env::current_exe().map_err(|e| {
        format!("Could not tell where landfall-server is ({e}); run it by its full path.")
    })?;
    let label = label(place.folder());
    let plist = agents(&home).join(format!("{label}.plist"));
    // A setup this clone got from Landfall 1.0.3 or older goes by the folder's name alone, and this one takes its place.
    for (old, at) in setups(&home, place.folder()) {
        if old != label {
            bootout(&old);
            let _ = std::fs::remove_file(at);
        }
    }
    let log = place.data().join("server.log");
    let limit = limit.map(|limit| ["--agent-limit".to_string(), limit.to_string()]);
    let key = key.map(|key| ["--ssh-key".to_string(), key.display().to_string()]);
    let program: String = [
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
    .chain(limit.into_iter().flatten())
    .chain(key.into_iter().flatten())
    .chain(unsandboxed.then(|| landfall_merge::TESTS_WITHOUT_SANDBOX.to_string()))
    .chain([IN_BACKGROUND.to_string()])
    .map(|arg| format!("    <string>{}</string>\n", xml(&arg)))
    .collect();
    // The same PATH and SSH agent as this shell, so the server finds the same git and signs in as it does.
    let settings: String = ["PATH", "SSH_AUTH_SOCK"]
        .iter()
        .filter_map(|name| Some((name, std::env::var(name).ok()?)))
        // The Mac's own agent socket moves at each restart, and launchd hands the new one to the server itself.
        .filter(|(_, value)| !value.contains("/com.apple.launchd."))
        .map(|(name, value)| {
            format!(
                "    <key>{name}</key>\n    <string>{}</string>\n",
                xml(&value)
            )
        })
        .collect();
    let log_at = xml(&log.display().to_string());
    let text = format!(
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
    );
    let wrote = std::fs::create_dir_all(agents(&home))
        .and_then(|()| std::fs::create_dir_all(place.data()))
        .and_then(|()| std::fs::write(&plist, text));
    wrote.map_err(|e| {
        format!(
            "Could not write {} ({e}); check who may write there, then run the same command again.",
            plist.display()
        )
    })?;
    bootout(&label);
    let before = std::fs::metadata(&log).map(|meta| meta.len()).unwrap_or(0);
    let started = Command::new("launchctl")
        .args(["bootstrap", &format!("gui/{}", uid())])
        .arg(&plist)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if !started.is_ok_and(|status| status.success()) {
        let _ = std::fs::remove_file(&plist);
        return Err(
            "Staying up after a restart needs a Mac's launchctl, which did not start the server; on this machine, run landfall-server start from your own service manager."
                .to_string(),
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
                "Landfall started in the background but could not reach {remote}: {}. It tries again every 2 seconds and writes to {}; {stop}.",
                why.trim_start_matches(':').trim(),
                log.display()
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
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
    let found = setups(&home()?, place.folder());
    if found.is_empty() {
        // No background server is what stop asks for, so this ends as a success and a following start still runs.
        println!(
            "Landfall was not started with --stay-up for this clone, so there is nothing to stop; a server started with start alone stops with Ctrl-C in its terminal, or with the service manager that started it, such as systemctl --user stop."
        );
        return Ok(());
    }
    found.iter().for_each(|(label, _)| bootout(label));
    // What the runners had started does not end with the server, so it is ended here.
    landfall_merge::end_left_running(&place.data().join("merge.git"));
    for (_, plist) in &found {
        std::fs::remove_file(plist).map_err(|e| {
            format!(
                "Landfall is stopped, but {} could not be removed ({e}), so it starts again at the next restart; remove that file.",
                plist.display()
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
            bootout(&label);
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
