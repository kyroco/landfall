# ADR-0029: Work lands the moment git can merge it, with no check at the door, and a text clash goes to the merge step

## Status

Accepted, December 13, 2026 (LAND-49).

Revised December 13, 2026 by ADR-0030 (LAND-50): decision 6 is done; the wire no longer carries `run_checks` or `check_failed`.

Revised December 13, 2026 by ADR-0032 (LAND-59): `MergeStep` is filled by `crates/merge`, which starts one merge agent for a text clash when `claude` is signed in, so decision 5's "still runs no command and no code from the repository" ends for that agent.

Revised December 13, 2026 by ADR-0034 (LAND-57): after a clean merge on top of work landed since the hand-in's base, one check agent runs the tests the two changes share, after the landing, so AC-2's "nothing runs" holds only before the landing.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core gains one point, `MergeStep`, and loses the lookup at landing; it names no part.
- **R2 (every job is a declared point with a stand-in)**: conforms. `MergeStep` is declared in `points.rs` with `StandInMergeStep`, which answers the clash. `CheckRunner` loses `checks_on`, `run_on` and `runs_at_landing`, and `AgentFiles` loses `give_with`, since nothing calls them.
- **R3 (one way in and out of each body of data)**: conforms. The git part writes the landing's message from the work's own commits; nobody else reads them.
- **R4 (the simplest thing that meets the results)**: conforms. A clean merge lands by the code that already merges and moves the branch. No comparison of which files two hand-ins changed is built.

## Context

Landfall 0.2.3 moved the shared branch only when every check had a kept
result for the merged files. On Vitalaize, on the night of December 12,
2026, that made 11 agents wait up to 50 minutes, each told again and again to
merge the newer branch, run everything and hand in again.

Robert, December 13, 2026: "What I think the foreman built is a replica of the
GitHub merge queue which is not what I asked for." On tests at hand-in: "Each
agent, cloud or running in Claude cli is going to run its tests. When they
hand the code in right now we run the tests again. That's not helpful." Asked
"Can the shared branch be broken for a few minutes at a time, as long as main
never is?", he answered "Yes of course". On a clean merge: "If the code merges
cleanly there's nothing to do." After a replay of a real Kyroco day: "I think
the spike is a success. Write the implementation and get it done".

## Options Considered

- **Keep the lookup and run the missing checks on the server.** The line
  Robert rejected, and it runs repository code on the owner's machine. Not
  chosen.
- **Compare the files each hand-in changed with what landed since, and send a
  shared file to a merge agent.** The earlier plan of LAND-54. A shared file
  that git merges cleanly needs nothing, by Robert's ruling above. Not chosen.
- **Land every hand-in git can merge as text, at once, and send only a text
  clash to a merge step.** Chosen.

## Decision

1. "I am done" takes the pack in, merges the work onto the newest shared
   commit, and moves the shared branch only if nobody moved it first. If
   somebody did, it merges onto their work and moves again, so several
   hand-ins that arrive together all land and none is sent back. No check
   result is looked up, asked for or run to land work.
2. Work git cannot merge as text goes to the merge step, a new point:
   `MergeStep::combine(agent, onto, work, files)` hands back a combined commit,
   which lands the same way, or the files that still clash. Until LAND-51
   fills it, the server uses the stand-in, which hands the clash back, and
   the agent is answered `Clash` with the files and the agents met, as before.
   A clash holds up no other hand-in, since each lands on its own thread.
3. The server never answers "run these checks". `Answer::RunChecks`,
   `Answer::CheckFailed` and `News::CheckFailed` leave the core. News of a
   failed check that a server before 0.3.0 kept is passed over when read.
4. The landing commit's message is `Land <work>`, a blank line, and the
   subject of each of the work's own commits the shared branch lacked,
   oldest first, so the next agent reads what landed and why from git alone.
   Robert has not ruled on this form; the architect agent proposed it, and
   the replay's agents acted on it.
5. What is kept: the checks listed in `landfall.toml`, run with `sh -c` in the
   agent's own folder (ADR-0007), and results kept by the exact files each
   run read (ADR-0003). The server still keeps the results a hand-in reports
   on `refs/landfall/results`, for other agents' own `landfall check`, and
   still runs no command and no code from the repository (ADR-0024).
6. The agent's side of done, which still merges and reruns when told to run
   checks, is LAND-50's. The wire keeps `run_checks` and `check_failed` for it
   until then.

## Rationale

An agent runs its own tests before it hands in, so running or looking them up
again at the door only adds a line. A merge that git makes cleanly is landed
by the same code that already merged and moved the branch, in about a second
in the Kyroco replay of December 13, 2026 (50 hand-ins, slowest 1.08 s). The
shared branch may be red for minutes; `main` moves only after the
repository's own full run.

## Architecture Alignment

- **The core and its points**: conforms. One point added with its stand-in;
  three calls and two answers taken away with every part that filled them,
  as the Leftovers rule asks.
- **One way in and out of each body of data**: conforms.
- **The rules the architecture review holds**: conforms. The scenarios are
  tested through the real server against a local bare remote, in SHA-1 and
  SHA-256.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: A hand-in on the newest shared commit lands within one look at the
  remote, with no check looked up (LAND-49 S1).
- AC-2: A hand-in that git merges cleanly with work landed since its base,
  in the same file, lands as merged and nothing runs (S2).
- AC-3: Several hand-ins seen in one look all land (S3).
- AC-4: A text clash is answered as a clash by the stand-in merge step,
  while a hand-in that does not clash lands beside it (S4).
- AC-5: No answer is ever `run_checks`, with or without reported results (S5).
- AC-6: The landing's message carries the hand-in's commit subjects (S6).

## You Are Done When

- AC-1 to AC-6: `crates/landfall/tests/remote.rs` passes in
  `cargo test --workspace --locked`, in SHA-1 and SHA-256.

## Falsifiability

If the shared branch stays red so long that agents start from broken work
more than the full run before `main` can catch, this record is revisited
with the count, as Robert's R4 asks.
