# ADR-0005: The lander takes the pack in with "I am done", and names the agents whose landed work it met

## Status

Accepted, December 7, 2026 (LAND-6).

Revised December 13, 2026 by ADR-0029 (LAND-49): no check is looked up or run at landing, so decision 2's lookup and run, decision 4's `CheckFailed`, and decision 5 end. Taking the pack in, landing with no lock while merging, the short lock around the move, and naming the agents met in a clash stand.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The lander is the core's own flow; it still depends on nothing but Rust's standard library.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added. The stand-ins gain what a test needs to act as an agent: a check that reads its own files, and a fix of a clash.
- **R3 (one way in and out of each body of data)**: conforms. The lander reads the repository only through `GitWork` and results only through `ResultStore`, and its calls hand back plain values.
- **R4 (the simplest thing that meets the results)**: conforms. No lock around a landing, and no list of agents' files kept apart from the landings themselves.

## Context

LAND-6 makes landing a merge and a lookup with no line. When two pieces of
work clash or fail a check together, both agents must be told, with the
failing check, what it printed, and the other agent's name. The flow knew
only the agent that said "I am done", and dropped what a failed check
printed. ADR-0002 left calling `take_in` before the merge to this issue, and
carrying the pack to the server to the front door (LAND-13).

## Options Considered

- **Keep one landing at a time behind a lock.** Simple, but it is the line
  Landfall exists to remove. Not chosen.
- **Name the other agent from the files each agent has open.** Needs the
  agent's folder to report its changes, which LAND-2 and LAND-8 own. Not
  chosen.
- **Name the other agent from the landings made since this work started.**
  Each open work keeps the landings that happened after it started. The
  agents named are those whose landing is in the merge (up to the shared
  commit the work was merged onto) and changed a path the failing run of the
  check read; for a clash, a path that clashes. Chosen.

## Decision

1. `Request::Done` carries the agent's new commits as a git pack, and the
   flow hands it to `GitWork::take_in` before the first merge.
2. A landing holds no lock while it merges and looks up. It merges onto the
   newest shared commit, looks every check up, runs only those with no kept
   result, and moves the shared branch only if nobody moved it; if somebody
   did, it merges onto their work and looks again, asking nothing of the
   agent unless a check needs a run.
3. Only the move and the note of the landing on every other open work share
   one short lock, and "start work" reads the shared commit under the same
   lock, so a landing is counted for exactly the work that started before it.
4. A failed landing answers `Clash { files, with }` or
   `CheckFailed { check, printed, with }`, where `with` names the agents whose
   landings met the work. The same news, naming the asker, is kept for each of
   them and handed over at their next "wait for news". The work stays open, so
   the agent fixes it and says "I am done" again.
5. So that a failure found in the kept results names the same agents as one
   found by a run, `Known::Failed` carries the paths that failing run read,
   and the results part hands back the read set of the run it found.

## Rationale

The landings since a piece of work started are exactly the work it can meet,
and each landing's before and after commits say through the git part which
paths it changed. That names the other agent with nothing new kept and no
point added.

## Architecture Alignment

- **The core and its points**: conforms. The flow changed; the points did not, except that `News` now carries what the answers carry and `Known::Failed` carries the paths its run read.
- **One way in and out of each body of data**: conforms.
- **The rules the architecture review holds**: conforms. Tests go through the five requests, on the stand-ins and on real SHA-1 and SHA-256 repositories.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: Every scenario of LAND-6 holds with the stand-ins for the agent's folder and the check runner.
- AC-2: Work handed in as a pack lands on a real SHA-1 and a real SHA-256 repository, and a clash with it names the files and the agent who landed first.

## You Are Done When

- AC-1: `crates/core/tests/landing.rs` passes.
- AC-2: `crates/git/tests/git_work.rs` passes, and fails when the flow does not call `take_in`.

## Falsifiability

If agents are told of a clash or a failure with the wrong agent named, or with
none named when another agent's landing caused it, this record is revisited.
