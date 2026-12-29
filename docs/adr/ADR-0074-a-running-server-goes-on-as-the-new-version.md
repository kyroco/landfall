# ADR-0074: Homebrew installs Landfall, and a running server goes on as the newly installed version by itself

## Status

Accepted, December 29, 2026 (LAND-155). Adds to ADR-0016 and ADR-0026.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added. Whether work is in hand is read from the board the server already keeps (ADR-0072).
- **R3 (one way in and out of each body of data)**: conforms. Nothing new reads or writes the repository or the results.
- **R4 (the simplest thing that meets the results)**: conforms. One thread looks at one file. There is no list of servers, no kept options and no update command.

## Context

Robert, December 29, 2026, after updating the servers on one Mac to 1.2.0 by
hand: "this is supposed to be something teams want to use and find it easy to
adopt. Those steps are crazy. I never have to do that with anything I've
installed from Brew". An update meant the install line, then `stop` and
`start --stay-up` in each clone with options that `stop` forgets, and on Linux
a restart of each service the person had written.

## Options Considered

- **A `landfall-server update` command that restarts every server.** It needs
  a list of servers, their options, and the name of each service on Linux, and
  it is one more command to know. Not chosen.
- **`brew services`.** It runs one service for each formula, and Landfall runs
  one server for each repository. Not chosen.
- **Homebrew's own list.** A project its owner submits needs 225 stars there.
  Not yet, so the formula is in a repository of Kyroco's.
- **The server installs new releases by itself.** A bad release would reach
  every team at once. Robert chose "Build it" over it.
- **Landfall's release workflow writes the formula.** It would need a stored
  key to another repository, and Kyroco turns deploy keys off. Not chosen.
- **The server sees that its program was replaced, and becomes the new one.**
  Chosen.

## Decision

1. `kyroco/homebrew-tap` holds the formula, which installs the release's own
   files. That repository's Update workflow writes it from Landfall's newest
   public release, with that run's own token, so no key is stored. Whoever
   makes a release starts it, and a daily run catches one nobody started.
2. The server notes which file its program is when it starts, and looks every
   2 seconds. Once another file that runs is in its place, it waits until the
   board shows no job, for 10 minutes at most, and becomes the new program in
   the same process with the same arguments. What started it, launchd, systemd
   or a terminal, sees no end and no new process.
3. The program's place is the path it was started by, with no link followed,
   since Homebrew's link stays while the folder it leads to goes with each
   version.
4. `start --stay-up` writes a systemd user service where there is no
   `launchctl`, and `stop` removes it.
5. `install.sh` leaves a Landfall that Homebrew installed alone and says to run
   `brew upgrade landfall`.

## Rationale

A server already survives being stopped at any moment, so becoming the new
program needs no new care for work in hand. Waiting only saves a test run or a
merge from starting over. The wait has an end because a busy team's server may
never be idle.

## Architecture Alignment

- **The core and its points**: conforms. Nothing changes there.
- **What each build carries**: conforms. No new dependency.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: A server whose program is replaced goes on as the new one with its options.
- AC-2: One that is testing a landing finishes first, and the run is not repeated.
- AC-3: On Linux, `start --stay-up` runs the server as a service, and `stop` ends it.
- AC-4: The install line changes nothing where Homebrew installed Landfall.

## You Are Done When

- AC-1 to AC-3: the `land_155` tests in `crates/landfall/tests/remote.rs` pass.
- AC-4: `land_155_s5` in `crates/landfall/tests/install.rs` passes.
- `brew install` and `brew upgrade` were run on a Mac and on Linux, with a
  server started by `--stay-up` going on as the new version.

## Falsifiability

If servers are often cut short at the 10 minutes, the wait is made longer.
