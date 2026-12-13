# ADR-0030: The agent hands in once, runs no check to do it, and is told landed or clash

## Status

Accepted, December 13, 2026 (LAND-50).

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added or changed; the helper uses `AgentFiles`, `CheckRunner` and `ResultStore` as before, only for `landfall check`.
- **R3 (one way in and out of each body of data)**: conforms. The mirror is still reached only through `crates/door/src/branch.rs`, and the helper no longer touches the agent's folder with git to merge into it.
- **R4 (the simplest thing that meets the results)**: conforms. A loop, a merge and three answers leave; nothing is added.

## Context

Until now `landfall done` looked up every check the repository lists, ran
those with no kept result, and handed in. When the server answered "run these
checks on top of shared commit X", the helper merged X into the agent's
folder, ran the checks again and handed in again, up to 20 times (ADR-0025).
With ADR-0029 the server lands every hand-in git can merge, looks up no
check, and never answers "run these checks". So the loop can no longer run,
and the checks done ran before a hand-in fed a lookup that is gone.

Robert, December 13, 2026: "Each agent, cloud or running in Claude cli is
going to run its tests." On a clean merge: "If the code merges cleanly
there's nothing to do."

## Options Considered

- **Keep running every check at done and report them all.** It feeds no
  lookup any more, and a slow suite makes every hand-in slow. Not chosen.
- **Hand in once, with only the runs the agent asked for with
  `landfall check`.** Those still go to the server, which keeps them for
  other agents' own checks (ADR-0029, decision 5). Chosen.

## Decision

1. `done` runs and looks up no check. It hands the folder's commits in once,
   with the runs of `landfall check` made since the last hand-in, which may
   be none. A check that never ran, or that failed, does not stop a hand-in:
   whether to test is the agent's own rule.
2. `done` waits for the server's one answer and gives it: landed, with the
   landing commit, or a clash, with its files. It never merges the shared
   branch into the agent's folder and never hands the same work in twice;
   saying done again for the same work reads the same answer again.
3. The wire loses `run_checks`, `check_failed` (as an answer and as news)
   and the per-round steps. `done` says one step, that the work was handed
   in and the answer is awaited. `state` says a hand-in is in flight, with no
   round. `wait`'s news of a landing near the agent's checks no longer says a
   hand-in in flight takes it up.
4. How a clash ends the command (with a problem, exit 1) stays as it was.

This revises ADR-0025's `done` and its loop, ADR-0028 decisions 1 to 3, and
ends ADR-0029 decision 6.

## Rationale

An agent that hands in once and reads one answer is done, which is the
premise Landfall is built on. Nothing the server can answer today asks the
agent for more.

## Architecture Alignment

- **The core and its points**: conforms. Nothing in the core or the points changes.
- **One way in and out of each body of data**: conforms. No new body of data.
- **Leftovers**: conforms. The loop, the merge into the folder and the
  answers only it read leave the wire, the helper and the command line.
- **The rules the architecture review holds**: conforms. Tested through the
  command line against the real server and a local bare remote, in SHA-1 and
  SHA-256.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: Work that git merges cleanly lands, and done prints "landed" with the
  landing commit and exits as a success, having handed in once (LAND-50 S1).
- AC-2: Work that clashes as text is handed in once and told the clash and
  that it is not landed (S2).
- AC-3: When the shared branch moves while a hand-in is on its way, the agent
  is not asked to run or merge anything (S3).
- AC-4: An agent that never ran `landfall check` hands in (S4).

## You Are Done When

- AC-1 to AC-4: `ten_agents_hand_in_at_once_*` in
  `crates/landfall/tests/branch.rs` passes on Linux, in SHA-1 and SHA-256.

## Falsifiability

If agents hand in work that their own checks would have caught often enough
that the shared branch is red more than the full run before `main` can
handle, this is revisited with the count.
