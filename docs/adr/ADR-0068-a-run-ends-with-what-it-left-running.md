# ADR-0068: A run in an agent's folder ends with every program it left running

## Status

Accepted, December 28, 2026 (LAND-139). Adds to ADR-0004, Decision 3, and
replaces its "Not noted, by design" line for a process still running after
the run's first process ends.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added or changed.
- **R3 (one way in and out of each body of data)**: conforms. Only the folder part starts and stops a run's processes, as before.
- **R4 (the simplest thing that meets the results)**: conforms. The run's session is already how its processes are known; the folder stops what is left of it.

## Context

On Linux a check runs as `sh -c` in a new session in the agent's folder
(ADR-0004, ADR-0007). The folder waited for `sh` alone. A check such as
`my-server & npm test` ends while the program it started keeps running and
keeps open the pipe the check runner reads what it printed from. The runner
waited for that pipe to close, so `landfall check` never answered, and the
helper held `start`, `done` and `stop` behind it (LAND-139, from the
architecture review of December 28, 2026).

ADR-0004 left reads by such a program unnoted. A program that reads on after
the result is taken would make a pass that rests on less than it read.

## Options Considered

- **Wait for every process of the session.** A server left running never
  ends, so the check never answers. Not chosen.
- **Catch what the check prints in a file, as the merge part does.** The
  answer comes back, but the program left running reads on, unnoted, after
  the result is kept. Not chosen.
- **When the run's first process ends, stop every process still in its
  session, then take what it read.** Chosen.

## Decision

1. When the first process of a run in the folder ends, the folder stops
   every process still in that run's session, and hands back what the run
   read once none of them is alive. A process that has ended and is not yet
   reaped counts as ended.
2. A process that refuses to be stopped, such as one that runs as another
   user, is left as it is.
3. A process that leaves the run's session is still not noted and not
   stopped (ADR-0004).

## Rationale

A check's result is its first process's exit status, and nothing a program
left behind does afterwards changes it. Stopping what is left closes what it
held open, so the answer comes back, and no read can happen after the result
is taken.

## Architecture Alignment

- **The flow**: conforms. Step 2, "runs a check", answers with the check's
  result, and what the check read is still noted in full.
- **The helper**: conforms. The helper runs checks as before; it is no
  longer held by one that left a program running.
- **One way in and out of each body of data**: conforms. Only the folder
  part runs a command in the folder and stops what it left.

Builds: Linux x86_64 only. A Mac has no FUSE folder and runs no check through
the helper (ADR-0038).

## Acceptance Criteria

- AC-1: On Linux, a check whose command starts a program in the background
  that keeps running and keeps what the check prints open, then ends, is
  answered with the check's result.
- AC-2: The next check after it runs and is answered.
- AC-3: What that check read before its shell ended is kept as its inputs,
  as for any check.

## You Are Done When

- AC-1 and AC-2: `checks_run_in_the_folder_and_are_kept_by_their_inputs_on_sha1_and_sha256`
  in `crates/checks/tests/run_checks.rs`, whose `good` check leaves
  `sleep infinity` running, passes on Linux; it hangs on the code before
  this change.
- AC-3: the same test still answers `good` from what is kept, and runs it
  again once `a.txt`, which it read, changes.
- `cargo test --locked -p landfall-checks -p landfall-folder` passes on
  Linux.
- Not done here: a program that leaves the run's session, such as a daemon
  that calls `setsid` and keeps the check's output open, can still hold the
  answer.

## Falsifiability

This is wrong if a repository needs a program a check started to keep
running after the check ends, or if an agent sees a check hang again with a
program left in the check's own session.
