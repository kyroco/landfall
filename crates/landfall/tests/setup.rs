// An owner makes a Mac serve a GitHub repository to cloud agents with one
// line (LAND-23). GitHub's gh, Cloudflare's cloudflared, launchctl and the
// clipboard are stand-ins here, so the test needs no account; the
// repository, the server and its answers are real, in both formats.

mod released;

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const INSTALL: &str =
    "curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh";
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
"tunnel route") case "$6" in *.elsewhere.invalid) z=.signed-in.example ;; *) z= ;; esac
  echo "INF Added CNAME $6$z which will route to this tunnel" >&2 ;;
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
  echo "${2##*/}" >> "$HOME/launched/stopped"
  pid="$HOME/launched/${2##*/}.pid"
  if [ -f "$pid" ]; then kill "$(cat "$pid")" 2>/dev/null; rm -f "$pid"; fi ;;
bootstrap)
  grep -A1 RunAtLoad "$3" | grep -q '<true/>' && grep -A1 KeepAlive "$3" | grep -q '<true/>' || exit 1
  label="$(basename "$3" .plist)"
  echo "$label" >> "$HOME/launched/started"
  log="$(sed -n 's|^  <string>\(.*\)</string>$|\1|p' "$3" | sed -n 2p)"
  case "$label" in *.tunnel) echo "stand-in tunnel: no connection" >> "$log"; exit 0 ;; esac
  command="$(sed -n 's|^    <string>\(.*\)</string>$|\1|p' "$3" | sed -n 3p)"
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

