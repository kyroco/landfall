//! Landfall's GitHub part. It fills the core's `CopyOut` point by pushing the
//! shared branch's newest landed commit to one branch on GitHub, over HTTPS,
//! the way `git push` does. It only ever moves that branch forward, and leaves
//! it alone when someone put commits there that Landfall does not hold.

use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use base64::Engine;
use landfall_core::{CommitId, CopyOut, CopyState, Fault, GitWork};
use ureq::tls::{RootCerts, TlsConfig};

/// The machine setting that holds the key GitHub accepts for the push. It is
/// kept on the machine, not in the repository's settings, because it is a secret.
pub const TOKEN_SETTING: &str = "LANDFALL_GITHUB_TOKEN";

/// Where to copy to: a GitHub repository, as `owner/name` or a full address, and a branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub repository: String,
    pub branch: String,
}

/// The copy out to GitHub. A copy that fails is tried again every `retry_every`.
pub struct GitHub {
    copier: Arc<Copier>,
}

struct Copier {
    git: Arc<dyn GitWork>,
    remote: Remote,
    /// GitHub's branch as last seen, or `None` before GitHub has answered once.
    seen: Mutex<Option<CommitId>>,
    /// Only one copy talks to GitHub at a time, so two never race each other there.
    copying: Mutex<()>,
}

impl GitHub {
    /// Starts copying the shared branch of `git` to the branch `settings` names,
    /// with the key in the machine setting `LANDFALL_GITHUB_TOKEN` when there is one.
    pub fn start(git: Arc<dyn GitWork>, settings: Settings, retry_every: Duration) -> Self {
        let token = std::env::var(TOKEN_SETTING)
            .ok()
            .filter(|token| !token.is_empty());
        let copier = Arc::new(Copier {
            git,
            remote: Remote::new(settings, token),
            seen: Mutex::new(None),
            copying: Mutex::new(()),
        });
        let weak = Arc::downgrade(&copier);
        std::thread::spawn(move || catch_up_until_dropped(weak, retry_every));
        GitHub { copier }
    }
}

/// Brings GitHub up to the shared branch now, then again every `retry_every`,
/// until the copy out is dropped.
fn catch_up_until_dropped(copier: Weak<Copier>, retry_every: Duration) {
    while let Some(copier) = copier.upgrade() {
        // A failure here is shown by "what is the state" and tried again on the next round.
        let _ = copier.catch_up();
        drop(copier);
        std::thread::sleep(retry_every);
    }
}

impl CopyOut for GitHub {
    fn copy(&self, _landed: &CommitId) -> Result<(), Fault> {
        // The newest landing is copied, not `landed`, so a late copy never moves GitHub backward.
        self.copier.catch_up()
    }

    fn state(&self, shared: &CommitId) -> Result<CopyState, Fault> {
        let Some(theirs) = lock(&self.copier.seen).clone() else {
            return Ok(CopyState::NotReached);
        };
        if theirs == *shared {
            return Ok(CopyState::UpToDate);
        }
        Ok(match self.copier.git.landings_between(&theirs, shared)? {
            Some(landings) => CopyState::Behind(landings),
            None => CopyState::HasOtherCommits,
        })
    }
}

impl Copier {
    fn catch_up(&self) -> Result<(), Fault> {
        let _one_at_a_time = lock(&self.copying);
        let ours = self.git.tip()?;
        if lock(&self.seen).as_ref() == Some(&ours) {
            return Ok(());
        }
        let theirs = self.remote.tip()?;
        *lock(&self.seen) = Some(theirs.clone());
        if theirs == ours {
            return Ok(());
        }
        if self.git.landings_between(&theirs, &ours)?.is_none() {
            return Err(Fault(
                "GitHub's branch holds commits Landfall does not, so it is left alone".to_string(),
            ));
        }
        let pack = self.git.pack(&ours, &theirs)?;
        self.remote.push(&theirs, &ours, pack)?;
        *lock(&self.seen) = Some(ours);
        Ok(())
    }
}

/// One branch of one repository on GitHub, reached the way `git push` reaches it.
struct Remote {
    url: String,
    branch: String,
    /// The value of the Authorization header, sent only over HTTPS.
    authorization: Option<String>,
    http: ureq::Agent,
}

