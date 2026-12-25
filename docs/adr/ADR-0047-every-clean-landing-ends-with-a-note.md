# ADR-0047: Every clean landing ends with a note, and a check the server stopped is found by its note and run again

## Status

Accepted, December 19, 2026 (LAND-86). Revises ADR-0034 Decision 1 and adds to ADR-0042.

Revised December 21, 2026 by ADR-0053 (LAND-94): the note of a landing a merge agent combined also lists the tests that agent ran, and a failed test's line may say it failed before the landing or passed when run again.

Revised December 25, 2026 by ADR-0055 (LAND-99): runners take the check agent's place, and the setup starts nothing for the tests.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The flow gains two calls on the landing check point and names no part.
- **R2 (every job is a declared point with a stand-in)**: conforms. `LandingCheck` gains `combined` and `unfinished`, and `GitWork` gains `noted`, each with a default that does nothing, so every stand-in still stands in.
- **R3 (one way in and out of each body of data)**: conforms. Notes are still written and read only through the git part.
- **R4 (the simplest thing that meets the results)**: conforms. No new file, table or timer. The note on the landing is the only record, and the server reads it when it starts.

## Context

A finished check is written as a git note on the landing commit, on
`refs/notes/landfall`, which any git client can read. Robert ruled on
December 19, 2026 that for his own harness a landing is provisional until
Landfall's check of it has come back ("Combination of 1 and 3"), with no
timer and no polling. So a worker waits for that note.

Four kinds of landing never got a note, and from outside each looked like a
check that had not finished yet:

- the check agent failed outright, and only the server's log said so;
- a merge agent combined the landing, which is not checked again;
- `claude` cannot start on the server's machine;
- the server stopped while the check ran or waited its turn, since a check
  is one try on a thread.

Robert, December 19, 2026, asked whether Landfall should write a note in
those cases too, saying the landing was not checked and why: "It would seem
yes, any reason not to?" On the case where `claude` cannot start: "I also
think case 4 is valid." On a server that stopped: "Being able to do simpler
server recovery is important but what kind of complexity are we adding? How
can we achieve it in a simple repeatable way?" Shown the plan below, he
said: "Yes".

Landfall already recovers a hand-in this way: it keeps no list of hand-ins
it owes an answer, and reads the remote each round for a hand-in with no
answer (`crates/door/src/remote.rs`).

## Options Considered

- **Leave the four cases without a note.** A worker that waits for a note
  waits forever. Not chosen.
- **A note only, also after a stop: "not checked, the server stopped".**
  Simplest, but a restart then quietly breaks ADR-0042, and a server is
  restarted at every update. Not chosen.
- **A list of checks owed, kept in a file or a table.** A second record
  that can disagree with the notes. Not chosen.
- **The note is the record.** A landing's note says its check has not
  finished from the moment the check waits or starts, and holds what is
  needed to run it again. Chosen.

## Decision

1. **Not finished.** When a landing's check has to wait its turn, and again
   when its turn comes, the check part writes a note on the landing whose
   first line is `Landfall's check of this landing has not finished.`,
   followed by `Agent:`, `Onto:`, `Work:` and `Started:`, the number of
   times a check agent's turn has begun for it. The check's own note
   replaces it when the check ends.
2. **Not checked.** A landing that is not checked gets a note whose first
   line starts `Not checked by Landfall after <agent> landed: ` and ends
   with the reason in one sentence: the check agent failed, a merge agent
   combined the work, no check agent can start on the server's machine, or
   the server stopped twice while its check ran.
3. **Run again.** When the server starts, the flow asks the landing check
   for every landing whose note still says its check has not finished, and
   hands each back to the check, as it does a new landing. Nothing else
   records them.
4. **At most twice.** A landing whose note says a check started on it twice
   is not started a third time. Its note then says it was not checked,
   because the server stopped twice while its check ran. A check that takes
   the server down therefore cannot do it at every start.
5. **A reader reads the words.** A note no longer means "checked". Whoever
   waits for a check reads the first line.

## Rationale

One rule covers a server that stopped, whether for an update, a crash or a
power cut: a landing whose note says "not finished" is owed a check. The
rule needs no memory of the server's own, so it holds after any kind of
stop, and it is the rule the door already follows for a hand-in. Counting
starts in the note itself is the only addition, and it is what keeps a bad
check from running forever.

## Architecture Alignment

- **The core and its points**: conforms. Two calls with defaults are added
  to `LandingCheck` and one to `GitWork`; the core still knows only the flow.
- **One way in and out of each body of data**: conforms.
- **The rules the architecture review holds**: conforms. Each scenario is
  tested through the real server against a local bare remote, in SHA-1 and
  SHA-256, with a stand-in `claude`.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1 (LAND-86 S1): a landing whose check agent failed has a note that
  says it was not checked and that the agent failed.
- AC-2 (LAND-86 S2): a landing a merge agent combined has a note that says
  it was not checked and names the merge agent.
- AC-3 (LAND-86 S3): with one check running and one waiting when the server
  stops, both are run again when it starts, with no new hand-in, and each
  landing gets its finished note; a check the server stopped during twice is
  not started a third time, and its note says it was not checked.
- AC-4 (LAND-86 S4): with no `claude` that can start, every landing has a
  note that says it was not checked.
- AC-5: while a check runs, its landing's note says the check has not
  finished.

## You Are Done When

- AC-1: `a_merge_agent_that_fails_twice_needs_a_person` passes.
- AC-2: `a_text_clash_is_combined_by_one_merge_agent` passes.
- AC-3: `a_check_the_server_stopped_before_it_finished_is_run_again` passes.
- AC-4: `a_hand_in_lands_and_is_answered_on_the_remote` passes.
- AC-5: `every_clean_landing_gets_one_check_agent` passes.
- All in `cargo test --workspace --locked`, in SHA-1 and SHA-256.

## Falsifiability

This record is wrong if a clean landing is found on a real repository with
no note after its server has been up for longer than the owner's agent
limit, or if a landing is checked a third time after two stops. Either is
brought to Robert with the landing commit.
