# ADR-0007: Checks are listed in landfall.toml and run with sh in a folder, and at landing in a second folder made from a pack

## Status

Accepted, December 7, 2026 (LAND-5).

Revised December 13, 2026 by ADR-0029 (LAND-49): checks no longer run at landing, so decision 5, the landing folder and `give_with` of decision 6, and AC-4 end. `landfall.toml`, running with `sh -c` in the agent's folder, and results kept by what each run read stand, for an agent's own checks.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The runner is its own crate, `crates/checks`, and the core does not name it.
- **R2 (every job is a declared point with a stand-in)**: conforms. It fills `CheckRunner`, whose stand-in changes only its call shapes. `AgentFiles` gains two calls that refuse by default, so the stand-in folder is unchanged.
- **R3 (one way in and out of each body of data)**: conforms. The runner reads the settings file and runs commands only through `AgentFiles`, and the merged files reach the agent's machine as a git pack made by `GitWork`.
- **R4 (the simplest thing that meets the results)**: conforms. One settings file, `sh -c` for every command, and a fresh landing folder for each merge that needs one.

## Context

An agent must be able to run a check through Landfall so its result is kept
by what it read, and at landing the server asks the helper of the agent that
said "I am done" to run the checks that have no kept result, on merged files
the server supplies. The brief says a repository lists its checks in one
settings file, either one by one or as a command that prints the names and a
command that runs one. The agent's machine holds the shared branch it
started from and its own commits, but not the merge.

## Options Considered

- **Run each check through a language's own test tool.** Landfall must know
  nothing about any language. Not chosen.
- **Make the merge reachable on the server by a branch, and clone it.** Adds
  branches nobody asked for to the repository, and a clone fetches only the
  usual branches. Not chosen.
- **The server sends the merge's own commits as a git pack, and the helper
  makes a second folder from it.** The pack holds only what the shared
  branch did not have, and the folder notes reads as the agent's own does.
  Chosen.

## Decision

1. The settings file is `landfall.toml` at the top of the repository.
   `[checks]` lists checks one by one, `name = "command"`. `[checks_from]`
   has `list`, a command that prints one check name a line, and `run`, a
   command that gets the name as `$1`. Both may be used; a name in
   `[checks]` wins. No file means no checks.
2. Every command runs as `sh -c <command> landfall <name>` in the folder,
   through `AgentFiles::run`, with no input. A check's output and errors are
   caught together, and the last 16 KiB is kept as what it printed. Exit
   status 0 is a pass.
3. The settings file is an input of every check, so changing a command runs
   the check again.
4. "Run a check" takes one check by name or every check, and answers one
   line per check: passed, whether it was already known, and what it
   printed. A check that passed with exactly these inputs is answered
   "passed, already known" with nothing run; any other runs. "Start work"
   answers with the checks the new folder lists, which is how an agent
   learns which checks exist.
5. At landing the flow makes a pack of the merge since the shared commit it
   was merged onto, and hands it with `checks_on` and `run_on`. The runner
   gives the agent a landing folder at the merge from that pack
   (`AgentFiles::give_with`), and keeps it while the merge is the same. The
   landing folder comes from the same folder part as the agent's own, under
   the name `AgentName::landing` makes (the agent's name and `:landing`, since ADR-0024),
   which no agent has, so it never replaces the agent's own folder.
6. `AgentFiles` gains `read`, the bytes of a file in the folder, for the
   settings file, and `give_with`. Both refuse by default.

## Rationale

`sh -c` runs any command in any language, and the folder already sees what
it and its children read. A pack is the git part's own way to carry commits
(ADR-0002), so the merged files cross to the agent's machine with nothing new
built for it.

## Architecture Alignment

- **The core and its points**: conforms. A real part for `CheckRunner` in
  its own crate. The runner reaches folders only through `AgentFiles`.
- **One way in and out of each body of data**: conforms.
- **The rules the architecture review holds**: conforms. The runner's tests
  use the git part, as ADR-0006 allows, and the folder part, since only it
  can run a command and see what it read; the Direction rule in
  `docs/architecture.md` says so. Carrying the pack and the answers over the
  network is LAND-13.

Builds: Linux x86_64 and Mac arm64. The runner builds on both; it runs a
check only where the folder can, which is Linux.

## Acceptance Criteria

- AC-1: On a SHA-1 and a SHA-256 repository, checks listed one by one and
  through a list command are named at "start work", run by name, and answer
  passed or failed with what they printed.
- AC-2: A pass is answered "already known" with nothing run until a file it
  read or the settings file changes; a failure runs again.
- AC-3: Every check gets one answer, and only those not known run.
- AC-4: At landing, the checks with no kept result run on the merged files,
  which the agent's folder lacks, and an agent on the landed files then runs
  nothing.

## You Are Done When

- AC-1 to AC-4: `crates/checks/tests/run_checks.rs` passes on Linux.

## Falsifiability

If making a landing folder for each merge makes landing slow on a real
repository, the landing folder is revisited, with the measured time.
