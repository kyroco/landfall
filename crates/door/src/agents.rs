//! Who the agents are. Each agent has a name and its own token, kept in one
//! file in the server's data folder as the name and the token's SHA-256 hash.
//! This module is the only way in and out of that file: the server asks it
//! whose a token is, and the owner's commands add and take away agents through it.

use std::io::Read;
use std::path::{Path, PathBuf};

use landfall_core::{AgentName, Fault};
use sha2::{Digest, Sha256};

/// The file's name in the server's data folder.
pub const FILE: &str = "agents";

/// Adding and taking away rewrite the file, so two at once must not interleave,
/// even from two owner commands run side by side, so the lock is a file's.
fn writing(data: &Path) -> Result<std::fs::File, Fault> {
    std::fs::create_dir_all(data)
        .map_err(|e| Fault(format!("could not make the data folder: {e}")))?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(data.join(format!("{FILE}.lock")))
        .map_err(|e| Fault(format!("could not open the agents file's lock: {e}")))?;
    lock.lock()
        .map_err(|e| Fault(format!("could not lock the agents file: {e}")))?;
    Ok(lock)
}

/// Adds an agent named `name` to the server whose data folder is `data`, and
/// hands back its new token, which is shown this once and kept nowhere in plain form.
pub fn add(data: &Path, name: &str) -> Result<String, Fault> {
    let _writing = writing(data)?;
    if !fits(name) {
        return Err(Fault(format!(
            "{name:?} cannot be an agent's name; use letters, digits, - and _, starting with a letter or digit"
        )));
    }
    let mut lines = read(data)?;
    if lines.iter().any(|(held, _)| held == name) {
        return Err(Fault(format!(
            "an agent named {name} already has a token; take it away first to give it a new one"
        )));
    }
    let token = format!("landfall_{}", hex(&random()?));
    lines.push((name.to_string(), hash(&token)));
    write(data, &lines)?;
    Ok(token)
}

/// The names of the agents that have a token, so setup can keep each one it finds.
pub fn names(data: &Path) -> Result<Vec<String>, Fault> {
    Ok(read(data)?.into_iter().map(|(name, _)| name).collect())
}

/// Takes away the token of the agent named `name`, so its requests are
/// refused from now on, and says whether there was such an agent.
pub fn take_away(data: &Path, name: &str) -> Result<bool, Fault> {
    let _writing = writing(data)?;
    let mut lines = read(data)?;
    let before = lines.len();
    lines.retain(|(held, _)| held != name);
    if lines.len() == before {
        return Ok(false);
    }
    write(data, &lines)?;
    Ok(true)
}

/// The agent whose token `token` is, or `None` when no agent has it. The file
/// is read on every call, so a token taken away is refused at once.
pub fn whose(data: &Path, token: &str) -> Result<Option<AgentName>, Fault> {
    let hashed = hash(token);
    Ok(read(data)?
        .into_iter()
        .find(|(_, held)| *held == hashed)
        .map(|(name, _)| AgentName(name)))
}

fn fits(name: &str) -> bool {
    name.chars()
        .next()
        .is_some_and(|first| first.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn path(data: &Path) -> PathBuf {
    data.join(FILE)
}

fn read(data: &Path) -> Result<Vec<(String, String)>, Fault> {
    let text = match std::fs::read_to_string(path(data)) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(Fault(format!("could not read the agents file: {e}"))),
    };
    Ok(text
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(name, hashed)| (name.to_string(), hashed.to_string()))
        .collect())
}

fn write(data: &Path, lines: &[(String, String)]) -> Result<(), Fault> {
    let text: String = lines
        .iter()
        .map(|(name, hashed)| format!("{name} {hashed}\n"))
        .collect();
    std::fs::create_dir_all(data)
        .map_err(|e| Fault(format!("could not make the data folder: {e}")))?;
    // Written beside and moved over, so a reader never sees half a file.
    let fresh = data.join(format!("{FILE}.new"));
    std::fs::write(&fresh, text)
        .and_then(|()| std::fs::rename(&fresh, path(data)))
        .map_err(|e| Fault(format!("could not write the agents file: {e}")))
}

fn hash(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn random() -> Result<[u8; 32], Fault> {
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(&mut bytes))
        .map_err(|e| Fault(format!("could not make a random token: {e}")))?;
    Ok(bytes)
}
