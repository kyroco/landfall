//! The lock at Cloudflare's edge in front of the tunnel (LAND-27, ADR-0022):
//! a Cloudflare Access application that lets in only requests carrying the
//! machine key, with no login page, and a tunnel that checks Access let
//! each request through before it reaches the server. The machine key is the
//! only key: Landfall itself checks only that a request names an agent (ADR-0023).

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use landfall_door::server::REFUSED;

use crate::setup::{ask, clipboard, say};

/// The one header the cloud's proxy adds to each request for the address, holding the machine key; Cloudflare reads a key in one header only from this one.
pub(crate) const HEADER: &str = "Authorization";

/// The machine key, kept on this Mac only so setup and start can prove the lock again.
const KEY: &str = "machine-key";

/// What the tunnel needs to check Access let a request through; nothing secret.
const LOCK: &str = "lock.toml";

/// Cloudflare's token page, with the token's name and the two Access rights its documented template keys name already ticked; it has no key for the third.
const TOKENS_PAGE: &str = "https://dash.cloudflare.com/profile/api-tokens?permissionGroupKeys=%5B%7B%22key%22%3A%22access%22%2C%22type%22%3A%22edit%22%7D%2C%7B%22key%22%3A%22access_acct%22%2C%22type%22%3A%22read%22%7D%5D&accountId=%2A&zoneId=all&name=Landfall";

pub(crate) struct Lock {
    /// The first part of the Zero Trust team's domain, as the tunnel's settings name it.
    pub(crate) team: String,
    /// The Access application's audience tag, which the tunnel checks each request for.
    pub(crate) aud: String,
    /// The value of the header, the machine key.
    pub(crate) key: String,
    /// Whether the key was made by this run, so the owner must paste it.
    pub(crate) new: bool,
}

/// Is there while the machine key is on the clipboard and setup waits for the owner to paste it.
const WAITING: &str = "key-waiting";

/// The lock setup made before for `address`, when this Mac still holds it.
pub(crate) fn kept(data: &Path, address: &str) -> Option<Lock> {
    let key = std::fs::read_to_string(data.join(KEY)).ok()?;
    let lock: toml::Table = std::fs::read_to_string(data.join(LOCK))
        .ok()?
        .parse()
        .ok()?;
    if lock.get("address")?.as_str()? != address {
        return None;
    }
    Some(Lock {
        team: lock.get("team")?.as_str()?.to_string(),
        aud: lock.get("aud")?.as_str()?.to_string(),
        key: key.trim().to_string(),
        // A key whose paste was never confirmed is handed over again.
        new: data.join(WAITING).is_file(),
    })
}

/// Whether setup made a tunnel for this data folder but the lock is missing, as on a Mac set up before the lock existed.
pub(crate) fn tunnel_unlocked(data: &Path) -> bool {
    data.join("tunnel.yml").is_file() && !data.join(LOCK).is_file()
}

/// Forgets the lock this Mac holds, so the next setup makes it again.
pub(crate) fn forget(data: &Path) {
    let _ = std::fs::remove_file(data.join(LOCK));
    let _ = std::fs::remove_file(data.join(KEY));
    let _ = std::fs::remove_file(data.join(WAITING));
}

