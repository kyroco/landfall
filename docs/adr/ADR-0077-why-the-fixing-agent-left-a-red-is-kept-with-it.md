# ADR-0077: Why the fixing agent did not fix a red is kept with the red

## Status

Accepted, December 29, 2026 (LAND-162). Revises ADR-0056, Decision 3.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is handed each reason as plain text and keeps it. It knows of no agent and no answer format.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added. `Fixer::fix` hands back a `Fix`, which says what was made, what was left and why, `Fixer::reason_kept` lets the fixer log that a reason was kept, and `NewsDesk::leave_red` keeps one. The stand-ins do the same in memory.
- **R3 (one way in and out of each body of data)**: conforms. The reasons are kept with the red, reached only through `NewsDesk`.
- **R4 (the simplest thing that meets the results)**: conforms. One column, and one more field in the answer the agent already gives.

## Context

The fixing agent answered with the numbers of the reds it left, and nothing
more. What it had found went away with it, so its second try and then the next
worker started from nothing. Robert approved the fix on December 29, 2026:
"yes fix the other 5, and figure out the ones you're not sure of".

## Options Considered

- **Keep the agent's whole log.** It is long, it can hold the content of
  files, and the next agent would have to read all of it. Not chosen.
- **Let the first try's session go on in the second.** The second try works in
  a new folder at a newer landing, and a worker could not read it. Not chosen.
- **Ask the agent for a short reason and keep it with the red.** Chosen.

## Decision

1. **The agent says why.** For each red it leaves, its answer says what it
   found, what it tried and what stopped it. Landfall puts that on one line,
   takes out what a terminal would act on, and keeps the first 1,000 characters.
2. **Landfall says why when the agent did not.** A red the agent leaves
   without a reason gets "It gave no reason." The other reasons are Landfall's
   own words: that it saved no commit, ran out of time, could not start or
   ended early, that its fix could not land, or that its fix landed and the
   test still failed. The last is said once the check of that landing has
   ended, and only when the check saw the test fail. A try that ran out of time
   after it committed a fix that did not work says both.
3. **When no reason is added.** A run that was stopped because an agent took
   one of its reds over did not give up, so none of its reds gets one. A red
   that is fixed or closed takes no more reasons.
4. **Who is given them.** Every reason is in `why_left` with the red in the
   reds file, oldest first. `landfall state` and `landfall wait` show them, a
   claim is answered with them, and the next try of the fixing agent is told
   them. A listener is told again when a reason is added.
5. **Where they never go.** The server's log says that a reason was kept, and
   for which red, without its text. `landfall-server watch` shows nothing of
   them (ADR-0072).
6. **A new red starts with none,** also when the same test broke before.

## Rationale

The next one to work on a red needs what was learned, not all that was done.
The reason is written by an agent that reads the repository, and it goes only
where the repository's readers already are: onto the remote, beside what the
failing test printed. The agent is told to put no secret in it.

## Consequences

- Everyone who can read the repository on the remote can read the reasons.
- An agent can write a wrong reason, and the next one can be misled by it.
- The tries are counted in the server's memory (ADR-0056, Decision 8), so a
  red can get more than two reasons when the server starts again.
- A fix that a merge agent combined with someone else's landing, or that the
  shared branch lost to someone else's push, leaves no reason. Neither does one
  whose check had no result for the test.
- When the server stops while a fix is being checked, the next one cannot tell
  a red the agent left from one it said it fixed. A red that already has a
  reason then gets no other from that check, so none is told of a fix that
  was never made for it, and a second try's fix that failed can go unsaid.

## Architecture Alignment

- **The core and its points**: conforms. The core still depends on nothing but Rust's standard library.
- **What each build carries**: conforms. No new dependency.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: A try that does not fix a red leaves a reason with it, whatever way it ended, and a run stopped by a claim leaves none.
- AC-2: Every listener, whoever claims the red, and the next try are given every reason so far.
- AC-3: No reason is in the server's log or on `landfall-server watch`.
- AC-4: A news file from an older server opens, and its reds have no reasons.

## You Are Done When

- AC-1 to AC-3: the `land_162` tests in `crates/core/tests/fixing.rs`, and in
  `crates/landfall/tests/remote.rs` and `branch.rs`, pass.
- AC-4: `a_news_file_with_clash_news_still_opens` passes.

## Falsifiability

If second tries fix no more reds than before, or workers do not use the
reasons, asking for them costs tokens for nothing, and they go.
