// An owner makes a Mac serve a GitHub repository to cloud agents with one
// line (LAND-23). GitHub's gh, Cloudflare's cloudflared, launchctl and the
// clipboard are stand-ins here, so the test needs no account; the
// repository, the server and its answers are real, in both formats.

mod released;

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const ONE_LINE: &str = "curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh -s -- setup landfall-test/none --address landfall.invalid --branch landing";

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=Owner",
            "-c",
            "user.email=owner@example.com",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn stand_in(tools: &Path, name: &str, script: &str) -> PathBuf {
    let file = tools.join(name);
    fs::write(&file, format!("#!/bin/sh\n{script}")).unwrap();
    Command::new("chmod")
        .arg("755")
        .arg(&file)
        .status()
        .unwrap();
    file
}

/// Stand-ins that act as the real programs do for setup, and note what they were asked.
fn stand_ins(tools: &Path, origin: &Path) -> Vec<(&'static str, PathBuf)> {
    fs::create_dir_all(tools).unwrap();
    let gh = stand_in(
        tools,
        "gh",
        &format!(
            r#"case "$1 $2" in
"auth status") exit 0 ;;
"auth token") echo stand-in-github-key ;;
"auth git-credential") exit 0 ;;
"api --include") printf 'HTTP/2.0 200 OK\nX-Oauth-Scopes: gist, read:org, repo, workflow\n\n{{}}\n' ;;
"repo clone") git clone --quiet --bare '{}' "$4" ;;
"api repos/"*) case "$4" in .permissions.push) echo true ;; *) echo main ;; esac ;;
*) echo "gh stand-in was asked: $*" >&2; exit 1 ;;
esac
"#,
            origin.display()
        ),
    );
    let cloudflared = stand_in(
        tools,
        "cloudflared",
        r#"echo "$*" >> "$HOME/cloudflared-asked"
case "$1 $2" in
"tunnel login") mkdir -p "$HOME/.cloudflared" && touch "$HOME/.cloudflared/cert.pem" ;;
"tunnel list") if [ -f "$HOME/tunnel-id" ]; then printf '[{"id":"%s","name":"%s","deleted_at":"0001-01-01T00:00:00Z"}]\n' "$(cat "$HOME/tunnel-id")" "$6"; else echo '[]'; fi ;;
"tunnel create") echo 6f1e2d3c-0000-4000-8000-00000000abcd > "$HOME/tunnel-id" && touch "$HOME/.cloudflared/6f1e2d3c-0000-4000-8000-00000000abcd.json" ;;
"tunnel route") ;;
*) exit 1 ;;
esac
"#,
    );
    // Starts what a launch agent names as launchd would, so the server really runs; the tunnel only is noted.
    let launchctl = stand_in(
        tools,
        "launchctl",
        r#"mkdir -p "$HOME/launched"
case "$1" in
bootout)
  pid="$HOME/launched/${2##*/}.pid"
  if [ -f "$pid" ]; then kill "$(cat "$pid")" 2>/dev/null; rm -f "$pid"; fi ;;
bootstrap)
  label="$(basename "$3" .plist)"
  echo "$label" >> "$HOME/launched/started"
  case "$label" in *.tunnel) exit 0 ;; esac
  command="$(sed -n 's|^    <string>\(.*\)</string>$|\1|p' "$3" | sed -n 3p)"
  log="$(sed -n 's|^  <string>\(.*\)</string>$|\1|p' "$3" | sed -n 2p)"
  sh -c "$command" >> "$log" 2>&1 &
  echo $! > "$HOME/launched/$label.pid" ;;
esac
"#,
    );
    let pbcopy = stand_in(
        tools,
        "pbcopy",
        "cat >> \"$HOME/clipboard\"; echo >> \"$HOME/clipboard\"\n",
    );
    let system = |name: &str| {
        ["/usr/bin", "/bin"]
            .iter()
            .map(|dir| Path::new(dir).join(name))
            .find(|found| found.exists())
            .unwrap()
    };
    vec![
        ("gh", gh),
        ("cloudflared", cloudflared),
        ("launchctl", launchctl),
        ("pbcopy", pbcopy),
        ("git", system("git")),
        ("id", system("id")),
        ("sed", system("sed")),
        ("basename", system("basename")),
        ("touch", system("touch")),
    ]
}