/// Makes or mends the Access application for `address` with one machine key,
/// using an API token the owner copies once and that is never kept.
pub(crate) fn make(address: &str, name: &str, data: &Path, account: &str) -> Result<Lock, String> {
    println!(
        "\nCloudflare must turn away every request to {address} that does not carry your machine key, before it reaches this Mac. \
         Setup sets that up in your Cloudflare account, and needs a Cloudflare API token for it once; the token is not kept.\n\
         The token needs these three boxes ticked:\n    \
         Access: Apps and Policies, Edit\n    \
         Access: Service Tokens, Edit\n    \
         Access: Organizations, Identity Providers, and Groups, Read\n\
         If you already made a token with them, as for an earlier setup, copy that one; it works again, and you can close the page that opens. \
         Otherwise, the page that opens starts a token named Landfall with the first and last box already ticked in its Account policy. \
         Under Policies, in that Account policy, find the group Cloudflare One / Zero Trust and tick Access: Service Tokens, Edit yourself. \
         It needs no other policy and no other box. Then choose Continue to summary, create the token, and copy it."
    );
    let _ = Command::new("open")
        .arg(TOKENS_PAGE)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    ask("Copy the token, as above; the page is https://dash.cloudflare.com/profile/api-tokens.")?;
    let token = pasted()?;
    // The token never stays on the clipboard, where another program could read it.
    clipboard("")?;
    if token.is_empty() || token.contains(char::is_whitespace) {
        return Err(
            "The clipboard did not hold a Cloudflare API token; copy the token, then run setup again."
                .to_string(),
        );
    }
    let api = Api::new(token);

    let organization = api.get(&format!("/accounts/{account}/access/organizations"))
        .map_err(|_| "Your Cloudflare account has no Zero Trust team yet. Open https://one.dash.cloudflare.com once, pick your account, and choose the Free plan; then run setup again.".to_string())?;
    let team = organization["auth_domain"]
        .as_str()
        .and_then(|domain| domain.split('.').next())
        .filter(|team| !team.is_empty())
        .ok_or("Cloudflare did not say your Zero Trust team's domain; run setup again.")?
        .to_string();

    let token_name = format!("landfall-{name}");
    let tokens = api.get(&format!(
        "/accounts/{account}/access/service_tokens?name={token_name}"
    ))?;
    let made = match tokens
        .as_array()
        .into_iter()
        .flatten()
        .find(|token| token["name"] == token_name.as_str())
        .and_then(|token| token["id"].as_str())
    {
        // The old key is not on this Mac, so a new one takes its place and the old stops working.
        Some(id) => api.send(
            "POST",
            &format!("/accounts/{account}/access/service_tokens/{id}/rotate"),
            serde_json::json!({}),
        )?,
        None => api.send(
            "POST",
            &format!("/accounts/{account}/access/service_tokens"),
            serde_json::json!({ "name": token_name, "duration": "forever" }),
        )?,
    };
    let (Some(token_id), Some(client_id), Some(client_secret)) = (
        made["id"].as_str(),
        made["client_id"].as_str(),
        made["client_secret"].as_str(),
    ) else {
        return Err(
            "Cloudflare made the machine key but did not hand it back; run setup again."
                .to_string(),
        );
    };
    let key = serde_json::json!({
        "cf-access-client-id": client_id,
        "cf-access-client-secret": client_secret,
    })
    .to_string();

    let application = serde_json::json!({
        "name": format!("Landfall {name}"),
        "domain": address,
        "type": "self_hosted",
        "app_launcher_visible": false,
        // A request without the key gets a plain refusal, never a login page.
        "service_auth_401_redirect": true,
        "read_service_tokens_from_header": HEADER,
        "policies": [{
            "name": "Landfall machine key",
            "decision": "non_identity",
            "include": [{ "service_token": { "token_id": token_id } }],
        }],
    });
    let apps = api.get(&format!("/accounts/{account}/access/apps?domain={address}"))?;
    let made = match apps
        .as_array()
        .into_iter()
        .flatten()
        .find(|app| app["domain"] == address)
        .and_then(|app| app["id"].as_str())
    {
        Some(id) => api.send(
            "PUT",
            &format!("/accounts/{account}/access/apps/{id}"),
            application,
        )?,
        None => api.send(
            "POST",
            &format!("/accounts/{account}/access/apps"),
            application,
        )?,
    };
    let aud = made["aud"]
        .as_str()
        .ok_or("Cloudflare made the lock but did not say its audience tag; run setup again.")?
        .to_string();

    keep(&data.join(KEY), &key)?;
    keep(
        &data.join(LOCK),
        &format!(
            "# Written by landfall-server setup: the Cloudflare Access lock the tunnel checks.\n\
             address = \"{address}\"\n\
             team = \"{team}\"\n\
             aud = \"{aud}\"\n"
        ),
    )?;
    keep(&data.join(WAITING), "")?;
    say(&format!(
        "Cloudflare now lets through to {address} only requests that carry the machine key."
    ));
    Ok(Lock {
        team,
        aud,
        key,
        new: true,
    })
}

/// Has the owner paste the machine key into the cloud's settings, from the clipboard, never shown.
pub(crate) fn hand_over(address: &str, lock: &Lock, data: &Path) -> Result<(), String> {
    if !lock.new {
        say("The machine key is the same as before; the cloud's settings need no change for it.");
        return Ok(());
    }
    println!(
        "\nEvery cloud agent's requests to {address} must carry the machine key, or Cloudflare turns them away. \
         Setup put the key on your clipboard; it is not shown here. Add it to Claude once, as a network secret, which Claude adds to every request to {address} without any session seeing it:\n  \
         1. In your project in Claude, open Project settings, then Cloud environment, then select the gear beside the environment your agents use.\n  \
         2. In the Edit cloud environment dialog, select the Network secrets row.\n  \
         3. Select Add secret. Leave Secret type as Bearer.\n  \
         4. In Allowed websites, type {address}\n  \
         5. Under Custom headers, leave Header name as {HEADER}. Delete the word Bearer from Prefix, so Prefix is empty. Paste the key into Value.\n  \
         6. Select Add.\n\
         If your Add secret form shows Host, Secret type and Token instead: type {address} in Host, choose Token as Secret type, leave Header as {HEADER}, paste the key into Token, and select Add secret.\n\
         Last, if Environment variables in that dialog holds LANDFALL_TOKEN, or LANDFALL_TOKEN_W1 and the like, delete those lines and select Save changes; Landfall no longer uses them."
    );
    let pasted =
        clipboard(&lock.key).and_then(|()| ask("Add the key as a network secret, as above."));
    let emptied = clipboard("");
    pasted.and(emptied)?;
    let _ = std::fs::remove_file(data.join(WAITING));
    say("The clipboard is empty again.");
    Ok(())
}

