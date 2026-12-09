//! `landfall-server stop` and `landfall-server start`: turn off, and back on,
//! the server and the tunnel that setup made on this Mac (LAND-28).

use std::path::{Path, PathBuf};

use crate::lock;
use crate::setup::{Launch, answers, say, server_log, tunnel_log};

const USAGE: &str = "landfall-server stop [<name>] or landfall-server start [<name>]";

/// The two launch agents setup made for the repository `name`, tunnel first.
fn labels(name: &str) -> [String; 2] {
    [
        format!("landfall.{name}.tunnel"),
        format!("landfall.{name}"),
    ]
}

/// The one repository setup made launch agents for, on or off, or the one asked for.
fn which(args: &[String], launch: &Launch) -> Result<String, String> {
    let mut names: Vec<String> = [
        launch.plist("x").parent().map(Path::to_path_buf),
        launch.off("x").parent().map(Path::to_path_buf),
    ]
    .into_iter()
    .flatten()
    .flat_map(|folder| std::fs::read_dir(folder).into_iter().flatten().flatten())
    .filter_map(|file| {
        let file = file.file_name().to_string_lossy().into_owned();
        let label = file.strip_prefix("landfall.")?.strip_suffix(".plist")?;
        Some(label.strip_suffix(".tunnel").unwrap_or(label).to_string())
    })
    .collect();
    names.sort();
    names.dedup();
    match (args.first(), &names[..]) {
        (Some(asked), _) if names.contains(asked) => Ok(asked.clone()),
        (Some(asked), _) => Err(format!(
            "Setup has not set up Landfall for {asked:?} on this Mac; run the setup line first, or name one it serves: {USAGE}."
        )),
        (None, [one]) => Ok(one.clone()),
        (None, []) => {
            Err("Setup has not set up Landfall on this Mac; run the setup line first.".to_string())
        }
        (None, many) => Err(format!(
            "Landfall serves {} on this Mac; name the one you mean: {USAGE}.",
            many.join(" and ")
        )),
    }
}

fn home() -> Result<PathBuf, String> {
    std::env::var_os("HOME").map(PathBuf::from).ok_or_else(|| {
        "HOME is not set, so Landfall cannot find its launch agents; run it in your own Terminal."
            .to_string()
    })
}

fn moved(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(folder) = to.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    std::fs::rename(from, to).map_err(|e| {
        format!(
            "Could not move {} to {} ({e}); check who may write there, then run the same command again.",
            from.display(),
            to.display()
        )
    })
}

/// Takes the tunnel down first, so no request reaches a server going away, then the server, and keeps both off at login.
pub fn stop(args: &[String]) -> Result<(), String> {
    let launch = Launch::new(&home()?)?;
    let name = which(args, &launch)?;
    for label in labels(&name) {
        launch.stop(&label);
        let on = launch.plist(&label);
        if on.is_file() {
            moved(&on, &launch.off(&label))?;
        }
    }
    say(&format!(
        "Landfall's tunnel and server for {name} are stopped, and stay off when you log in; landfall-server start turns them on again."
    ));
    Ok(())
}

/// Brings the server back, then the tunnel, starts both at each login, and says whether the address answers.
pub fn start(args: &[String]) -> Result<(), String> {
    let home = home()?;
    let launch = Launch::new(&home)?;
    let name = which(args, &launch)?;
    let [tunnel, server] = labels(&name);
    // A tunnel stopped for want of the lock stays off until setup puts the lock back.
    let kept = [launch.plist(&tunnel), launch.off(&tunnel)]
        .iter()
        .find_map(|plist| reached(plist))
        .and_then(|(_, address, data)| lock::kept(&data, &address));
    if kept.is_none() {
        return Err(format!(
            "Landfall for {name} has no lock at Cloudflare's edge; run the setup line again, which adds it and starts Landfall."
        ));
    }
    for label in [&server, &tunnel] {
        let off = launch.off(label);
        if off.is_file() {
            moved(&off, &launch.plist(label))?;
        }
        if !launch.plist(label).is_file() {
            return Err(format!(
                "The launch agent {label} is missing from this Mac; run the setup line again, which makes it."
            ));
        }
    }
    let (listen, address, data) = reached(&launch.plist(&tunnel)).ok_or_else(|| {
        format!(
            "Could not read where the tunnel {tunnel} points; run the setup line again, which writes it."
        )
    })?;
    let log = server_log(&home, &name);
    // An old log would hold an old start's lines, so the check reads only this start's.
    let _ = std::fs::remove_file(&log);
    launch.load(&server)?;
    launch.load(&tunnel)?;
    say(&format!(
        "Landfall's server and tunnel for {name} are started, and start again at each login."
    ));
    let key = lock::kept(&data, &address).map(|kept| kept.key);
    let public = answers(
        &listen,
        &address,
        key.as_deref(),
        &log,
        &tunnel_log(&home, &name),
        &|| {
            launch.shut(&tunnel);
            lock::forget(&data);
        },
    )?;
    println!("Landfall answers at {public}.");
    Ok(())
}

/// The address the server listens at, the public host name, and the data folder, read from the tunnel's settings that setup wrote.
fn reached(plist: &Path) -> Option<(String, String, PathBuf)> {
    let plist = std::fs::read_to_string(plist).ok()?;
    let config = plist
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "<string>--config</string>")
        .nth(1)?
        .strip_prefix("<string>")?
        .strip_suffix("</string>")?
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    let data = Path::new(&config).parent()?.to_path_buf();
    let config = std::fs::read_to_string(config).ok()?;
    let value = |key: &str| {
        config
            .lines()
            .find_map(|line| line.trim().trim_start_matches("- ").strip_prefix(key))
            .map(|value| value.trim().to_string())
    };
    Some((value("service: http://")?, value("hostname:")?, data))
}
