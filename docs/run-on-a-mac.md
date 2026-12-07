# Run the Landfall server on a Mac, reachable by cloud agents

This page sets up the Landfall server on an always-on Mac (Apple silicon)
for one repository, so agents in cloud containers can land through it at one
HTTPS address. Every command is written for Masthead (`kyroco/masthead`,
landing on `landing`, at `landfall.kyroco.ai`); for another repository,
change those three names and nothing else.

What it ends with:

- The server holds its own copy of the repository and starts by itself when
  you log in, including after a restart.
- A Cloudflare Tunnel gives it one HTTPS address. Your Mac opens the tunnel
  outward, so nothing on your network is opened up.
- Each landing is copied to GitHub's `landing` branch.
- Cloud agents reach the address, each with its own name and token.

You need: the Mac, signed in as you; Homebrew; a Cloudflare account that
holds the domain (here `kyroco.ai`); and admin rights on the GitHub
repository. About 30 minutes. Cloudflare WARP can stay on: the tunnel works
beside it.

## 1. Install Landfall

    curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh
    command -v landfall-server

The second line prints where it put the programs. Run the first line again
later to update; then restart the server (step 5).

## 2. The repository lists its checks

The shared branch must hold `landfall.toml`. Masthead's lists its 57 test
suites, one check each, read from `hooks/run-tests.sh`:

    [checks_from]
    list = "sed -n 's/^run \"\\([^\"]*\\)\".*/\\1/p' hooks/run-tests.sh"
    run = "RUN_ONLY=\"$1\" bash hooks/run-tests.sh"

It is already on Masthead's `landing`. For another repository, run
`landfall-server init` in a working clone, fill in the checks, commit and push.

## 3. The server's own copy of the repository

Landfall keeps a copy nobody works in, since it moves the shared branch:

    mkdir -p ~/landfall
    git clone --bare https://github.com/kyroco/masthead.git ~/landfall/masthead.git
    cd ~/landfall/masthead.git
    landfall-server init
    sed -i '' -e 's/^branch = .*/branch = "landing"/' -e 's|^# copy_to = .*|copy_to = "kyroco/masthead"|' landfall/settings.toml
    grep -E '^(branch|listen|copy_to)' landfall/settings.toml

The last line must show `branch = "landing"`, `listen = "127.0.0.1:7777"` and
`copy_to = "kyroco/masthead"`. A bare clone's own branch is `main`, so
`init` writes `main` and the `sed` line sets the branch agents land on.

## 4. A GitHub key that may push the copy

Make a fine-grained token at https://github.com/settings/personal-access-tokens/new:

- Resource owner: `kyroco`. Repository access: only `kyroco/masthead`.
- Permissions: Contents, read and write; Workflows, read and write (a landing
  that changes a file under `.github/workflows` is refused without it).
- Expiration: the longest the organization allows. Put the date in your
  calendar: when it runs out, landings still land, and `landfall state` says
  GitHub's copy is behind.

Keep it in your login keychain, never in a file. This asks for the token;
paste it there:

    security add-generic-password -a "$USER" -s landfall-github -w

## 5. Start the server by itself at login

This writes a launch agent that reads the key from the keychain and starts
the server, and starts it again if it stops:

    server="$(command -v landfall-server)"
    cat > ~/Library/LaunchAgents/landfall.masthead.plist <<EOF
    <?xml version="1.0" encoding="UTF-8"?>
    <!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
    <plist version="1.0">
    <dict>
      <key>Label</key><string>landfall.masthead</string>
      <key>ProgramArguments</key>
      <array>
        <string>/bin/sh</string>
        <string>-c</string>
        <string>LANDFALL_GITHUB_TOKEN="\$(security find-generic-password -s landfall-github -w)" exec "$server" serve --repo "$HOME/landfall/masthead.git"</string>
      </array>
      <key>RunAtLoad</key><true/>
      <key>KeepAlive</key><true/>
      <key>StandardOutPath</key><string>$HOME/Library/Logs/landfall-masthead.log</string>
      <key>StandardErrorPath</key><string>$HOME/Library/Logs/landfall-masthead.log</string>
    </dict>
    </plist>
    EOF
    launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/landfall.masthead.plist
    sleep 2; head -3 ~/Library/Logs/landfall-masthead.log

The log opens with `Landfall is listening at http://127.0.0.1:7777`, then
says it lands on `landing` and copies to `kyroco/masthead`. To restart it,
after an update for example:

    launchctl kickstart -k gui/$(id -u)/landfall.masthead

