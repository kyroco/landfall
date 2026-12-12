# ADR-0016: Landfall installs from a released download with one command, and an agent's machine connects with one more

## Status

Revised by ADR-0026, December 12, 2026 (LAND-35): the install stays as it is, and `landfall connect` is gone.

Accepted, December 7, 2026 (LAND-16).

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added. Connecting is a command of the `landfall` program that starts the helper it already has.
- **R3 (one way in and out of each body of data)**: conforms. The agent's token is kept in one file that only `landfall connect` writes and only the helper reads, through the `--token-file` it already takes.
- **R4 (the simplest thing that meets the results)**: conforms. A short sh script fetches two files and checks their sums, one command starts the helper in the background, and one workflow builds, tests and publishes on a tag.

## Context

Robert: "Last but not least this needs to be easily installable and
configured." Until now a person had to build Landfall from source, start the
helper by hand and keep it running, and add the MCP tools to Claude Code
themselves. LAND-16 asks for one install command from a released download,
one command that connects an agent's Linux machine, a release built for
exactly the two machines Landfall ships to from the build that was tested,
and a readme a newcomer can follow to a first landing.

## Options Considered

- **A package manager (Homebrew, apt).** Out of scope in the issue. Not chosen.
- **The install written in Rust.** There is no program on the machine yet to
  run it; something must download the first program. Not chosen.
- **A small POSIX sh script, `install.sh`, published with each release and
  piped from curl.** Every Mac and Linux machine has sh and curl, and nothing
  else is needed: no Rust and no git. Chosen. It is the only script a user
  runs, and its test runs it with a PATH holding only the system tools it
  uses.
- **The helper kept running by systemd.** Cloud containers often have no
  systemd. Not chosen: `landfall connect` starts the helper in its own
  process group, so it outlives the command, and is run again after a
  restart.
- **Build the release from the Gate's run of the same commit.** The Gate
  builds in debug mode and keeps nothing; carrying its build to a later tag
  would mean waiting on another workflow. Not chosen: the tag's run builds in
  release mode once per machine, runs every test on that build, and ships
  those same files.

## Decision

1. Both programs print their version with `--version`: `landfall 0.1.0` and
   `landfall-server 0.1.0`, from the crate's version.
2. A release is made by pushing a tag `v<version>` that matches the version
   in `crates/landfall/Cargo.toml`. `.github/workflows/release.yml` then runs
   on Linux x86_64 and Mac arm64 only: `cargo test --workspace --locked
   --release`, which builds the programs and tests them, and the tested
   `target/release` programs are the files published. The release holds
   `landfall-linux-x86_64`, `landfall-server-linux-x86_64`,
   `landfall-mac-arm64`, `landfall-server-mac-arm64`, `install.sh` and
   `SHA256SUMS`. The Linux programs are built on the oldest Ubuntu runner,
   22.04, so they need glibc 2.35 or newer, not the newest runner's 2.39.
3. `install.sh` picks the machine's files, refuses any other machine in one
   sentence, checks each file against `SHA256SUMS`, runs each once to be sure
   this machine can, and puts both programs in
   `/usr/local/bin` when this user may write there, else in `~/.local/bin`
   (or `LANDFALL_INSTALL_DIR`), then prints the version. It reads the newest
   release's files by default, or `LANDFALL_DOWNLOAD`. With `connect ...`
   after it, it runs `landfall connect ...` once installed.
4. `landfall connect --server <address> --name <agent>`, with the token in
   `LANDFALL_TOKEN`, keeps the token in `~/.landfall/token` readable by this
   user only, stops a helper an earlier connect started, starts the helper in
   the background writing to `~/.landfall/helper.log`, and waits until it
   serves, or says what the helper said when it stopped. It then adds the
   tools to Claude Code for this user (`claude mcp add --scope user landfall
   -- <landfall> mcp`), or, when Claude Code is not there, prints that
   command. On a Mac it says, in one sentence, that the helper runs only on
   Linux.
5. `landfall-server serve` and `add-agent` print the one command for an
   agent's machine: `curl -fsSL .../install.sh | LANDFALL_TOKEN=<token> sh -s
   -- connect --server <address> --name <agent>`.
6. The agent's machine needs git, as the agent commits with it and the
   helper's folder is cloned with it. The install itself needs neither Rust
   nor git.
7. The readme walks a newcomer from the install to a first landing by two
   agents, and carries the two sentences on tokens and on the served branch
   (ADR-0012, ADR-0014).

## Rationale

A downloaded program needs nothing on the machine, and a sum checked against
the release stops a broken download from being installed. Testing the
release build itself is the only way the shipped files are the tested ones.
Starting the helper from the same program the agent installed keeps its
version and the tools' version the same.

## Architecture Alignment

- **The core and its points**: conforms. Nothing in the core or the points changes.
- **One way in and out of each body of data**: conforms. The token file is written by `connect` and read only by the helper.
- **The rules the architecture review holds**: conforms. Two programs, each built for Linux x86_64 and Mac arm64 and for no other machine. Tests go through the install command and the connect command a person pastes, on SHA-1 and SHA-256 repositories.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: The readme's install command, run on a released download with a
  PATH holding no Rust and no git, installs both programs, prints the
  version, and can be run again.
- AC-2: The command `add-agent` prints, run on an agent's machine, installs
  Landfall, starts the helper, gives Claude Code the tools, and the agent's
  requests work as tools and as commands; run again, it replaces the helper.
- AC-3: A tag's run builds and tests on Linux x86_64 and Mac arm64 only, and
  publishes the tested files.
- AC-4: A newcomer following the readme reaches a first landing by two agents.

## You Are Done When

- AC-1: `crates/landfall/tests/install.rs` passes on Linux and Mac.
- AC-2: `crates/landfall/tests/command_line.rs` passes on Linux, for both formats.
- AC-3: the first tag's release run is green and its release holds the six files.
- AC-4: the readme's steps, run as written on a Linux machine with a real
  repository, end with two agents' work landed.

## Falsifiability

If agents' machines restart often enough that running connect again is a
burden, the helper is kept running by the machine's own service manager
where one exists, with the measured number of restarts.