impl Remote {
    fn new(settings: Settings, token: Option<String>) -> Self {
        let url = if settings.repository.contains("://") {
            settings.repository.trim_end_matches('/').to_string()
        } else {
            format!("https://github.com/{}.git", settings.repository)
        };
        // A key sent over plain HTTP could be read on the way, so it goes only over HTTPS.
        let authorization = token.filter(|_| url.starts_with("https://")).map(|token| {
            let pair = format!("x-access-token:{token}");
            format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(pair)
            )
        });
        let http = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(60)))
            .tls_config(
                TlsConfig::builder()
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            )
            .build()
            .into();
        Remote {
            url,
            branch: format!("refs/heads/{}", settings.branch),
            authorization,
            http,
        }
    }

    /// The commit GitHub's branch points at now.
    fn tip(&self) -> Result<CommitId, Fault> {
        let mut request = self
            .http
            .get(format!("{}/info/refs?service=git-receive-pack", self.url));
        if let Some(authorization) = &self.authorization {
            request = request.header("Authorization", authorization);
        }
        let body = answer(request.call())?;
        for line in lines(&body)? {
            // The first line carries the server's abilities after a zero byte.
            let line = line.split(|byte| *byte == 0).next().unwrap_or_default();
            let line = String::from_utf8_lossy(line);
            if let Some((id, name)) = line.trim_end().split_once(' ')
                && name == self.branch
            {
                return Ok(CommitId(id.to_string()));
            }
        }
        Err(Fault(format!(
            "GitHub has no branch {} to copy to",
            self.branch
        )))
    }

    /// Moves GitHub's branch from `from` to `to`, sending the commits it lacks,
    /// only if the branch still points at `from`.
    fn push(&self, from: &CommitId, to: &CommitId, pack: Vec<u8>) -> Result<(), Fault> {
        let format = if to.0.len() == 64 { "sha256" } else { "sha1" };
        let command = format!(
            "{} {} {}\0report-status object-format={format}\n",
            from.0, to.0, self.branch
        );
        let mut body = packet(command.as_bytes());
        body.extend_from_slice(b"0000");
        body.extend(pack);
        let mut request = self
            .http
            .post(format!("{}/git-receive-pack", self.url))
            .header("Content-Type", "application/x-git-receive-pack-request")
            .header("Accept", "application/x-git-receive-pack-result");
        if let Some(authorization) = &self.authorization {
            request = request.header("Authorization", authorization);
        }
        let report = answer(request.send(&body[..]))?;
        let report: Vec<String> = lines(&report)?
            .into_iter()
            .map(|line| String::from_utf8_lossy(line).trim_end().to_string())
            .collect();
        if report.iter().any(|line| line == "unpack ok")
            && report.contains(&format!("ok {}", self.branch))
        {
            return Ok(());
        }
        Err(Fault(format!(
            "GitHub refused the copy: {}",
            report.join("; ")
        )))
    }
}

/// The body of a successful answer, or a fault naming GitHub's status.
fn answer(
    response: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<Vec<u8>, Fault> {
    let mut response =
        response.map_err(|error| Fault(format!("could not reach GitHub: {error}")))?;
    if !response.status().is_success() {
        return Err(Fault(format!("GitHub answered {}", response.status())));
    }
    response
        .body_mut()
        .read_to_vec()
        .map_err(|error| Fault(format!("could not read GitHub's answer: {error}")))
}

/// One line in git's packet form: its length plus four, in four hex digits, then the line.
fn packet(line: &[u8]) -> Vec<u8> {
    let mut out = format!("{:04x}", line.len() + 4).into_bytes();
    out.extend_from_slice(line);
    out
}

/// The lines of a body in git's packet form, skipping the empty markers between parts.
fn lines(mut body: &[u8]) -> Result<Vec<&[u8]>, Fault> {
    let mut out = vec![];
    while !body.is_empty() {
        let length = body
            .get(..4)
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| usize::from_str_radix(hex, 16).ok())
            .ok_or_else(|| Fault("GitHub's answer is not in git's form".to_string()))?;
        if length < 4 {
            body = &body[4..];
            continue;
        }
        let line = body
            .get(4..length)
            .ok_or_else(|| Fault("GitHub's answer is cut short".to_string()))?;
        out.push(line);
        body = &body[length..];
    }
    Ok(out)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // The values kept here stay whole after a panic elsewhere, so keep using them.
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
