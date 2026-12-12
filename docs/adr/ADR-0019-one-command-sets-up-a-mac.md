# ADR-0019: One command makes a Mac serve a GitHub repository to cloud agents, and stops only where the owner's own hands are needed

## Status

Replaced by ADR-0026, December 12, 2026 (LAND-35): setup and its Cloudflare parts are gone.

Accepted, December 8, 2026 (LAND-23). The agents and their tokens in decisions 2 and 3 are replaced by ADR-0020: setup makes one server token, once.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core does not change.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point changes. Setup is an owner's command of the server program, beside `init` and `add-agent`.
- **R3 (one way in and out of each body of data)**: conforms but for one place, which waits on Robert's word (LAND-24). Agents are read, added and taken away only through `crates/door/src/agents.rs`, which gains `names`. `gh repo clone` makes the server's bare copy before Landfall holds anything there. Setup reads and moves the shared branch and the copy's mark only through the git part. The one place: `git fetch` still brings GitHub's newest commits into the copy, since the git part has no network; LAND-24 moves that fetch into Landfall's GitHub part.
- **R4 (the simplest thing that meets the results)**: conforms. One command that runs the tools the owner would have run by hand, in order, and checks the result. No new service. The tunnel's own settings, `tunnel.yml`, sit in Landfall's data folder; they are cloudflared's, not Landfall's.

## Context

LAND-11 gave the owner eight steps to run by hand on the MacBook Pro. Robert,
December 8, 2026, 8:07 AM Eastern: "the goal was to have a frictionless
install, what is this mess?" His rule from December 7: "this needs to be
easily installable and configured." Three things only the owner can do: sign
in to GitHub, sign in to Cloudflare in a browser, and put each agent's token
into the cloud environment's settings.

## Options Considered

- **A longer shell script beside `install.sh`.** Robert asked that Landfall be Rust only, and a script would grow its own tests. Not chosen.
- **A fine-grained GitHub token made by hand and kept in the keychain.** Narrow, but it is the step that made the list long. Not chosen: the launch agent asks `gh auth token` at each start, so the owner signs in once with gh's browser flow and no key is copied anywhere.
- **`cloudflared service install` with `~/.cloudflared/config.yml`.** It owns one file that other tunnels on the same Mac may use. Not chosen: setup writes the tunnel's own settings in Landfall's data folder and starts it with a launch agent of its own, as it does the server.
- **`landfall-server setup`, run from the install line, doing each step and checking its own work.** Chosen.

## Decision

1. `curl -fsSL <install.sh> | sh -s -- setup <owner/name> --address <host name> [--branch <name>] [--agents <count>] [--folder <path>] [--listen <address>]`
   installs both programs, then runs `landfall-server setup` with the same words.
2. Setup, in order: finds `gh` and `cloudflared`, installing the missing ones
   with Homebrew; makes sure gh is signed in and may push workflow files, and
   that the account may push to the repository; keeps the server's bare copy
   in `~/landfall/<name>.git`, bringing the branch level with GitHub's when
   nothing landed through Landfall since GitHub last held every landing (the
   copy out's mark), leaving it when landings since are on a line GitHub is on, and saying
   plainly that the copy to GitHub is stopped when each holds commits the
   other lacks; it stops the server only to move its branch; writes
   `settings.toml` (branch, listen, copy_to); starts the server
   with a launch agent `landfall.<name>` that reads the GitHub key from
   `gh auth token`; makes the tunnel `landfall-<name>`, points the host name
   at it and starts it with a launch agent `landfall.<name>.tunnel`; makes the
   agents `w1` to `wN` that are not there yet; and checks that the server's
   log starts with its own listening line and that it refuses a request with
   no token on the Mac and at the host name.
3. Where only the owner can act, setup says in one sentence what to do and
   where: gh's and cloudflared's own browser sign-ins, and, for each new
   agent, its token on the clipboard with the line to paste. It waits for
   Return, read from the owner's Terminal when the install's pipe holds
   standard input. A token is never printed, and the clipboard is emptied at
   the end. An agent whose paste was not confirmed is noted in
   `setup-waiting`, and the next run gives it a fresh token.
4. Running setup again changes nothing that is right: it keeps every agent
   and its token, signs in only when signed out, and makes the tunnel only
   when there is none.

## Rationale

Each step is the command the owner would have typed, so a failure names the
tool and what it said. Using gh's own sign-in removes the token the owner had
to make and store. Checking from outside, at the host name, is the only way
to show that a cloud agent will reach the server.

## Architecture Alignment

- **The core and its points**: conforms. No change.
- **One way in and out of each body of data**: conforms. `agents::names` is the new read of the agents file, in the module that owns it.
- **The rules the architecture review holds**: conforms. `crates/landfall` holds setup, and `crates/door/src/agents.rs` gains `names`. The test goes through the install line and the command, on SHA-1 and SHA-256 repositories, with stand-ins for gh, cloudflared, launchctl and the clipboard.

Builds: Linux x86_64 and Mac arm64. Setup is for a Mac; on Linux it stops
where `launchctl` is missing.

## Acceptance Criteria

- AC-1: The install line with `setup` copies the repository with its branch at the origin's commit, writes the settings, starts the server and the tunnel, signs in to Cloudflare when signed out, makes the tunnel and points the host name at it, and the server refuses a request with no token; it says plainly that the host name does not answer yet when it does not.
- AC-2: With `--agents 2`, each token goes to the clipboard while setup waits, is never printed, works at the server, and the clipboard is emptied.
- AC-3: Run again after the origin moved or was force-pushed with nothing landed since, setup brings the branch level and keeps both agents; with a landing the origin lacks, it leaves the branch; when each holds commits the other lacks, it says so and leaves both.
- AC-4: Stopped while it waits for a paste, the next run gives that agent a fresh token, and the old one is refused.
- AC-5: When another program holds the listen address, setup says the server did not answer on this Mac and how to pick another address.

## You Are Done When

- AC-1 to AC-5: `crates/landfall/tests/setup.rs` passes on Linux and Mac.

## Falsifiability

If `gh auth token` cannot be read by a launch agent on the owner's Mac (for
example a keychain that asks for approval), the server stops at start with
its plain sentence about the GitHub key, and setup goes back to a key kept in
the keychain by setup itself.
