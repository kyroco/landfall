# ADR-0038: The helper runs on a Mac in a plain folder, and there the agent picks and runs its own tests

## Status

Accepted, December 16, 2026 (LAND-66). Revises ADR-0004.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched.
- **R2 (every job is a declared point with a stand-in)**: conforms. A second filler of `AgentFiles`, `PlainFolders`, plugs into the same point; no point is added.
- **R3 (one way in and out of each body of data)**: conforms. The agent's folder is still served only by `crates/folder`.
- **R4 (the simplest thing that meets the results)**: conforms. A plain clone replaces the refusal; nothing is added on Linux.

## Context

The helper refused to run on a Mac, because the agent's folder is a FUSE
mount that notes every file a check reads (ADR-0004), and a Mac has no FUSE
of its own. ADR-0004 was written when "the agents run on Linux as root, on
one cloud machine image" and Robert said "I don't need mac file reading
right now".

On December 16, 2026 Robert said: "I need this to be running on my Mac cli
because the cloud agents have been unreliable, we will need both". He
refused the ways that would bring file reading to a Mac: "I am not lowering
my mac's security settings, or installing macFUSE", and no Claude CLI inside
a Linux container. He also said what the tests are for: "the reason we
wanted agents to run it is so that an agent could determine what tests to
run and run them 'by hand', the agent was making the decision and verifying
the merge worked, the fix worked etc...". Since ADR-0029 the server runs no
check to land work, and a hand-in is only commits on the agent's branch, so
nothing on the landing path needs the file list.

## Options Considered

- **macFUSE, with its kernel part or its FSKit part.** Refused by Robert.
- **The helper and Claude inside a Linux container on the Mac.** Refused by
  Robert.
- **Let declared inputs in `landfall.toml` stand in for the file list.** A
  machine would still decide what to rerun, which is the agent's job here.
  Not chosen.
- **A plain clone as the folder on a Mac, and the agent runs its own
  tests.** Chosen.

## Decision

1. On a Mac, `AgentFiles` is filled by `PlainFolders`: `start` clones the
   repository with the git library (both formats) into `<folders>/<agent>`
   and points the branch the clone starts on at the commit asked for, as the
   Linux checkout does, with no mount.
2. The helper on a Mac starts with `PlainFolders` in place of refusing. Every
   request works as on Linux except `check`.
3. `check` on a Mac runs nothing, before any lookup of kept results, and
   says in one sentence that the agent runs its own tests and then says
   done. `start` lists no checks there, so a repository whose checks a
   command lists works too. A hand-in from a Mac carries no check results,
   so nothing it ran is kept for others.
4. `red` on a Mac takes the agent's word that the test it ran fails on the
   shared branch, since no check run through the helper can show it.
5. `start` on a Mac keeps a folder that a program has as its working
   folder, as ADR-0018 says, found with `lsof`, since a Mac has no `/proc`.
6. Linux keeps its FUSE folder and `check` as ADR-0004 says.
7. On a Mac, once `done` answers landed or taken by a merge agent, the helper
   takes the folder away, unless a program sits in it, so finished sessions
   leave no clone behind (LAND-69).
8. `landfall stop` ends the helper leaving nothing behind: the folder, the
   helper's copy of the repository, its notes and its socket, unless work
   waits to be handed in or a program sits in the folder (LAND-70).

## Rationale

The agent deciding which tests to run is what Robert designed for, so the
file list was only ever there to let a machine decide instead. On a Mac the
two ways to get a file list were refused, and declared inputs would bring
the machine's decision back. A plain clone is the least that lets a Mac
session start, hand in and hear back, and it leaves Linux as it is.

## Architecture Alignment

- **The core and its points**: conforms. `AgentFiles` gets a second filler;
  the point and the core do not change.
- **One way in and out of each body of data**: conforms. The agent's folder
  is still served only by `crates/folder`.
- **Two programs, one code base**: conforms. The `landfall` program now
  carries the folder part on both machines, as the helper needs it.
- **The rules the architecture review holds**: conforms. The scenarios are
  tested through the command line against real repositories in SHA-1 and
  SHA-256, with a local bare remote.

Builds: Linux x86_64 and Mac arm64. The helper now runs on both.

## Acceptance Criteria

- AC-1: On a Mac, `landfall helper` in a clone starts, and `landfall start`
  gives a folder holding the newest shared branch (LAND-66 S1).
- AC-2: On a Mac, `landfall done` hands the work in and gives the server's
  answer, landed or taken, as on Linux (LAND-66 S2, S3).
- AC-3: On a Mac, `landfall check` exits with a failure and runs no command
  (LAND-66 S4).
- AC-4: On a Mac, `red` reports a test the agent ran itself, and `claim`,
  `release`, `state` and `wait` work as on Linux (LAND-66 S5).
- AC-5: On Linux every request is unchanged, `check` included (LAND-66 S6).

## You Are Done When

- AC-1 to AC-4: `crates/landfall/tests/branch.rs` passes on the Mac, with
  `ten_agents_hand_in_at_once`, `land61_s1_...`, the `land62` and `land63`
  tests and `land66_s4_a_mac_agent_runs_no_check`, in both formats.
- AC-5: the same file passes on Linux, with the tests that run checks.
- `cargo test --workspace --locked` passes.
- Not done here: dropping the FUSE folder on Linux, and any change to
  Masthead.

## Falsifiability

If Mac agents' own test choices let breaks land that the check agents, the
reds and the full run before `main` do not catch in time, revisit: the Mac
would need a way to know what a test reads after all.
