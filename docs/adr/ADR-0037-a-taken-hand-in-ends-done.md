# ADR-0037: An agent whose work is taken by a merge agent is done at once, and state says when it lands

## Status

Accepted, December 13, 2026 (LAND-61, split from LAND-51).

Revised December 28, 2026 by ADR-0059 (LAND-105): a later answer no longer replaces a merge agent's final answer, and the helper keeps every taken hand-in until it reads how each ended, so the limit below ends.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added or changed.
- **R3 (one way in and out of each body of data)**: conforms. The helper still reads the answer ref only through `crates/door/src/branch.rs`, and the server still writes it only through `crates/door/src/remote.rs`.
- **R4 (the simplest thing that meets the results)**: conforms. A 21-minute wait and the step that announced it leave; one answer and one line of state come in.

## Context

ADR-0032 Decision 10 had the server write a `landfall: taken` commit on the
agent's answer ref when a hand-in is still landing after 5 seconds, which only
a merge agent's work does. The agent's side then said the work was taken and
kept `landfall done` waiting up to 21 minutes for the final answer. An agent
sat blocked for as long as two tries of a merge agent, with nothing to do.

The plan holds to one premise: an agent hands in and is done. LAND-51's added
scope, December 13, 2026, about 1:35 PM Eastern: "Then within a minute it is
told its work is taken and a merge agent is combining it, with nothing more
for it to do, it exits as success, and a later `landfall state` says
"landed" once the merge agent has landed it."

## Options Considered

- **Keep waiting up to 21 minutes.** The agent is blocked for the whole
  merge, which is the waiting Landfall exists to take away. Not chosen.
- **End done on the taken commit, and let state read the final answer.**
  The server already writes both commits, so the agent's side changes,
  with one guard on the server (Decision 5).
  Chosen.

## Decision

1. When the commit on the agent's answer ref is a `landfall: taken` commit
   for its hand-in, `landfall done` ends at once with the answer `combining`:
   the server has the work and a merge agent is combining it, there is
   nothing more for the agent to do, and the command exits as a success.
   The 21-minute wait and the `taken` step of ADR-0032 Decision 10 are gone.
2. While the helper holds a taken hand-in, `landfall state` looks at the
   answer ref once, without waiting. Once the final answer is there it says
   the hand-in landed, with the landing commit, or that it was not landed,
   with the reason, and the helper treats a landing as `done` does, so work
   starts from it and `wait` tells of it. Until then state says the hand-in
   is with a merge agent.
3. Once taken, the work is no longer open: the helper closes it as a
   landing closes it, with the folder's own commit as its base, so the next
   `landfall start` gives a folder with the newest shared branch, and
   `claim` and `red` are not held back. A red report or a claim first reads
   a final answer already on the answer ref, since its own answer replaces
   it there. State says what became of the taken work until the next
   hand-in, even after new work starts.
4. A server that is down still writes nothing, so done still ends after 2
   minutes in that case, as before.
5. The server answers each claim, red report and release once, by branch
   and commit.
   A merge agent's final answer names the hand-in, not a claim the agent
   made since, so without this the server took the claim as unanswered and
   answered it again over the landing, and state never said landed.

Limit, left as it is by Robert, December 13, 2026, about 9:15 PM Eastern:
"61 land as is". Each branch has one answer ref. A claim or red report from
the same branch that reaches the server within about one server round (2
seconds) before a merge agent's final answer is written is answered after
it, and that answer replaces the final one, so state keeps saying the work
is with a merge agent though it landed. Only an agent that starts a new task
on the same branch during a merge can do this; the landed work is never lost.

This revises ADR-0032 Decision 10.

## Rationale

The agent's work is safe on its branch and in the server's hands the moment
the taken commit is written, so nothing the agent does from then on changes
the landing. Ending done there gives the agent back its time, and state is
where an agent already asks what became of its work.

## Architecture Alignment

- **The core and its points**: conforms. Nothing in the core or the points changes.
- **One way in and out of each body of data**: conforms. No new body of data.
- **Leftovers**: conforms. The 21-minute wait and the `taken` step leave the
  helper, the wire and the command line.
- **The rules the architecture review holds**: conforms. The scenario is
  tested through the command line against the real server, with a stand-in
  `claude` on the server's `PATH`, and a local bare remote, in SHA-1 and
  SHA-256.

Builds: Linux x86_64 and Mac arm64. The helper runs on Linux, where agents
work; the merge agent is meant for the Mac, where the server runs.

## Acceptance Criteria

- AC-1: An agent whose work clashes as text is told within a minute that its
  work is taken and a merge agent is combining it, and done exits as a
  success while the merge agent still works (LAND-61 S1).
- AC-2: Once the merge agent has landed the work, a later state names the
  landing commit, which holds the combined work (LAND-61 S1).

## You Are Done When

- AC-1 and AC-2:
  `land61_s1_a_clashing_agent_is_told_taken_and_state_says_landed_*` in
  `crates/landfall/tests/branch.rs` passes on Linux, in SHA-1 and SHA-256.

## Falsifiability

If agents told their work is taken often find, through state, that it was
not landed and needs them after all, this is revisited with the count.
