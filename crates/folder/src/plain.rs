//! A plain checkout as the agent's folder, for a machine with no FUSE.

use std::path::PathBuf;

use landfall_core::{AgentFiles, AgentName, CommitId, Fault, Folder};

use crate::{checkout, fault, folder_name, no_folder};

/// Folders for the agents on this machine, each a plain checkout of one repository.
pub struct PlainFolders {
    source: String,
    root: PathBuf,
    origin: Option<String>,
    branch: Option<String>,
}

impl PlainFolders {
    /// Folders cloned from `source`, each under `root` named for its agent.
    pub fn new(source: impl Into<String>, root: impl Into<PathBuf>) -> Self {
        PlainFolders {
            source: source.into(),
            root: root.into(),
            origin: None,
            branch: None,
        }
    }

    /// Points each folder's origin at `url` once cloned, so the repository's own scripts fetch from the real remote and not from `source`, which holds only the shared branch.
    pub fn with_origin(mut self, url: impl Into<String>) -> Self {
        self.origin = Some(url.into());
        self
    }

    /// Puts each folder's work on `branch`, the agent's own branch, once cloned.
    pub fn with_branch(mut self, branch: impl Into<String>) -> Self {
        self.branch = Some(branch.into());
        self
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
        if let Some(branch) = &self.branch {
            checkout::work_on(&folder, branch)?;
        }
        if let Some(url) = &self.origin {
            checkout::set_origin(&folder, url)?;
        }
        Ok(Folder(folder.to_string_lossy().into_owned()))
    }

    fn unsaved(&self, agent: &AgentName) -> Result<Option<(Folder, Vec<String>)>, Fault> {
        let folder = self.root.join(folder_name(agent)?);
        if !folder.join(".git").exists() {
            return Ok(None);
        }
        let paths = checkout::unsaved(&folder)?;
        Ok(Some((Folder(folder.to_string_lossy().into_owned()), paths)))
    }

    fn put_away(&self, agent: &AgentName) -> Result<(), Fault> {
        let folder = self.root.join(folder_name(agent)?);
        if folder.exists() {
            std::fs::remove_dir_all(&folder)
                .map_err(|e| fault("could not take the folder away", &folder, e))?;
        }
        Ok(())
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
}
