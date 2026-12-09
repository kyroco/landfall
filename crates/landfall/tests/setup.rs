// An owner makes a Mac serve a GitHub repository to cloud agents with one
// line (LAND-23). GitHub's gh, Cloudflare's cloudflared, launchctl and the
// clipboard are stand-ins here, so the test needs no account; the
// repository, the server and its answers are real, in both formats.

mod released;

use std::fs;
use std::io::{BufRead, BufReader, Write};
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
"auth status") [ -f "$HOME/gh-signed-in" ] ;;
"auth login") echo "$*" >> "$HOME/gh-asked"; touch "$HOME/gh-signed-in" ;;
"auth refresh") echo "$*" >> "$HOME/gh-asked"; touch "$HOME/gh-workflow" ;;
"auth token") echo stand-in-github-key ;;
"auth git-credential") exit 0 ;;
"api --include") if [ -f "$HOME/gh-workflow" ]; then scopes='repo, workflow'; else scopes='repo'; fi
  printf 'HTTP/2.0 200 OK\nX-Oauth-Scopes: %s\n\n{{}}\n' "$scopes" ;;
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
"tunnel login") if [ -f "$HOME/.cloudflared/cert.pem" ]; then echo "You have an existing certificate at $HOME/.cloudflared/cert.pem which login would overwrite." >&2; exit 1; fi
  mkdir -p "$HOME/.cloudflared" && echo signed-in > "$HOME/.cloudflared/cert.pem" ;;
"tunnel list") if grep -q old-sign-in "$HOME/.cloudflared/cert.pem"; then echo 'REST request failed: unauthorized' >&2; exit 1; fi
  if [ -f "$HOME/tunnel-id" ]; then printf '[{"id":"%s","name":"%s","deleted_at":"0001-01-01T00:00:00Z"}]\n' "$(cat "$HOME/tunnel-id")" "$6"; else echo '[]'; fi ;;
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
  grep -A1 RunAtLoad "$3" | grep -q '<true/>' && grep -A1 KeepAlive "$3" | grep -q '<true/>' || exit 1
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

