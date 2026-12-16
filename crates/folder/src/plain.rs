//! A plain checkout as the agent's folder, for a machine with no FUSE.

use std::path::PathBuf;

use landfall_core::{AgentFiles, AgentName, CommitId, Fault, Folder, FolderRun};

use crate::{checkout, fault, folder_name, no_folder};

/// Folders for the agents on this machine, each a plain checkout of one repository.
pub struct PlainFolders {
    source: String,
    root: PathBuf,
}

impl PlainFolders {
    /// Folders cloned from `source`, each under `root` named for its agent.
    pub fn new(source: impl Into<String>, root: impl Into<PathBuf>) -> Self {
        PlainFolders {
            source: source.into(),
            root: root.into(),
        }
    }

    fn checkout(&self, agent: &AgentName) -> Result<PathBuf, Fault> {
        let folder = self.root.join(folder_name(agent)?);
        if !folder.join(".git").exists() {
            return Err(no_folder(agent));
        }
        Ok(folder)
    }
}

impl AgentFiles for PlainFolders {
    fn give(&self, agent: &AgentName, at: &CommitId) -> Result<Folder, Fault> {
        let folder = self.root.join(folder_name(agent)?);
        if folder.exists() {
            std::fs::remove_dir_all(&folder)
                .map_err(|e| fault("could not clear the old folder", &folder, e))?;
        }
        checkout::clone_at(&self.source, &folder, at)?;
        Ok(Folder(folder.to_string_lossy().into_owned()))
    }

    fn handed_in(&self, agent: &AgentName) -> Result<CommitId, Fault> {
        checkout::head(&self.checkout(agent)?)
    }

    fn content(&self, agent: &AgentName, path: &str) -> Result<Option<String>, Fault> {
        checkout::content(&self.checkout(agent)?, path)
    }

    fn read(&self, agent: &AgentName, path: &str) -> Result<Option<Vec<u8>>, Fault> {
        checkout::read(&self.checkout(agent)?, path)
    }

    fn run(&self, _agent: &AgentName, _command: &mut std::process::Command) -> Result<FolderRun, Fault> {
        // Nothing here can see what a command reads, so the agent picks and runs its own tests (ADR-0038).
        Err(Fault(
            "Landfall runs no check on a Mac: run the tests your change can affect yourself, then landfall done.".into(),
        ))
    }
}
