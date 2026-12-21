# ADR-0035: The check agent reports each test it found failing to the server as a red

## Status

Accepted, December 13, 2026 (LAND-58, split from LAND-52).

Revised December 21, 2026 by ADR-0053 (LAND-94): a failed test opens a red only when it fails again and did not fail the same way before the landing.

## Principle Alignment

- **R1 (the core names no part)**: conforms. `LandingCheck::check` gains one argument, a call that keeps a red; the core still names no part and uses Rust's standard library alone.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added. `StandInLandingCheck` takes the new argument and still checks nothing.
- **R3 (one way in and out of each body of data)**: conforms. The reds are kept only through `NewsDesk`, by the one function behind `Flow::report_red`; the check part is handed that call and never holds the news desk.
- **R4 (the simplest thing that meets the results)**: conforms. Every failed test is reported the same way, with the same two landings, and the remote door already announces every red the flow keeps.

## Context

ADR-0034 starts one check agent after a clean merge on new work, and its
Decision 8 left a red the agent finds only noted on the landing. LAND-52's
last two scenarios, built here, ask that the red reach the server and be
announced. Robert, December 13, 2026, about 1:20 PM Eastern: "Landfall will
notify through SSE about a problem it found. Your workflow needs to watch
these events and act on them", and that day: "I can't imagine how bad a
break might exist that it can't be solved." How a red travels was settled
the same evening: GitHub only, no live feed (ADR-0031). Landfall's agents
merge and check; they do not fix.

The scenarios name two kinds of red: a test the two changes broke together,
and a check that was red in the agent's copy for another reason. Both are
reported.

## Options Considered

- **The check part hands its reds back to the core, which reports them.**
  The core keeps no log, so a red the news desk failed to keep would vanish
  without a line. Not chosen.
- **The check part holds the news desk.** A second way in to the reds,
  against R3. Not chosen.
- **The core hands the check part one call that keeps a red, the same one
  `Flow::report_red` uses.** The check part logs whether each report was
  kept, as it logs every other step. Chosen.
- **Tell the two kinds of red apart in what is reported.** It would ask the
  agent for one more judgment, and a listener fixes either kind the same way.
  Not chosen.

## Decision

1. **The call.** `LandingCheck::check` takes a last argument,
   `report: &dyn Fn(Red) -> Result<KeptRed, Fault>`. The flow builds it on
   the check's own thread from the same function `Flow::report_red` calls, so
   a red from the check agent and one from the remote are kept the same way,
   with the time it arrived.
2. **What the agent says.** The check agent's answer gives, for each test
   that failed, the end of what it printed. The prompt asks it to give this
   whether the two changes broke the test together or the test was red
   already, and tells it that Landfall reports every failed test and that it
   fixes nothing. Its tools still include none that edits a file (ADR-0034
   Decision 3).
3. **What is reported.** Each test the agent ran that failed becomes one red:
   its check is the test's command (its first line), what it printed is the
   last 16 KiB of what the agent gave, and its landings are the two shared
   commits the check compared, the one the work landed on and the landing
   itself. A test whose check already has an open red gets that red back, as
   ADR-0031 Decision 1 says.
4. **When.** After the note is written, whether or not the note could be
   written, so a red is never left as a note only.
5. **The log.** One line for each red: the test's command cut to one line of
   at most 80 characters, and the red's number, or that it could not be
   reported. No line holds what a test printed.
6. **The announcement.** Nothing new: the remote door writes every red the
   flow keeps to `refs/landfall/reds` at its next round (ADR-0031 Decision 3),
   and every listener hears it from there.

This revises ADR-0034 Decision 8.

## Rationale

The flow already owns the one way a red is kept, and the check part already
owns its log. Handing the check part the flow's own call keeps both true
with one argument and no new point.

## Architecture Alignment

- **The core and its points**: conforms. One argument added to `LandingCheck::check`; its stand-in takes it and does nothing.
- **One way in and out of each body of data**: conforms. Reds are kept only through `NewsDesk`, by the one function behind `Flow::report_red`.
- **The rules the architecture review holds**: conforms. The scenarios are tested through the real server against a local bare remote, in SHA-1 and SHA-256, with a stand-in `claude`, so no model runs in a test.

Builds: the check agent runs in the server, the Mac arm64 build. The Linux
x86_64 build is the cloud agents' side and starts no check agent.

## Acceptance Criteria

- AC-1 (LAND-58 S1): A test the check agent found broken by the two changes
  together is announced on the remote's `refs/landfall/reds` with its command,
  what it printed, and the two landings; the agent had no tool that edits a
  file, and the shared branch holds only the landing.
- AC-2 (LAND-58 S2): A test the agent found red for another reason is
  announced the same way, not only noted.

## You Are Done When

- AC-1 and AC-2: `crates/landfall/tests/remote.rs` passes in
  `cargo test --workspace --locked`, in SHA-1 and SHA-256.

## Falsifiability

If check agents report reds that are not real, or listeners cannot tell
from a red what to fix, this record is revisited with the count.
