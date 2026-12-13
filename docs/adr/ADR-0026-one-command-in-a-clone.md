# ADR-0026: One command in a clone starts the server, and the web door and the Cloudflare setup are gone

## Status

Accepted, December 12, 2026 (LAND-35).

Revised December 12, 2026 (LAND-43): `serve` is renamed `start`, so it pairs
with `stop`. Robert, 10:56 PM Eastern: "serve makes no sense if stopping says
stop. change to start". `serve` still works but is not shown, so a launch
agent written by 0.2.2 still starts the server after the upgrade (the
foreman's ruling).

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core only loses the `CopyOut` point and the git part's `landings_between`.
- **R2 (every job is a declared point with a stand-in)**: conforms. The server fills `FrontDoor`, `AgentFiles` and `CheckRunner` only with the remote door of ADR-0024. The `CopyOut` point, which had no real part left, is taken out of the core with its stand-in.
- **R3 (one way in and out of each body of data)**: conforms. The server's own copy of the repository is read and moved only through the git part, as before; the one-time copy and the fetch that brings it level use plain git, as setup's did.
- **R4 (the simplest thing that meets the results)**: conforms. One command, defaults read from the clone, and nothing to sign in to but git.

## Context

Robert, December 12, 2026: "There' no way this install process is
acceptable", and, on the README: "It's not that it's not in plain language.
As an end user I read it and thought: screw that I'm not installing this
thing" (LAND-31). With work coming in through the remote (ADR-0024, ADR-0025),
nothing needs a tunnel, a key or an open port.

## Options Considered

- **Keep the web door and the setup as an option.** Rejected by Robert in
  LAND-31: they are removed, not kept as an option.
- **Run the server on the clone's own git folder.** It would move the shared
  branch under the person's own checkout, which on a fresh clone is often
  that very branch. Not chosen.
- **The server keeps its own bare copy inside the clone's git folder.**
  Chosen.

## Decision

- `landfall-server start`, run in a clone with no flags, takes work in through
  the clone's remote `origin`. The shared branch is `landing` when the remote
  has it, else the remote's default branch, read the same way the agent's
  helper reads it. `--remote` and `--branch` name others.
- The server's data, its own bare copy of the repository included, lives in
  `<git folder>/landfall`. The copy takes its files from the clone the first
  time, but its shared branch only from the remote, so commits the person
  never pushed are never landed. At each start its shared branch is brought
  level with the remote's, telling the two apart with the git part's
  `holds`, which follows every parent, so a merge made at the remote counts:
  moved forward when the remote is ahead, kept when it
  holds landings the remote lacks, and refused with what to do when each has
  moved.
- `start --stay-up` writes a Mac launch agent, `landfall-server.<folder>`,
  that runs `start` for that clone at each login and again if it stops, with
  the same PATH and SSH agent (`SSH_AUTH_SOCK`), and starts it. It says the
  server is running only once the server's log shows it reached the remote,
  and otherwise gives git's own words, waiting 10 seconds at most (LAND-44).
  `landfall-server stop` stops it and removes it.
- The server's log starts each line with the local time. It names each
  hand-in that arrives and how it was answered, by branch names and commit ids
  only, and says once, in git's own words with any sign-in taken out of
  addresses, why the remote cannot be reached, until the reason changes or
  the remote is reached again, and the same for a push the remote refuses. A
  server that knows its shared branch and cannot reach the remote at start
  waits for it instead of stopping (LAND-44).
- Each `serve` first stops and removes any launch agent named `landfall.*`,
  which only the setup of 0.1.2 to 0.1.4 made (its server and its tunnel), and
  says so in one sentence.
- Gone: the web door and the link to the helpers (`server.rs`, `link.rs`), the
  helper that talks to a server, `landfall connect`, `landfall-server setup`,
  `start` and the Cloudflare lock, the copy out to GitHub (`crates/github`,
  `copy_to`, `LANDFALL_GITHUB_TOKEN`) with the core's `CopyOut` point, its
  stand-in and the copy line in `landfall state`, the server's `settings.toml` and
  `listen`, folders made from packs, and the patched `tiny_http`.
  `install.sh` only installs. `init` writes only `landfall.toml`.

## Rationale

A person who has git signed in and a clone already has everything the server
needs, so the command asks for nothing. A copy of its own keeps the server
from moving the person's checked-out branch, and a local clone shares the
clone's files, so it costs little room.

## Architecture Alignment

- **Seams**: conforms. `crates/landfall` picks the remote door once; there is
  no other door to pick.
- **Leftovers**: conforms. The crates and files of the web door and the
  setup leave whole, and so do the git part's copy mark and the `CopyOut`
  point; the core's race tests now time their races on the shared branch
  moving.
- **What each build carries**: conforms. Both programs are smaller: no HTTP
  library and no TLS.

Builds: Linux x86_64 and Mac arm64. `--stay-up` needs a Mac.

## Acceptance Criteria

- AC-1: In a clone with git signed in, `landfall-server serve` with no flags
  takes hand-ins (LAND-35 S1).
- AC-2: On a machine with the old setup's launch agents, `serve` stops and
  removes them, and serves (LAND-35 S2).
- AC-3: After `serve --stay-up`, a restart of the Mac brings the server back
  with nothing typed (LAND-35 S3).

## You Are Done When

- AC-1 and AC-2: `crates/landfall/tests/remote.rs` passes in
  `cargo test --workspace --locked`, in SHA-1 and SHA-256.
- AC-3: on Robert's MacBook Pro, with his one line.

## Falsifiability

If a clone is too big to keep twice on one disk, the copy borrows the
clone's objects instead.
