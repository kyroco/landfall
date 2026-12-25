# ADR-0042: Every clean landing gets one check agent, which runs only the tests it picks

## Status

Accepted, December 18, 2026 (LAND-77). Revises ADR-0034, Decision 2.

Revised December 19, 2026 by ADR-0045: one check agent runs at a time, and a run that could not start is not reported as a failed test.

Revised December 19, 2026 by ADR-0046: a check on new work also runs the tests the change alone could break.

Revised December 19, 2026 by ADR-0047: a landing that was not checked gets a note saying so and why, and a check the server stopped is run again when it starts.

Replaced December 25, 2026 by ADR-0055 (LAND-99): runners clear the landings that wait, with no database and no check agent.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched; it already hands every clean landing to `LandingCheck`.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added, and `StandInLandingCheck` still checks nothing when `claude` cannot start.
- **R3 (one way in and out of each body of data)**: conforms. The note still goes through `GitWork::note`. The list the agent keeps as it goes is a file beside its folder, read and removed by the merge part alone.
- **R4 (the simplest thing that meets the results)**: conforms. One rule is taken away (the early return), and one file is added so a stopped agent still says what it ran.

## Context

ADR-0034 started a check agent only when other work had landed since a
hand-in's base, from Robert's words of December 13, 2026: "If the code
merges cleanly there's nothing to do." So a change that lands alone is never
checked by Landfall, and the agent that wrote it picks its own tests with
nobody looking again. In Korium the workers do not run the database tests,
since the full set takes too long, so a lone change that breaks one is found
only by the full run on GitHub, later.

Robert, December 18, 2026, asked whether the check agent should test every
landing: "if it means it runs targeted local tests, so for example: it runs
300 database tests, not 18000, every time, then that's reasonable". And:
"if the Landfall agents are capable of running targeted database tests just
for the code that changed, then that's a whole different question because it
solves the need to run batch to find out if the code is broken." A replay
that day on the 127 file change a red batch tested had the agent pick 324
tests, and both files the full run failed were among them.

Shown one recommendation for each open question, Robert said "Accept all
eleven". For this record: the agent runs tests only, never lint or format;
an agent out of time gets a note that says so and lists what it picked and
did not run, which is not a red; and one agent starts for every landing,
with no rule that skips it.

## Options Considered

- **Keep ADR-0034 as it is.** A lone change is never checked. Not chosen.
- **Skip the agent by rule for changes such as documents.** A rule about
  file kinds is a script that picks, which ADR-0034 turned down, and Robert
  chose one agent for every landing. Not chosen.
- **Start one check agent for every clean landing, told about one change
  when the work landed alone and about both when it did not.** Chosen.

## Decision

1. **Every clean landing.** The check part no longer returns early when
   nothing landed since the work's base. ADR-0034's other decisions hold:
   the check runs on a thread of its own after the answer, a landing the
   merge agent combined is not checked again, and there is one try.
2. **Alone.** When the work's base is the shared commit it landed on, the
   agent is told about the one change, `git diff <base> <work>`, and runs
   only the tests that change could break, or none when it can break none.
   Its note says "Landed alone on" that commit in place of "Landed since its
   base".
3. **Tests only.** Both prompts tell the agent to run tests only, and to
   skip lint, format and every other check that is not a test.
4. **What it picked.** The agent is given a file in `LANDFALL_TESTS`, beside
   its folder. Before it runs a test it writes `picked <command>` there for
   each test it picked, and after each test `passed <command>` or
   `failed <command>`. When it runs past the owner's limit (ADR-0034
   Decision 4, set with `--agent-limit`), the note says it ran out of time,
   lists each test it ran with passed or failed, and lists each test it
   picked and did not run. Running out of time is no red, but each test the
   list says failed is still reported as a red, as ADR-0035 says, with
   nothing printed. The file is removed with the folder.

## Rationale

The core already hands every clean landing to the check, so the change is to
stop turning half of them away. The agent reads the repository and picks the
tests, which keeps Landfall free of any language or database. A file the
agent writes as it goes is the one way to learn what it picked once it has
been stopped, since its JSON answer comes only at its end.

## Architecture Alignment

- **The core and its points**: conforms. Nothing in the core changes.
- **One way in and out of each body of data**: conforms. The note passes
  through `GitWork`; the list file is the merge part's own, like its folders.
- **The rules the architecture review holds**: conforms. The scenarios are
  tested through the real server against a local bare remote, in SHA-1 and
  SHA-256, with a stand-in `claude`.

Builds: Linux x86_64 and Mac arm64. The check agent is meant for the Mac,
where the server runs; on Linux it starts only where `claude` is installed
and signed in.

## Acceptance Criteria

- AC-1 (LAND-77 S1, S3): a hand-in whose base is the newest shared commit
  lands, is answered while its check agent runs, gets a note listing the
  tests that agent ran, and a test it found failing is announced as a red.
- AC-2 (LAND-77 S2): a hand-in on new work is checked together with that
  work, as ADR-0034 says.
- AC-3 (LAND-77 S4): an agent that runs no test leaves a note that lists none.
- AC-4 (LAND-77 S5, S6): without `claude` nothing is noted; a combined
  landing is not checked again.
- AC-5 (LAND-77 S7): ten hand-ins in the same seconds are each answered
  while every one of their check agents still waits.
- AC-6: an agent stopped at its limit leaves a note with what it ran and
  what it picked and did not run, and each test it saw fail is a red.

## You Are Done When

- AC-1 to AC-6: `crates/landfall/tests/remote.rs` passes in
  `cargo test --workspace --locked`, in SHA-1 and SHA-256.

## Falsifiability

If check agents on lone landings run most of a repository's tests, or most
of them run out of time on Korium once agents start in a built copy
(LAND-56), this record is revisited with the counts, as Robert's R4 asks.
