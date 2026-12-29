//! The server's own options as its owner left them (ADR-0075): what was typed
//! at `start` or changed on the screen of `landfall-server config`, kept in one
//! file in the clone's own Landfall folder, so a plain `start` after `stop`
//! comes back the same. It holds the path of an SSH key, never the key.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::flag;

/// Each option the owner chose, as typed. One left out follows the default of the Landfall that runs.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Options {
    pub branch: Option<String>,
    pub remote: Option<String>,
    pub check_github_every: Option<String>,
    pub agent_limit: Option<String>,
    pub ssh_key: Option<String>,
    pub data: Option<String>,
    pub agents_run_tests_without_sandbox: bool,
}

fn file(own: &Path) -> PathBuf {
    own.join("server.json")
}

/// The data folder the server of the clone last ran with, which the options may no longer name: what it left running is written down there.
pub(crate) fn ran_with(own: &Path) -> Option<PathBuf> {
    std::fs::read_to_string(own.join("server.data"))
        .ok()
        .map(PathBuf::from)
}

/// Writes down that the server of the clone runs with `data`.
pub(crate) fn runs_with(own: &Path, data: &Path) -> Result<(), String> {
    let at = own.join("server.data");
    std::fs::create_dir_all(own)
        .and_then(|()| std::fs::write(&at, data.display().to_string()))
        .map_err(|e| {
            format!(
                "Could not write {} ({e}); check who may write there, then start again.",
                at.display()
            )
        })
}

/// The file in a data folder that names the remote the data is of.
const REMOTE: &str = "remote";

/// Where in the data folder `data` the server keeps what is of `remote`: in the folder itself for the first remote it served, and in a folder of its own for each other one, so no landing and no red of one remote goes out to another.
pub(crate) fn data_of(data: PathBuf, remote: &str) -> PathBuf {
    match std::fs::read_to_string(data.join(REMOTE)) {
        Ok(first) if first != remote => data
            .join("remotes")
            .join(format!("{:016x}", crate::fnv(remote.as_bytes()))),
        // Data that names no remote was kept by a Landfall before this one, or is not there yet.
        _ => data,
    }
}

/// Writes down in `data` that what it holds is of `remote`.
pub(crate) fn holds(data: &Path, remote: &str) -> Result<(), String> {
    let at = data.join(REMOTE);
    if at.exists() {
        return Ok(());
    }
    std::fs::write(&at, remote).map_err(|e| {
        format!(
            "Could not write {} ({e}); check who may write there, then start again.",
            at.display()
        )
    })
}

/// Whether two folders are one, though a link or a relative path can spell it two ways.
fn same(one: &Path, other: &Path) -> bool {
    let whole = |at: &Path| std::fs::canonicalize(at).or_else(|_| std::path::absolute(at));
    matches!((whole(one), whole(other)), (Ok(one), Ok(other)) if one == other)
}

impl Options {
    /// The options kept in `own`, the clone's own Landfall folder, or None when no server of this version has started there yet.
    pub fn read(own: &Path) -> Result<Option<Self>, String> {
        let at = file(own);
        let unread = |why: String| {
            format!(
                "Could not read the server's saved settings in {} ({why}); check who may read that file, or remove it and give landfall-server start its options again.",
                at.display()
            )
        };
        match std::fs::read(&at) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|e| unread(e.to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(unread(e.to_string())),
        }
    }

    /// Keeps these options in `own`, whole or not at all, since a server may read them at any moment.
    pub fn keep(&self, own: &Path) -> Result<(), String> {
        let at = file(own);
        let new = at.with_extension("json.new");
        let mut text = serde_json::to_vec_pretty(self).unwrap_or_default();
        text.push(b'\n');
        std::fs::create_dir_all(own)
            .and_then(|()| std::fs::write(&new, text))
            .and_then(|()| std::fs::rename(&new, &at))
            .map_err(|e| {
                format!(
                    "Could not save the server's settings in {} ({e}); check who may write there, then try again.",
                    at.display()
                )
            })
    }

    /// The options typed in `args`, which `flags::checked` has read.
    pub fn typed(args: &[String]) -> Self {
        Options {
            branch: flag(args, "--branch"),
            remote: flag(args, "--remote"),
            check_github_every: flag(args, crate::CHECK_EVERY),
            agent_limit: flag(args, "--agent-limit"),
            ssh_key: flag(args, "--ssh-key"),
            // Kept whole, since a later start may be typed in another folder.
            data: flag(args, "--data").map(|data| {
                std::path::absolute(&data).map_or(data, |whole| whole.display().to_string())
            }),
            agents_run_tests_without_sandbox: args
                .iter()
                .any(|arg| arg == landfall_merge::TESTS_WITHOUT_SANDBOX),
        }
    }

    /// These options, and those of `saved` that these leave out.
    pub fn over(self, saved: Self) -> Self {
        Options {
            branch: self.branch.or(saved.branch),
            remote: self.remote.or(saved.remote),
            check_github_every: self.check_github_every.or(saved.check_github_every),
            agent_limit: self.agent_limit.or(saved.agent_limit),
            ssh_key: self.ssh_key.or(saved.ssh_key),
            data: self.data.or(saved.data),
            agents_run_tests_without_sandbox: self.agents_run_tests_without_sandbox
                || saved.agents_run_tests_without_sandbox,
        }
    }

    /// These options with the clone's own folder `own` and the usual remote left out when they are named, so a clone that is moved keeps no path to its old place.
    pub fn plain(mut self, own: &Path) -> Self {
        self.data = self.data.filter(|data| !same(Path::new(data), own));
        self.remote = self.remote.filter(|remote| remote != crate::ORIGIN);
        self
    }

    pub fn remote(&self) -> &str {
        self.remote.as_deref().unwrap_or(crate::ORIGIN)
    }
}