/// The answer the server at `listen` gives to `ask` from w1, sent with no token or with `token`.
fn status(listen: &str, token: Option<&str>) -> String {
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
        .arg(format!("http://{listen}/ask"))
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
        // A sign-in left from long ago, which Cloudflare no longer accepts.
        fs::create_dir_all(home.join(".cloudflared")).unwrap();
        fs::write(home.join(".cloudflared/cert.pem"), "old-sign-in\n").unwrap();
        let path = released::bare_path(&place.join("tools"), &[]);
        for (name, program) in stand_ins(&place.join("stand-ins"), &origin) {
            std::os::unix::fs::symlink(program, path.join(name)).unwrap();
        }
        let wait = [("LANDFALL_SETUP_WAIT", "1")];
        // A free port of its own, since other tests run servers beside this one.
        let listen = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .to_string();
        let one_line = format!("{ONE_LINE} --listen {listen}");
        let copy = home.join("landfall/none.git");
        let server_log = home.join("Library/Logs/landfall-none.log");

        // The one line: everything but the tunnel's public answer, which needs a real Cloudflare.
        let out = released::paste(&one_line, &home, &path, &download, &wait);
        let first = said(&out);
        assert!(!out.status.success(), "{first}");
        assert!(first.contains("Sign in to Cloudflare"), "{first}");
        assert_eq!(
            fs::read_to_string(home.join(".cloudflared/cert.pem.old")).unwrap(),
            "old-sign-in\n",
            "the old sign-in is kept under another name"
        );
        assert!(first.contains("Sign in to GitHub"), "{first}");
        assert_eq!(
            fs::read_to_string(home.join("gh-asked")).unwrap(),
            "auth login --hostname github.com --web --git-protocol https --scopes workflow\n\
             auth refresh --hostname github.com --scopes workflow\n"
        );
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
            log.starts_with(&format!("Landfall is listening at http://{listen}\n")),
            "{log}"
        );
        assert!(
            log.contains("copied to GitHub's landfall-test/none"),
            "{log}"
        );
        assert_eq!(status(&listen, None), "401");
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
            tunnel.contains(&format!(
                "hostname: landfall.invalid\n    service: http://{listen}"
            )),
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
        let two = || {
            Command::new(&server)
                .args([
                    "setup",
                    "landfall-test/none",
                    "--address",
                    "landfall.invalid",
                    "--branch",
                    "landing",
                    "--agents",
                    "2",
                    "--listen",
                    &listen,
                ])
                .env_clear()
                .env("HOME", &home)
                .env("PATH", &path)
                .env("LANDFALL_SETUP_WAIT", "1")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        };
        // Stopped while it waits for the first paste, the agent is made again on the next run.
        let mut stopped = two();
        let mut shown = BufReader::new(stopped.stdout.take().unwrap()).lines();
        assert!(shown.any(|line| line.unwrap().contains("w1's token is on your clipboard")));
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(
            stopped.try_wait().unwrap().is_none(),
            "setup waits for Return"
        );
        stopped.kill().unwrap();
        stopped.wait().unwrap();
        let unpasted = fs::read_to_string(home.join("clipboard")).unwrap();
        fs::remove_file(home.join("clipboard")).unwrap();
        let mut run = two();
        run.stdin.take().unwrap().write_all(b"\n\n").unwrap();
        let out = run.wait_with_output().unwrap();
        let second = said(&out);
        assert_eq!(status(&listen, Some(unpasted.trim())), "401", "{second}");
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
        assert_ne!(status(&listen, Some(tokens[0])), "401");
        assert!(
            !asked_twice(&home),
            "Cloudflare's sign-in and the tunnel are made once"
        );

        // GitHub moved and nothing landed through Landfall: setup brings Landfall level, and keeps the agents.
        fs::write(origin.join("a.txt"), "two\n").unwrap();
        git(&origin, &["commit", "--quiet", "-am", "Two"]);
        git(&origin, &["branch", "-f", "landing", "main"]);
        let out = released::paste(
            &format!("{one_line} --agents 2"),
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
        assert_ne!(status(&listen, Some(tokens[0])), "401");
        // Neither the GitHub key nor a token is ever written to the running server's log.
        let log = fs::read_to_string(&server_log).unwrap();
        assert!(!log.contains("stand-in-github-key"), "{log}");
        for token in clipboard.lines().chain(unpasted.lines()) {
            assert!(token.is_empty() || !log.contains(token), "{log}");
        }

        // GitHub's branch rewritten while nothing landed: setup follows it.
        let first_commit = git(&origin, &["rev-list", "--max-parents=0", "main"]);
        let tree = git(&origin, &["rev-parse", "main^{tree}"]);
        let rewritten = git(
            &origin,
            &["commit-tree", &tree, "-p", &first_commit, "-m", "Rewritten"],
        );
        git(&origin, &["update-ref", "refs/heads/landing", &rewritten]);
        let out = released::paste(&one_line, &home, &path, &download, &wait);
        let forced = said(&out);
        assert!(
            forced.contains("was brought level with GitHub's commit"),
            "{forced}"
        );
        assert_eq!(git(&copy, &["rev-parse", "landing"]), rewritten);

        // GitHub's branch rewound to an older commit on Landfall's own line, with nothing landed: setup follows it too.
        git(
            &origin,
            &["update-ref", "refs/heads/landing", &first_commit],
        );
        let out = released::paste(&one_line, &home, &path, &download, &wait);
        let rewound = said(&out);
        assert!(
            rewound.contains("was brought level with GitHub's commit"),
            "{rewound}"
        );
        assert_eq!(git(&copy, &["rev-parse", "landing"]), first_commit);

        // A landing GitHub does not have yet is kept, never thrown away.
        let tree = git(&copy, &["rev-parse", "landing^{tree}"]);
        let tip = git(&copy, &["rev-parse", "landing"]);
        let landed = git(&copy, &["commit-tree", &tree, "-p", &tip, "-m", "Landed"]);
        git(&copy, &["update-ref", "refs/heads/landing", &landed]);
        let out = released::paste(&one_line, &home, &path, &download, &wait);
        let fourth = said(&out);
        assert!(
            fourth.contains("holds 1 landing(s) GitHub does not have yet"),
            "{fourth}"
        );
        assert_eq!(git(&copy, &["rev-parse", "landing"]), landed);

        // GitHub took a commit Landfall lacks after that landing: setup says so and keeps both.
        let hotfix = git(
            &origin,
            &["commit-tree", &tree, "-p", &first_commit, "-m", "Hotfix"],
        );
        git(&origin, &["update-ref", "refs/heads/landing", &hotfix]);
        let out = released::paste(&one_line, &home, &path, &download, &wait);
        let split = said(&out);
        assert!(!out.status.success(), "{split}");
        assert!(
            split.contains(
                "holds 1 landing(s) GitHub does not have, and GitHub's landing now holds commits Landfall does not"
            ),
            "{split}"
        );
        assert_eq!(git(&copy, &["rev-parse", "landing"]), landed);
        assert_eq!(status(&listen, None), "401", "the server keeps running");

        // Another program on the address: setup says the server did not answer, not that all is well.
        git(
            &copy,
            &["push", "--quiet", "--force", "origin", "landing:landing"],
        );
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let busy = taken.local_addr().unwrap().to_string();
        let out = released::paste(
            &format!("{ONE_LINE} --listen {busy}"),
            &home,
            &path,
            &download,
            &wait,
        );
        let clash = said(&out);
        assert!(!out.status.success(), "{clash}");
        assert!(
            clash.contains("The server did not answer on this Mac"),
            "{clash}"
        );
        let port: u16 = busy.rsplit(':').next().unwrap().parse().unwrap();
        assert!(
            clash.contains(&format!("--listen 127.0.0.1:{}", port + 1)),
            "{clash}"
        );
        assert!(clash.contains("could not listen at"), "{clash}");
        drop(taken);

        // Signed in and given the workflow scope once, setup never asks for either again.
        assert_eq!(
            fs::read_to_string(home.join("gh-asked"))
                .unwrap()
                .lines()
                .count(),
            2
        );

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