/// Whether the edge keeps out a request without the key and lets one with it reach Landfall.
pub(crate) enum Proof {
    Holds,
    /// Landfall answered a request that had no key: the address is open.
    Open,
    /// Nothing reached Landfall with the key yet.
    NotYet,
}

/// Asks `public` without the key and with it, for up to `wait`.
pub(crate) fn prove(public: &str, key: &str, wait: Duration) -> Proof {
    let url = format!("{public}/ask");
    let started = Instant::now();
    loop {
        if landfall_answers(&url, None) {
            return Proof::Open;
        }
        if landfall_answers(&url, Some(key)) {
            return Proof::Holds;
        }
        if started.elapsed() >= wait {
            return Proof::NotYet;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// Whether `url` gives Landfall's own refusal of a request that names no agent, sent with the machine key or without.
pub(crate) fn landfall_answers(url: &str, key: Option<&str>) -> bool {
    let http: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        // A redirect is Cloudflare's, toward a login page, never Landfall's answer.
        .max_redirects(0)
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .into();
    let mut request = http.post(url);
    if let Some(key) = key {
        request = request.header(HEADER, key);
    }
    match request.send(&b"{}"[..]) {
        Ok(mut answer) => {
            answer.status().as_u16() == 401
                && answer
                    .body_mut()
                    .read_to_string()
                    .is_ok_and(|body| body.contains(REFUSED))
        }
        Err(_) => false,
    }
}

/// The text on the clipboard.
fn pasted() -> Result<String, String> {
    let out = Command::new("pbpaste")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            format!("Could not read the clipboard with pbpaste ({e}); run setup again.")
        })?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Writes a file only the owner may read.
fn keep(file: &Path, text: &str) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;
    let kept = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(file)
        .and_then(|mut opened| opened.write_all(text.as_bytes()));
    kept.map_err(|e| {
        format!(
            "Could not write {} ({e}); check who may write there, then run setup again.",
            file.display()
        )
    })
}

/// Cloudflare's API, reached with the owner's token.
struct Api {
    base: String,
    token: String,
    http: ureq::Agent,
}

impl Api {
    fn new(token: String) -> Api {
        Api {
            // Tests point setup at a stand-in for Cloudflare.
            base: std::env::var("LANDFALL_CLOUDFLARE_API")
                .unwrap_or_else(|_| "https://api.cloudflare.com/client/v4".to_string()),
            token,
            http: ureq::Agent::config_builder()
                .http_status_as_error(false)
                .tls_config(
                    ureq::tls::TlsConfig::builder()
                        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                        .build(),
                )
                .timeout_global(Some(Duration::from_secs(30)))
                .build()
                .into(),
        }
    }

    fn get(&self, path: &str) -> Result<serde_json::Value, String> {
        self.answer(
            self.http
                .get(format!("{}{path}", self.base))
                .header("Authorization", format!("Bearer {}", self.token))
                .call(),
            path,
        )
    }

    fn send(
        &self,
        method: &str,
        path: &str,
        body: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let url = format!("{}{path}", self.base);
        let request = match method {
            "PUT" => self.http.put(url),
            _ => self.http.post(url),
        };
        self.answer(
            request
                .header("Authorization", format!("Bearer {}", self.token))
                .header("Content-Type", "application/json")
                .send(body.to_string()),
            path,
        )
    }

    /// The result Cloudflare gave, or a sentence with what it said went wrong; never the token.
    fn answer(
        &self,
        sent: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
        path: &str,
    ) -> Result<serde_json::Value, String> {
        let mut answer = sent.map_err(|e| {
            format!("Could not reach Cloudflare's API ({e}); check this Mac is online, then run setup again.")
        })?;
        let status = answer.status().as_u16();
        let body: serde_json::Value = answer
            .body_mut()
            .read_to_string()
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        if body["success"] == true {
            return Ok(body["result"].clone());
        }
        let said: Vec<String> = body["errors"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|error| error["message"].as_str().map(str::to_string))
            .collect();
        let what = path.split('?').next().unwrap_or(path);
        Err(match status {
            401 | 403 => format!(
                "Cloudflare refused the API token for {what} ({}); make the token again with the three permissions above, then run setup again.",
                said.join("; ")
            ),
            _ => format!(
                "Cloudflare answered {status} for {what} ({}); run setup again.",
                said.join("; ")
            ),
        })
    }
}