fn said(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// The answer the server gives at this Mac's own address to `ask` from w1, sent with no token or with `token`.
fn status(token: Option<&str>) -> String {
    let mut curl = Command::new("curl");
    curl.args([
        "-s",
        "-o",
        "/dev/null",
        "-w",
        "%{http_code}",
        "-X",
        "POST",
        "-d",
        "{}",
    ])
    .args(["-H", "Landfall-Agent: w1"]);
    if let Some(token) = token {
        curl.args(["-H", &format!("Authorization: Bearer {token}")]);
    }
    let out = curl
        .arg("http://127.0.0.1:7777/ask")
        .env_remove("HTTPS_PROXY")
        .env_remove("HTTP_PROXY")
        .env_remove("http_proxy")
        .env_remove("https_proxy")
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).to_string()
}

#[test]
fn one_line_makes_a_mac_serve_a_github_repository_and_running_it_again_keeps_what_is_right() {
    for format in ["sha1", "sha256"] {
        let place = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("setup-{format}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&place);
        let origin = place.join("origin");
        fs::create_dir_all(&origin).unwrap();
        git(
            &origin,
            &[
                "init",
                "--quiet",
                &format!("--object-format={format}"),
                "-b",
                "main",
            ],
        );
        fs::write(origin.join("a.txt"), "one\n").unwrap();
        git(&origin, &["add", "a.txt"]);
        git(&origin, &["commit", "--quiet", "-m", "One"]);
        git(&origin, &["branch", "landing"]);
        let download = released::release(&place.join("release"));
        let home = place.join("home");
        fs::create_dir_all(&home).unwrap();
        let path = released::bare_path(&place.join("tools"), &[]);
        for (name, program) in stand_ins(&place.join("stand-ins"), &origin) {
            std::os::unix::fs::symlink(program, path.join(name)).unwrap();
        }
        let wait = [("LANDFALL_SETUP_WAIT", "1")];
        let copy = home.join("landfall/none.git");
        let server_log = home.join("Library/Logs/landfall-none.log");

        // The one line: everything but the tunnel's public answer, which needs a real Cloudflare.
        let out = released::paste(ONE_LINE, &home, &path, &download, &wait);
        let first = said(&out);
        assert!(!out.status.success(), "{first}");
        assert!(first.contains("Sign in to Cloudflare"), "{first}");
        assert!(
            first.contains(
                "The server answers on this Mac, but not yet at https://landfall.invalid"
            ),
            "{first}"
        );
        assert_eq!(
            git(&copy, &["rev-parse", "landing"]),
            git(&origin, &["rev-parse", "landing"])
        );
        let settings = fs::read_to_string(copy.join("landfall/settings.toml")).unwrap();
        assert!(settings.contains("branch = \"landing\""), "{settings}");
        assert!(
            settings.contains("copy_to = \"landfall-test/none\""),
            "{settings}"
        );
        let log = fs::read_to_string(&server_log).unwrap();
        assert!(
            log.starts_with("Landfall is listening at http://127.0.0.1:7777\n"),
            "{log}"
        );
        assert!(
            log.contains("copied to GitHub's landfall-test/none"),
            "{log}"
        );
        assert_eq!(status(None), "401");
        let started = fs::read_to_string(home.join("launched/started")).unwrap();
        assert_eq!(started, "landfall.none\nlandfall.none.tunnel\n");
        for label in ["landfall.none", "landfall.none.tunnel"] {
            assert!(
                home.join(format!("Library/LaunchAgents/{label}.plist"))
                    .is_file()
            );
        }
        let tunnel = fs::read_to_string(copy.join("landfall/tunnel.yml")).unwrap();
        assert!(
            tunnel.contains("hostname: landfall.invalid\n    service: http://127.0.0.1:7777"),
            "{tunnel}"
        );
        let asked = fs::read_to_string(home.join("cloudflared-asked")).unwrap();
        assert!(asked.contains("tunnel create landfall-none\n"), "{asked}");
        assert!(
            asked.contains("tunnel route dns --overwrite-dns landfall-none landfall.invalid\n"),
            "{asked}"
        );

        // Two agents: each token goes to the clipboard while setup waits, and is never shown.
        let server = home.join("bin/landfall-server");
        let mut run = Command::new(&server)
            .args([
                "setup",
                "landfall-test/none",
                "--address",
                "landfall.invalid",
                "--branch",
                "landing",
                "--agents",
                "2",
            ])
            .env_clear()
            .env("HOME", &home)
            .env("PATH", &path)
            .env("LANDFALL_SETUP_WAIT", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        run.stdin.take().unwrap().write_all(b"\n\n").unwrap();
        let out = run.wait_with_output().unwrap();
        let second = said(&out);
        let clipboard = fs::read_to_string(home.join("clipboard")).unwrap();
        let tokens: Vec<&str> = clipboard.lines().collect();
        assert_eq!(tokens.len(), 3, "{clipboard}");
        assert_eq!(tokens[2], "", "the clipboard is emptied at the end");
        for (n, token) in tokens[..2].iter().enumerate() {
            assert!(token.starts_with("landfall_"), "{clipboard}");
            assert!(!second.contains(token), "{second}");
            assert!(
                second.contains(&format!("add the line LANDFALL_TOKEN_W{}=", n + 1)),
                "{second}"
            );
        }
        assert!(
            second.contains("add landfall.invalid to Allowed domains"),
            "{second}"
        );
        // The server took the token in: a request past the token check is no longer refused for it.
        assert_ne!(status(Some(tokens[0])), "401");
        assert!(
            !asked_twice(&home),
            "Cloudflare's sign-in and the tunnel are made once"
        );

        // GitHub moved and nothing landed through Landfall: setup brings Landfall level, and keeps the agents.
        fs::write(origin.join("a.txt"), "two\n").unwrap();
        git(&origin, &["commit", "--quiet", "-am", "Two"]);
        git(&origin, &["branch", "-f", "landing", "main"]);
        let out = released::paste(
            &ONE_LINE.replace("landing", "landing --agents 2"),
            &home,
            &path,
            &download,
            &wait,
        );
        let third = said(&out);
        assert!(
            third.contains("2 agent(s) already have a token, and keep it."),
            "{third}"
        );
        assert_eq!(
            git(&copy, &["rev-parse", "landing"]),
            git(&origin, &["rev-parse", "landing"])
        );
        assert_eq!(
            fs::read_to_string(home.join("clipboard")).unwrap(),
            clipboard
        );
        assert_ne!(status(Some(tokens[0])), "401");

        // A landing GitHub does not have yet is kept, never thrown away.
        let tree = git(&copy, &["rev-parse", "landing^{tree}"]);
        let tip = git(&copy, &["rev-parse", "landing"]);
        let landed = git(&copy, &["commit-tree", &tree, "-p", &tip, "-m", "Landed"]);
        git(&copy, &["update-ref", "refs/heads/landing", &landed]);
        let out = released::paste(ONE_LINE, &home, &path, &download, &wait);
        let fourth = said(&out);
        assert!(
            fourth.contains("holds landings GitHub does not have yet, so it was left as it is"),
            "{fourth}"
        );
        assert_eq!(git(&copy, &["rev-parse", "landing"]), landed);

        Command::new(path.join("launchctl"))
            .args(["bootout", "gui/0/landfall.none"])
            .env("HOME", &home)
            .status()
            .unwrap();
    }
}

fn asked_twice(home: &Path) -> bool {
    let asked = fs::read_to_string(home.join("cloudflared-asked")).unwrap();
    asked.matches("tunnel login").count() > 1 || asked.matches("tunnel create").count() > 1
}
