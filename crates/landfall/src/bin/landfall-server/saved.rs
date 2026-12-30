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
    /// Whether the branch is only the one the setup of an older Landfall names, which the owner may not have chosen, and the remote could not be asked yet.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub branch_from_setup: bool,
    pub remote: Option<String>,
    pub check_github_every: Option<String>,
    pub agent_limit: Option<String>,
    pub ssh_key: Option<String>,
    pub data: Option<String>,
    pub agents_run_tests_without_sandbox: bool,
    /// The commands the fixing agent may run beside the tests and checks.
    pub fixing_agent_may_run: Vec<String>,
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

/// The file in a data folder that names the repository whose work the data is.
const OF: &str = "repository";

/// Where in the data folder `data` the server keeps what is of the repository that `names` names: in the folder itself for the first one it served, and in a folder of its own for each other one, so no landing and no red of one goes out to another. `named` names the repository at an address git fetched from.
pub(crate) fn data_of(
    data: PathBuf,
    names: &[String],
    named: &dyn Fn(&str) -> Vec<String>,
) -> PathBuf {
    let ours = match std::fs::read_to_string(data.join(OF)) {
        Ok(first) => names.contains(&first),
        Err(_) if !data.join("repo.git").exists() => true,
        // Kept by a Landfall that did not write it down, so git's own note of the last fetch says it. Data that does not say is nobody's.
        Err(_) => ["repo.git", "remote.git"]
            .iter()
            .find_map(|copy| fetched_from(&data.join(copy)))
            .is_some_and(|from| {
                let from = named(&from);
                // Git leaves .git off the address there, which only the name of a folder still has.
                names.iter().any(|name| {
                    from.contains(name)
                        || name
                            .strip_suffix(".git")
                            .is_some_and(|name| from.iter().any(|from| from == name))
                })
            }),
    };
    match names.last() {
        Some(name) if !ours => data
            .join("repositories")
            .join(format!("{:016x}", crate::fnv(name.as_bytes()))),
        _ => data,
    }
}

/// The address the bare repository `copy` last fetched from.
fn fetched_from(copy: &Path) -> Option<String> {
    let fetched = std::fs::read_to_string(copy.join("FETCH_HEAD")).ok()?;
    let what = fetched.lines().next()?.rsplit('\t').next()?;
    // A branch or a ref is quoted, and none can hold a quote and a space, so the address is what follows.
    let from = what.rsplit_once("' of ").map_or(what, |(_, from)| from);
    (!from.is_empty()).then(|| from.to_string())
}

/// Writes down in `data` that what it holds is of the repository that `names` names.
pub(crate) fn holds(data: &Path, names: &[String]) -> Result<(), String> {
    let at = data.join(OF);
    let Some(name) = names.last().filter(|_| !at.exists()) else {
        return Ok(());
    };
    std::fs::write(&at, name).map_err(|e| {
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
            branch_from_setup: false,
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
            fixing_agent_may_run: args
                .windows(2)
                .filter(|pair| pair[0] == landfall_merge::FIXING_AGENT_MAY_RUN)
                .map(|pair| pair[1].clone())
                .collect(),
        }
    }

    /// These options, and those of `saved` that these leave out.
    pub fn over(self, saved: Self) -> Self {
        Options {
            branch_from_setup: self.branch.is_none() && saved.branch_from_setup,
            branch: self.branch.or(saved.branch),
            remote: self.remote.or(saved.remote),
            check_github_every: self.check_github_every.or(saved.check_github_every),
            agent_limit: self.agent_limit.or(saved.agent_limit),
            ssh_key: self.ssh_key.or(saved.ssh_key),
            data: self.data.or(saved.data),
            agents_run_tests_without_sandbox: self.agents_run_tests_without_sandbox
                || saved.agents_run_tests_without_sandbox,
            // The commands typed are the whole list, so one left out is taken back.
            fixing_agent_may_run: if self.fixing_agent_may_run.is_empty() {
                saved.fixing_agent_may_run
            } else {
                self.fixing_agent_may_run
            },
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

#[cfg(test)]
mod tests {
    use super::{data_of, holds};
    use std::path::Path;

    #[pluck_rust::checks(super::data_of)]
    #[test]
    fn land_158_s2_data_is_used_only_for_the_repository_it_is_of() {
        let named = |url: &str| vec![crate::repository(url, Path::new("/"))];
        let data = std::env::temp_dir().join(format!("landfall-data-of-{}", std::process::id()));
        let copy = data.join("repo.git");
        let kept = |url: &str| data_of(data.clone(), &named(url), &named) == data;
        let ours = "https://github.com/kyroco/landfall.git";
        // Nothing is kept yet.
        assert!(kept(ours));
        std::fs::create_dir_all(&copy).unwrap();
        // An older Landfall kept something, and nothing says of what.
        assert!(!kept(ours));
        // What git writes down leaves out .git and who signs in.
        for (fetched, url) in [
            ("branch 'main' of https://github.com/kyroco/landfall", ours),
            (
                "branch 'main' of github.com:kyroco/landfall",
                "git@github.com:kyroco/landfall.git",
            ),
            ("branch 'main' of github.com:kyroco/landfall", ours),
            ("https://github.com/kyroco/landfall", ours),
            ("branch 'main' of /srv/landfall", "/srv/landfall.git"),
        ] {
            std::fs::write(copy.join("FETCH_HEAD"), format!("1234\t\t{fetched}\n")).unwrap();
            assert!(kept(url), "{fetched} {url}");
            assert!(!kept("https://github.com/kyroco/public.git"), "{fetched}");
        }
        // Once it is written down, that alone counts.
        holds(&data, &named(ours)).unwrap();
        assert!(kept("ssh://git@github.com/kyroco/landfall"));
        assert!(!kept("/srv/landfall.git"));
        std::fs::remove_dir_all(&data).unwrap();
    }
}