To stop it for good: `launchctl bootout gui/$(id -u)/landfall.masthead`.

## 6. One HTTPS address, through a Cloudflare Tunnel

    brew install cloudflared
    cloudflared tunnel login
    cloudflared tunnel create landfall
    cloudflared tunnel route dns landfall landfall.kyroco.ai

`login` opens your browser: pick the `kyroco.ai` zone. `create` prints the
tunnel's id and writes its key to `~/.cloudflared/<id>.json`. Then tell the
tunnel where the server is (the first line must print that one id; if you
made other tunnels on this Mac before, set `id` to this one by hand):

    id="$(basename ~/.cloudflared/*-*-*-*-*.json .json)"; echo "$id"
    cat > ~/.cloudflared/config.yml <<EOF
    tunnel: $id
    credentials-file: $HOME/.cloudflared/$id.json
    ingress:
      - hostname: landfall.kyroco.ai
        service: http://127.0.0.1:7777
      - service: http_status:404
    EOF
    cloudflared service install

`service install`, without `sudo`, starts the tunnel at login, like the
server. Check it from the Mac:

    curl -s -o /dev/null -w '%{http_code}\n' -X POST https://landfall.kyroco.ai/ask

`401` is right: the server answered, and refused a request with no token.

## 7. Agents and their tokens

Masthead's workers use a fixed pool of six agents, `w1` to `w6`. Each token
goes into the cloud environment as a secret and is never shown on screen.
This puts each token on the clipboard in turn and waits while you paste it:

    cd ~/landfall/masthead.git
    for n in 1 2 3 4 5 6; do
      landfall-server add-agent w$n | sed -n 's/.*shown only this once: //p' | tr -d '\n' | pbcopy
      printf "w$n's token is on the clipboard. Add LANDFALL_TOKEN_W$n, then press Return. "; read -r _
    done
    pbcopy < /dev/null

Where it goes: in Claude, open the project's settings, then the Cloud
environment menu, then the gear beside the environment the agents use.

- Under Environment variables, add one line per agent:
  `LANDFALL_TOKEN_W1=` followed by the paste, and so on to `W6`.
- Under Network access, add `landfall.kyroco.ai` to Allowed domains, and leave
  the box for package managers ticked. (An app that has not updated shows this
  under the Custom level.)

New cloud sessions pick both up. To stop an agent: `landfall-server remove-agent w3`
in `~/landfall/masthead.git`, which holds at once. Give a token only to an
agent you trust, and take it away to stop one: an agent with a token is
trusted to report check results, and results are shared by every agent.

An agent's machine connects with:

    curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | LANDFALL_TOKEN="$LANDFALL_TOKEN_W1" sh -s -- connect --server https://landfall.kyroco.ai --name w1

## 8. Check it

From a cloud session, after the connect above:

    landfall state

It names the shared branch's newest commit, the same as
`git ls-remote https://github.com/kyroco/masthead.git refs/heads/landing`, and
says GitHub's copy is up to date. Then restart the Mac, log in, and run
`landfall state` again from the cloud: it answers with no other step.

## Before the first landing

Landfall's copy is fed only by landings. Anything pushed to GitHub's
`landing` by hand after step 3 stops the copy out, and `landfall state` then
says GitHub holds commits Landfall does not. If that happened before any
work landed through Landfall, bring the copy level and restart:

    cd ~/landfall/masthead.git
    git fetch origin +landing:landing
    launchctl kickstart -k gui/$(id -u)/landfall.masthead

From the first landing on, nobody pushes to GitHub's `landing`: agents land
through Landfall, and Masthead's batch reads `landing` and moves `main` as
before.

## Known limits

- **A request that runs longer than 100 seconds.** Cloudflare ends a request
  through the tunnel when the server has not answered in 100 seconds (error
  524). `landfall check` with no name runs every check in one request, and
  `landfall done` waits for any check it must run, so a long run is cut off at
  the agent, though the server finishes it and keeps the results.
- **After a hotfix, Masthead's batch go merges `main` into `landing` on
  GitHub.** That is a push to GitHub's `landing` that Landfall does not hold,
  so the copy out stops, as above.
- **LAND-21:** `landfall start` fails with "Device or resource busy" when the
  shell that runs it sits inside the agent's folder. Run it from another
  folder.
- If the Mac restarts and nobody logs in, neither the server nor the tunnel
  runs. A Mac with FileVault asks for your password at startup and that logs
  you in. For a planned restart with nobody there, `sudo fdesetup authrestart`
  unlocks it once.
