# ADR-0028: The helper says each step while an agent checks and waits

## Status

Accepted, December 13, 2026 (LAND-47).

Revised December 13, 2026 by ADR-0030 (LAND-50): with no rerun, done says one step, that the work was handed in, and no round; state says a hand-in is in flight with no round; and wait no longer says a hand-in in flight takes a landing up. Decisions 4 and 5 stand.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added; the steps are said by the helper and the command line only.
- **R3 (one way in and out of each body of data)**: conforms. The helper reads only what it already holds; the check runner reads only its own environment.
- **R4 (the simplest thing that meets the results)**: conforms. One more kind of line on the socket the command line already reads, and a few fields with defaults.

## Context

In the Vitalaize run (December 12 to 13, 2026, 14 workers, Landfall 0.2.3)
`landfall done` printed nothing for up to 50 minutes while the helper reran
the checks on a moved shared branch, `state` did not say a hand-in was in
flight, `wait` printed one line per check after each landing, `check` did not
say which results were kept, and a check that failed with the wrong tool
version gave no hint of which tool ran.

## Options Considered

- **Keep one answer per request and write steps to the helper's own log.**
  The agent does not read that log. Not chosen.
- **Send each step as its own line on the socket before the answer.** The
  command line prints each as it comes; MCP, which answers a tool call once,
  puts them before the answer's text. Chosen.
- **Name each program a failed check ran, by reading its command text.**
  Built first; after two review rounds it still misread some shell forms
  (a wrapper option with its own value, a `<<` that is not a here-document),
  so it could name the wrong program. Not chosen (foreman's ruling, December
  13, 2026, 1:51 AM Eastern).
- **Give the PATH and locale the check ran with.** Never wrong, and a wrong
  tool version shows in which folder comes first. Chosen.

## Decision

1. Between a request and its answer the helper may send `step` lines. `done`
   sends one for each hand-in (its round, how many checks were kept and how
   many ran, and how long) and one each time the shared branch moved and the
   checks run again on top.
2. While `done` carries a hand-in, `state` gives its round.
3. `wait` gives one line for a move, naming every check that read a changed
   file, and says the hand-in in flight takes it up when one is. With no open
   work it answers at once: the agent's landing, or that there is no work.
4. Each `check` line says kept or ran, and the last line gives the totals.
5. A failed check's output starts with one line giving the PATH, LANG and
   LC_ALL the helper ran it with. The helper's first line says checks run
   with the PATH and locale it started with.

## Rationale

The agent reads only what its command prints, so that is where each step
goes, at the moment it happens.

## Architecture Alignment

- **The core and its points**: conforms. Nothing in the core or the points changes.
- **One way in and out of each body of data**: conforms. No new body of data.
- **The rules the architecture review holds**: conforms. Built for Linux x86_64 and Mac arm64 only.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: `landfall check` says kept or ran for each check and ends with the
  totals; a failed check gives the PATH and locale it ran with.
- AC-2: `landfall done` prints the hand-in, each move and rerun, and the
  landing in order, and `landfall state` in another shell gives the round of
  the hand-in in flight.
- AC-3: `landfall wait` gives one line for a move, and answers at once after
  the agent's own landing.

## You Are Done When

- AC-1 to AC-3: `an_agent_hands_in_and_hears_back_through_its_branch_*` in
  `crates/landfall/tests/branch.rs` passes on Linux and Mac.

## Falsifiability

If agents still report a silent wait longer than one round of checks, a step
is missing, with the report naming where.
