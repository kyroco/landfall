//! The server's one token. Every agent sends it with a name of its own, so
//! adding an agent costs the owner nothing (ADR-0020). It is kept in one file
//! in the server's data folder as the token's SHA-256 hash. This module is the
//! only way in and out of that file: the server asks it whether a token is the
//! server's, and the owner's commands make a new one through it.

use std::io::Read;
use std::path::Path;

use landfall_core::Fault;
use sha2::{Digest, Sha256};

/// The file's name in the server's data folder.
pub const FILE: &str = "token";

/// Where Landfall 0.1.2 and before kept a token per agent; a new token makes it unused.
const PER_AGENT: &str = "agents";

/// Makes the server's token, in place of any token it had, so the old one is
/// refused from the next request on. It hands the token back, shown this once
/// and kept nowhere in plain form. Says too whether tokens per agent from
/// before were put away.
pub fn make(data: &Path) -> Result<(String, bool), Fault> {
    std::fs::create_dir_all(data)
        .map_err(|e| Fault(format!("could not make the data folder: {e}")))?;
    let token = format!("landfall_{}", hex(&random()?));
    // Written beside and moved over, so a reader never sees half a file.
    let fresh = data.join(format!("{FILE}.new"));
    std::fs::write(&fresh, format!("{}\n", hash(&token)))
        .and_then(|()| std::fs::rename(&fresh, data.join(FILE)))
        .map_err(|e| Fault(format!("could not write the token file: {e}")))?;
    let old = data.join(PER_AGENT);
    let put_away = old.is_file() && std::fs::remove_file(&old).is_ok();
    let _ = std::fs::remove_file(data.join(format!("{PER_AGENT}.lock")));
    Ok((token, put_away))
}

/// Where new-token leaves the token for the owner, as the line the cloud's settings take.
pub const HANDED: &str = "token-line";

/// Leaves `token` for the owner in a file only they may read, never on
/// screen, and hands back where it is.
pub fn hand_out(data: &Path, token: &str) -> Result<std::path::PathBuf, Fault> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let file = data.join(HANDED);
    // Made anew, so an older file with wider rights is never reused.
    let _ = std::fs::remove_file(&file);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&file)
        .and_then(|mut opened| opened.write_all(format!("LANDFALL_TOKEN={token}\n").as_bytes()))
        .map_err(|e| Fault(format!("could not write the token for the owner: {e}")))?;
    Ok(file)
}

/// Whether the server has a token yet.
pub fn exists(data: &Path) -> bool {
    data.join(FILE).is_file()
}

/// Whether `token` is the server's. The file is read on every call, so a
/// token made anew refuses the old one at once.
pub fn accepts(data: &Path, token: &str) -> Result<bool, Fault> {
    match std::fs::read_to_string(data.join(FILE)) {
        Ok(held) => Ok(held.trim() == hash(token)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(Fault(format!("could not read the token file: {e}"))),
    }
}

/// Whether `name` can be an agent's name: letters, digits, - and _, starting with a letter or digit.
pub fn fits(name: &str) -> bool {
    name.chars()
        .next()
        .is_some_and(|first| first.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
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
