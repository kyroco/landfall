//! Giving an agent its files. The agent gets a folder holding a commit's files,
//! on its own work branch, where it works with git as it always does.
//!
//! On Linux the folder also notes every file a command run through
//! `AgentFiles::run` reads, so a check's result can be kept by what it read
//! (ADR-0004). A Mac has no FUSE of its own, so there the folder is a plain
//! checkout and the agent picks and runs its own tests (ADR-0038).

mod checkout;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod mount;
mod plain;

use std::path::Path;

use landfall_core::{AgentName, Fault};

#[cfg(target_os = "linux")]
pub use linux::LinuxFolders;
pub use plain::PlainFolders;

/// The agent's name as a folder name, refused when it could leave the root.
fn folder_name(agent: &AgentName) -> Result<&str, Fault> {
    let name = agent.0.as_str();
    if name.is_empty() || name.starts_with('.') || name.contains('/') || name.contains('\0') {
        return Err(Fault(format!(
            "the agent name {:?} cannot be a folder name",
            agent.0
        )));
    }
    Ok(name)
}

fn no_folder(agent: &AgentName) -> Fault {
    Fault(format!("{} has no folder", agent.0))
}

fn fault(what: &str, path: &Path, error: impl std::fmt::Display) -> Fault {
    Fault(format!("{what} at {}: {error}", path.display()))
}
