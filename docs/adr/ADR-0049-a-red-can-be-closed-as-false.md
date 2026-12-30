# ADR-0049: Anyone who can push a branch can close a red as false, with the reason

## Status

Accepted, December 20, 2026 (LAND-90). Adds to ADR-0033.

Revised December 29, 2026 (LAND-163): decision 4 holds for a report that comes through the remote. The runners now run a failing test again at every run, so a close would have lasted one run. They open a new red for a closed one only once its test has passed and failed again (ADR-0055, decision 8).

## Principle Alignment

- **R1 (the core names no part)**: conforms. The flow gains one call on the news point.
- **R2 (every job is a declared point with a stand-in)**: conforms. `NewsDesk` gains `close_red`, and the stand-in news desk fills it.
- **R3 (one way in and out of each body of data)**: conforms. Only the news part writes a red.
- **R4 (the simplest thing that meets the results)**: conforms. A close comes in the way a claim does, as one commit on the asker's own branch, and is kept in the row the red already has.

## Context

A red left the open list in one way: an agent claimed it, and that agent's
next landing marked it fixed (ADR-0033). Nothing could say a red had never
been a real failure.

On Korium on December 19 and 20, 2026, three reds stayed open that needed
no work. Red 1 was a database test run before a database was up. Red 2 was
a test run from the wrong folder. Red 3 was real and was fixed, but stayed
open because nobody had claimed it. Every hand-in was shown all three, and
the foreman gave red 1 to a worker to fix. The only way to close red 1 was
to claim it and land something, which would record a fix that never
happened.

Robert, December 20, 2026, about 11:20 AM Eastern, shown "a way to close a
red as false" as fix 3: "1,2,3 approved."

## Options Considered

- **Claim it and land an empty change.** It works today and writes a false
  record: the red would say a landing fixed it. Not chosen.
- **Let the check agent decide a failure is not real.** The agent already
  said so in what it printed for red 1, and was wrong to report it. But a
  model deciding alone which failures count is how a real break goes
  unseen. Not chosen here.
- **Only the owner, on the server's machine, closes a red.** A swarm on
  other machines would wait for one person. Robert, December 13, 2026, on
  who decides what gets fixed: "Nowhere. Why can't the swarm deal with it?"
  Not chosen.
- **Anyone who can push a branch closes it, saying why, and the reason is
  kept.** The same trust a report, a claim and a release already have.
  Chosen.

## Decision

1. **The close.** A red is closed as false by its number with a commit on
   the asker's own branch, whose subject is exactly `landfall: close` and
   whose body, after one blank line, is JSON: `{"red": number, "why": text}`.
   The server takes it in the round it takes claims, calls
   `Flow::close_red`, and answers on `refs/landfall/answers/<branch>` with
   one of:
   - `{"answer": "closed", "red": n, "check": name, "by": branch, "why": text}`:
     the red is closed, by this close or by one before it;
   - `{"answer": "already_fixed", "red": n, "check": name, "commit": id}`:
     a landing fixed it first, and nothing changes.
   A close with no reason, or of a number the server never gave, is refused.
2. **Closed is open no more.** A closed red is held by no one, so a landing
   of its old holder marks nothing fixed. A claim on it is answered
   `closed`, with who closed it and why. It is not shown as open.
3. **The reds file.** Each red in `refs/landfall/reds` gains `"closed_by"`
   (the branch, or null) and `"closed_why"` (the reason, or null). A reader
   that takes a red with no `"fixed"` as open must also read `"closed_by"`.
4. **A new failure opens a new red.** A report of a check whose red is
   closed opens a new red, as one does after a fix (ADR-0033 Decision 6).
5. **The listener.** `landfall wait` tells a red it told before once more
   when it is closed, with who and why. `landfall state` shows a closed red
   with who closed it and why. A red already closed when a helper first
   sees it is not told.
6. **Not built here.** No `landfall close` command. The git commit is the
   one way in, as it is the one way every kind of agent already has.

## Rationale

Landfall cannot tell a false red from a real one, so it does not try: it
lets whoever looked say so, and keeps their words where every later reader
finds them. A wrong close costs little, since the check failing again
opens a new red.

## Architecture Alignment

- **The core and its points**: conforms. One call is added to `NewsDesk`.
- **One way in and out of each body of data**: conforms. The reds table
  gains two columns, added to a file made by an earlier Landfall when it is
  opened.
- **The rules the architecture review holds**: conforms. The scenarios are
  tested through the real server and helper against a local bare remote,
  in SHA-1 and SHA-256.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1 (LAND-90 S1, S2): an open red that someone holds is closed by
  someone else with a reason; the reds file then holds who closed it and
  why, and no holder.
- AC-2 (LAND-90 S3): a claim on the closed red is not taken, and its answer
  gives the reason.
- AC-3 (LAND-90 S4): the same check reported failing again opens a new red.
- AC-4 (LAND-90 S5): a close of a fixed red changes nothing and names the
  landing that fixed it.
- AC-5 (LAND-90 S6): a close with no reason, or of a number the server
  never gave, is refused, and the red stays open.

## You Are Done When

- AC-1 to AC-5: `land90_a_red_closed_as_false_is_open_no_more` passes in
  `cargo test --workspace --locked`, in SHA-1 and SHA-256.

## Falsifiability

This record is wrong if reds are closed as false that were real, so breaks
on the shared branch go unfixed. The count of reds closed and then opened
again under the same check, from the reds file, is brought to Robert.
