# ADR-0059: Work a merge agent took is answered down a chain, and no later hand-in or server loses it

## Status

Accepted, December 28, 2026 (LAND-105, with LAND-107). Revises ADR-0037, its Decision 3 and the limit Robert left as it was, and ADR-0032 Decision 10.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added or changed.
- **R3 (one way in and out of each body of data)**: conforms. The server still writes answers only through `crates/door/src/remote.rs`, and the helper still reads them only through `crates/door/src/branch.rs`.
- **R4 (the simplest thing that meets the results)**: conforms. Nothing new is stored on the remote: an answer keeps the answer before it as a second parent, and a taken commit gets a one-word body.

## Context

ADR-0037 ends `landfall done` as soon as the server writes a taken commit, and
the agent goes on to its next change. Each branch had one answer ref, and each
answer replaced the one before it. The review of Landfall 1.0.3 (LAND-105)
found three ways this lost work a merge agent took:

- The agent's next hand-in was pushed over the branch, the only place that
  held the taken work. LAND-107 stopped that: a push keeps the helper's
  earlier commits as a second parent.
- The answer to the next hand-in replaced the merge agent's final answer, and
  the helper dropped the taken hand-in once any answer came. When the merge
  agent failed twice, the agent was never told.
- A server restarted during the merge took up only each branch's newest
  hand-in, so a taken one with later work on top was never landed or answered.

A hand-in that came while the branch's taken work was still landing waited
for it, so its `done` waited its 2 minutes and said no server answered. A
record already settles that done does not wait longer (ADR-0037, "Keep
waiting up to 21 minutes ... Not chosen").

## Options Considered

- **Leave the limit as Robert left it on December 13, 2026 ("61 land as
  is").** That limit was about a claim or red report replacing a landing's
  answer, and said the landed work is never lost. Here the work never landed
  and is lost. Not chosen.
- **One answer ref per hand-in.** Refs grow without end, and every reader and
  the stale-name clean-up of LAND-111 change. Not chosen.
- **Each answer keeps the one before as its second parent.** Every reader
  already takes only the first parent. Chosen.

## Decision

1. The server writes each answer and taken commit with the hand-in as its
   first parent. When the answer the branch held before (the server's own,
   or else the one the remote had) is a taken commit or is already in a
   chain, that answer is its second parent. Readers take the first parent
   only, as before. A branch whose work no merge agent took keeps answers of
   one parent, so a helper older than this reads them; on a branch that had
   one, the helper must be updated along with the server. One answer is
   written at a time.
2. A hand-in that comes while its branch's earlier hand-in has a taken commit
   is answered at once with a taken commit whose body is `queued`. The helper
   tells the agent it is waiting, and done ends as a success. The server lands
   it from its own commit once the earlier one is done, whatever the branch
   holds by then.
3. The helper keeps every hand-in it was told is taken or waiting, oldest
   first, in a note beside the note of its folder, and keeps each there until
   state has told how it ended, so a helper started again still has them. At
   each ask it reads down the chain for the final answer to each; the newest
   word on a hand-in decides. A later answer no longer clears them.
4. State gives one line for each such hand-in, by the commit it handed in:
   still with the server, landed with its landing, or not landed with why and
   that its work is still on the agent's branch. A line that state has given
   goes at the next hand-in.
5. A landing that made way for someone else's push (ADR-0054) gets a taken
   commit whose body is `again` on top of its answer, in place of taking the
   answer ref away, which would drop the chain. The helper keeps waiting on
   it, and the work is landed again.
6. On its first round a server reads down each branch's chain. Every hand-in
   that a taken commit names and no answer on the chain answers, other than
   the branch's newest, is landed again, oldest first. This also holds for a
   server in a new clone, which reads the chain the remote holds.

This revises ADR-0037 Decision 3, ends its limit, and revises ADR-0032
Decision 10: a final answer no longer replaces the taken commit, it goes on
top of it.

## Rationale

The agent is told it has nothing more to do, so the answer has to wait for it
however long it takes the agent to ask again. A chain keeps every answer
reachable from the one ref each branch already has, and asks nothing new of
the readers. Answering a waiting hand-in at once keeps done's promise that it
ends promptly with a true answer.

## Architecture Alignment

- **The core and its points**: conforms. Only `crates/door` changes.
- **One way in and out of each body of data**: conforms, as R3 says.
- **The rules the architecture review holds**: conforms. The scenarios are
  tested through the real server and helper in SHA-1 and SHA-256.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: An agent whose taken work the merge agent fails to land, after later
  work landed, is told in state that it was not landed and why. The work is
  still on its branch (LAND-105, case A).
- AC-2: A hand-in made while the merge agent works is answered within
  seconds as waiting.
- AC-3: A server started in a new clone while a merge agent worked lands both
  the taken hand-in and the later one, and state says both landed (LAND-105,
  case B).

## You Are Done When

- AC-1 and AC-2: `land105_taken_work_that_fails_is_told_and_kept` in
  `crates/landfall/tests/branch.rs` passes in both formats.
- AC-2 and AC-3: `land105_a_new_server_lands_taken_work_below_later_work`
  passes in both formats.

## Falsifiability

This is wrong if work a merge agent took is found on no ref of the remote,
if an agent's state never says how such work ended, or if a server lands a
hand-in twice because of the chain.
