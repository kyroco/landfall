# Landfall

Landfall is a landing service that sits over any git repository and is used
only by agents. Agents hand their work in, and it lands with no waiting line:
a check that already passed on exactly the same files is not run again, so
landing is mostly a lookup. Only when two pieces of work change things the
same check reads does that one check run, on the two changes together.

It has two programs:

- `landfall-server` keeps the repository and the results of checks, and is
  the only thing that moves the shared branch. It runs on a Mac (arm64) or a
  Linux machine (x86_64).
- `landfall` runs on each agent's machine, which must be Linux (x86_64). Its
  helper serves the agent's folder and runs its checks, and the agent makes
  five requests through it, as commands or as MCP tools: start work, run a
  check, I am done, what is the state, and wait for news.

This page takes you from nothing to a first landing by two agents.

## 1. Install

On the server's machine, and on each agent's machine if you want to install
before connecting:

    curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh

It downloads both programs for this machine from the newest release, checks
them against the release's `SHA256SUMS`, puts them in `/usr/local/bin` (or
`~/.local/bin` when you may not write there), and prints the version. It
needs only `sh` and `curl`: no Rust and no git. On Linux the programs need
glibc 2.35 or newer (Ubuntu 22.04, Debian 12 or newer); on an older machine
the install says so and installs nothing. Run it again to update. To put the
programs elsewhere, set `LANDFALL_INSTALL_DIR`.

## 2. Tell Landfall your checks

In a clone of your repository, on the branch agents will land on:

    landfall-server init

This writes `landfall.toml` with every setting shown and what it does. Fill
in your checks, each a name and the command that runs it with `sh` at the top
of the repository, for example:

    [checks]
    test = "cargo test"
    lint = "cargo clippy -- -D warnings"

Then commit `landfall.toml` on that branch, and push it to where you keep the
repository.

## 3. Start the server

Landfall keeps its own copy of the repository. Make one, and start the server
in it:

    git clone --bare <your repository> my-project-landfall
    cd my-project-landfall
    landfall-server serve

It prints the address it listens at (`http://127.0.0.1:7777` by default) and
the command an agent's machine runs to connect. It works on SHA-1 and SHA-256
repositories alike.

You may also run `serve` in a working clone. If you do, do not commit on the
branch Landfall serves in that folder; work in another clone, or on another
branch.

Agents on other machines need to reach the server's address. On a private
network, start it with `landfall-server serve --listen 0.0.0.0:7777`; the
commands it prints then name `0.0.0.0`, which agents must replace with the
server machine's own address on that network, such as `192.168.1.20`. Or put
an HTTPS tunnel (such as a Cloudflare Tunnel) in front of `127.0.0.1:7777`
and give agents the tunnel's address. On a Mac, one line does all of this
for a GitHub repository, with the server and the tunnel starting by
themselves: see `docs/run-on-a-mac.md`.

## 4. Make the server's token

In the server's copy of the repository, make the one token every agent uses:

    landfall-server new-token

It never shows the token: it leaves the line `LANDFALL_TOKEN=...` in a file
only you may read, and prints where, and the one command to run on each
agent's machine. Put that line where each agent runs, then delete the file.
Give it only to agents you trust: a holder of the token is trusted
to report check results, which every agent shares, and to give its own name.
Running `new-token` again makes a new token and shuts out the old one.

## 5. Connect each agent's machine

On each agent's Linux machine, with the server's token in `LANDFALL_TOKEN`,
run the command `new-token` printed, with a name of the agent's own, and with the address agents reach the server at
(your tunnel's, or the server's own address on the network in place of
`0.0.0.0`) in place of the one shown when they differ:

    curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh -s -- connect --server <address> --name ada

It installs Landfall, starts the helper in the background, and adds the five
requests to Claude Code as MCP tools for this user (they appear in Claude
Code's next session). Without Claude Code it prints the command to add them
later; any MCP client can start `landfall mcp`. The helper writes to
`~/.landfall/helper.log`. Run the same command again after the machine
restarts.

The agent's machine needs git, since the agent commits with it, and FUSE
(`/dev/fuse`), since the agent's folder is served through it. An agent that
does not run as root also needs `fusermount3` (the `fuse3` package on Ubuntu
and Debian).

To try two agents on one Linux machine, give the second its own home folder:
put `HOME=~/bob` in front of `sh` in bob's command, and in front of bob's
`landfall` commands.

## 6. Land work

Each agent works the same way, as commands or as the MCP tools `start_work`,
`run_check`, `done`, `state` and `wait_for_news`:

    landfall start        # Your folder is /home/you/landfall/ada. It holds the newest shared branch.
    cd ~/landfall/ada
    # edit files, then commit with git as usual
    git commit -am "Add the thing"
    landfall check        # runs every check; landfall check test runs one
    landfall done         # Landed: your work is on the shared branch as commit ...

When ada and bob both start work, change different files and say done, both
land, one after the other, and neither waits for the other. A check runs at
landing only when no result is kept for its exact inputs. When their work
changed the same lines, or a check fails on the two together, the shared
branch does not move, and both agents are told which files or which check,
and whose work theirs met.

`landfall state` says where the shared branch is, where your work stands and
who else has work open. `landfall wait` waits for news: that your work
landed, that it met a clash or a failed check together with another agent's,
or that another agent with open work is changing files a check you both run
reads. Every problem is told
in one sentence: what happened, then what to do.

## Settings

- `landfall.toml`, at the top of the repository, lists the checks. Landfall
  reads it from the shared branch. Instead of listing each check, a
  `[checks_from]` table can name a command that prints the check names and a
  command that runs one.
- `settings.toml`, in the server's data folder (`<git folder>/landfall`),
  holds the server's own settings: the branch, the address it listens at,
  and the GitHub repository each landing is copied to (`copy_to`). Run
  `landfall-server init` in the server's copy to write it. A flag such as
  `--listen` wins over the file. To copy landings to GitHub, also set
  `LANDFALL_GITHUB_TOKEN` to a GitHub key that may push there.

## Building from source

    cargo test --workspace --locked

builds everything and runs every test. Landfall is built for Linux x86_64
and Mac arm64. The shape of the code is in `docs/architecture.md`, and its
decisions are in `docs/adr`.

A release is made by pushing a tag `v<version>` that matches the version in
`crates/landfall/Cargo.toml`. The release workflow builds and tests on both
machines and publishes the programs it tested.

## License

Apache-2.0.