/// The answer the server at `listen` gives to `ask` from the agent `name`, sent with no token or with `token`.
fn status(listen: &str, name: &str, token: Option<&str>) -> String {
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
    .args(["-H", &format!("Landfall-Agent: {name}")]);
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

        // Installed with the plain line, then setup run in the owner's Terminal, where it can wait for them.
        let out = released::paste(INSTALL, &home, &path, &download, &[]);
        assert!(out.status.success(), "{}", said(&out));
        let server = home.join("bin/landfall-server");
        let setup = || {
            Command::new(&server)
                .args([
                    "setup",
                    "landfall-test/none",
                    "--address",
                    "landfall.invalid",
                    "--branch",
                    "landing",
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
        // Stopped while it waits for the paste, the token is made again on the next run.
        let mut stopped = setup();
        let mut before = String::new();
        for line in BufReader::new(stopped.stdout.take().unwrap()).lines() {
            let line = line.unwrap();
            before += &line;
            before.push('\n');
            if line.contains("Paste the line and save") {
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(
            stopped.try_wait().unwrap().is_none(),
            "setup waits for Return"
        );
        stopped.kill().unwrap();
        stopped.wait().unwrap();
        let unpasted = token_in(&fs::read_to_string(home.join("clipboard")).unwrap());
        fs::remove_file(home.join("clipboard")).unwrap();
        let mut run = setup();
        run.stdin.take().unwrap().write_all(b"\n").unwrap();
        let out = run.wait_with_output().unwrap();
        let first = said(&out);
        assert!(!out.status.success(), "{first}");
        let first = format!("{before}{first}");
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
        assert!(
            first.contains("stand-in tunnel: no connection"),
            "the tunnel's log is shown: {first}"
        );
        // One token for every agent goes on the clipboard as the line the cloud's settings take, never on screen, then the clipboard is emptied.
        let clipboard = fs::read_to_string(home.join("clipboard")).unwrap();
        assert!(
            clipboard.starts_with("LANDFALL_TOKEN=landfall_"),
            "{clipboard}"
        );
        assert!(
            clipboard.ends_with("\n\n\n"),
            "the clipboard is emptied at the end"
        );
        let token = token_in(&clipboard);
        assert!(!first.contains(&token), "{first}");
        assert!(
            first.contains("add landfall.invalid under Network access to Allowed domains"),
            "{first}"
        );
        // Any number of agents, each with a name of its own and the one token, get past the token check.
        for name in ["w1", "LAND-26", "any_other"] {
            assert_ne!(status(&listen, name, Some(&token)), "401", "{name}");
        }
        assert_eq!(status(&listen, "w1", Some(&unpasted)), "401");
        assert_eq!(status(&listen, "w1", Some("landfall_wrong")), "401");
        assert_eq!(status(&listen, "w1", None), "401");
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
        let started = fs::read_to_string(home.join("launched/started")).unwrap();
        assert!(
            started.starts_with("landfall.none\nlandfall.none.tunnel\n"),
            "{started}"
        );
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
        assert!(
            !asked_twice(&home),
            "Cloudflare's sign-in and the tunnel are made once"
        );

        // A Mac set up by 0.1.2, with a token per agent: setup makes the one token and drops the old ones.
        fs::remove_file(copy.join("landfall/token")).unwrap();
        fs::write(copy.join("landfall/agents"), "w1 0123\nw2 4567\n").unwrap();
        let mut run = setup();
        run.stdin.take().unwrap().write_all(b"\n").unwrap();
        let out = run.wait_with_output().unwrap();
        let moved = said(&out);
        assert!(
            moved.contains("The tokens per agent from before are no longer used"),
            "{moved}"
        );
        assert!(!copy.join("landfall/agents").exists());
        let old = token;
        let token = token_in(&fs::read_to_string(home.join("clipboard")).unwrap());
        assert_ne!(token, old);
        assert_eq!(status(&listen, "w1", Some(&old)), "401");
        assert_ne!(status(&listen, "w1", Some(&token)), "401");
        let clipboard = fs::read_to_string(home.join("clipboard")).unwrap();

        // GitHub moved and nothing landed through Landfall: setup brings Landfall level, and keeps the agents.
        fs::write(origin.join("a.txt"), "two\n").unwrap();
        git(&origin, &["commit", "--quiet", "-am", "Two"]);
        git(&origin, &["branch", "-f", "landing", "main"]);
        let out = released::paste(&one_line, &home, &path, &download, &wait);
        let third = said(&out);
        assert!(
            third.contains("The server keeps its token; every agent goes on using it."),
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
        assert_ne!(status(&listen, "w1", Some(&token)), "401");
        // Neither the GitHub key nor a token is ever written to the running server's log.
        let log = fs::read_to_string(&server_log).unwrap();
        assert!(!log.contains("stand-in-github-key"), "{log}");
        for held in [&token, &old, &unpasted] {
            assert!(!log.contains(held.as_str()), "{log}");
        }

        // The owner stops Landfall: the tunnel goes first, then the server, and neither comes back at login.
        let server_command = |command: &str| {
            Command::new(&server)
                .arg(command)
                .env_clear()
                .env("HOME", &home)
                .env("PATH", &path)
                .env("LANDFALL_SETUP_WAIT", "1")
                .output()
                .unwrap()
        };
        let launched = home.join("launched");
        fs::write(launched.join("stopped"), "").unwrap();
        fs::write(launched.join("started"), "").unwrap();
        let out = server_command("stop");
        let stopped = said(&out);
        assert!(out.status.success(), "{stopped}");
        assert!(stopped.contains("stay off when you log in"), "{stopped}");
        assert_eq!(
            fs::read_to_string(launched.join("stopped")).unwrap(),
            "landfall.none.tunnel\nlandfall.none\n"
        );
        for label in ["landfall.none", "landfall.none.tunnel"] {
            assert!(
                !home
                    .join(format!("Library/LaunchAgents/{label}.plist"))
                    .exists()
            );
            assert!(home.join(format!("landfall/off/{label}.plist")).is_file());
        }
        assert_eq!(status(&listen, "w1", Some(&token)), "000");

        // Started again from where stop or the owner's own hands put the launch agents: the server first, then the tunnel, and the address is checked.
        let out = server_command("start");
        let started = said(&out);
        assert!(
            started.contains("Landfall's server and tunnel for none are started"),
            "{started}"
        );
        assert!(!out.status.success(), "{started}");
        assert!(
            started.contains("not yet at https://landfall.invalid"),
            "{started}"
        );
        assert_eq!(
            fs::read_to_string(launched.join("started")).unwrap(),
            "landfall.none\nlandfall.none.tunnel\n"
        );
        for label in ["landfall.none", "landfall.none.tunnel"] {
            assert!(
                home.join(format!("Library/LaunchAgents/{label}.plist"))
                    .is_file()
            );
            assert!(!home.join(format!("landfall/off/{label}.plist")).exists());
        }
        let answer = status(&listen, "w1", Some(&token));
        assert!(answer != "401" && answer != "000", "{answer}");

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
        assert_eq!(
            status(&listen, "w1", None),
            "401",
            "the server keeps running"
        );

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

        // A Cloudflare sign-in for another domain puts the address under it: setup says so instead of going on.
        let out = released::paste(
            &format!("{ONE_LINE} --listen {listen}")
                .replace("landfall.invalid", "landfall.elsewhere.invalid"),
            &home,
            &path,
            &download,
            &wait,
        );
        let elsewhere = said(&out);
        assert!(!out.status.success(), "{elsewhere}");
        assert!(
            elsewhere.contains("Cloudflare put landfall.elsewhere.invalid under another domain"),
            "{elsewhere}"
        );

        Command::new(path.join("launchctl"))
            .args(["bootout", "gui/0/landfall.none"])
            .env("HOME", &home)
            .status()
            .unwrap();
    }
}

/// The token in the newest line setup put on the clipboard.
fn token_in(clipboard: &str) -> String {
    clipboard
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("LANDFALL_TOKEN="))
        .unwrap()
        .to_string()
}

fn asked_twice(home: &Path) -> bool {
    let asked = fs::read_to_string(home.join("cloudflared-asked")).unwrap();
    asked.matches("tunnel login").count() > 1 || asked.matches("tunnel create").count() > 1
}
