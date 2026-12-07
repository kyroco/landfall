# ADR-0002: The results of checks are kept in one SQLite file, one row per run

## Status

Accepted, December 7, 2026 (LAND-4).
Revised the same day: at most 200 runs kept per check, an agent's ask answered from the store, and the door check walks every crate.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The results part is the crate `crates/results`; the core still depends on nothing.
- **R2 (every job is a declared point with a stand-in)**: conforms. The part fills `ResultStore` and nothing else.
- **R3 (one way in and out of each body of data)**: conforms. Only `crates/results` opens the file, and a test fails if any other crate can reach SQLite on its own.
- **R4 (the simplest thing that meets the results)**: conforms. One table, one row per run, a plain scan newest first; no index of paths and no shared database.

## Context

Landing is a lookup only if a check's result, once known, is found again for
any commit and any agent whose files read the same. The brief names one SQLite
file on the server as the first way to keep results, and asks that every check
of a new commit be answered for Masthead's 57 checks in under one second
(LAND-4, scenario 4). A failed result must hand back what the check printed
last (scenario 3), which the core's `Known` and `CheckRun` did not carry.

## Options Considered

- **A row per input, joined to its run.** Plain SQL, but a lookup reads one
  row per input: 57 checks with 200 kept runs of 50 inputs took about 0.4
  seconds in a test build. Not chosen.
- **One row per run, its inputs packed in one value in path order.** A lookup
  reads one row per kept run and stops at the first input that differs.
  The same 57 checks take about 0.3 seconds in a test build and 0.03 in a
  release build. Chosen.
- **An index from each path and content to the runs that read it.** Faster
  for very long histories, but nothing measured needs it. Not chosen.

## Decision

1. The part is `SqliteResults` in `crates/results`, opened on a path the
   program that builds the server chooses. SQLite is built in (`rusqlite`
   with `bundled`), so the install needs no SQLite on the machine.
2. One table, `runs`: the check's name, the packed inputs, a SHA-256 of them,
   whether it passed, and the end of what it printed. The check's name and
   the SHA-256 are unique together, so a run with the same inputs replaces
   the one before and becomes the newest.
3. A lookup reads the check's runs newest first, asks for each path once,
   and answers from the first run whose every input reads the same now:
   passed, failed with what it printed, or unknown. At landing the flow
   reads through the git part; when an agent asks for a check, it reads
   through the agent's folder (a new call, `AgentFiles::content`), and a
   check that passed with those inputs is not run again.
4. At most 200 runs are kept for each check, and the oldest go first, so a
   lookup's time has a ceiling however long the history grows. A file that
   goes back to a state older than that simply runs its checks again.
5. The core's `CheckRun` gains `printed_last`, and `Known::Failed` carries it,
   so the lander can hand a failure's words to the agents.
6. SQLite is optimized in test builds too, so the timing test measures the
   code and not unoptimized C.

## Rationale

The packed row is the smallest change that put the timing well inside its
number with room for a slower machine. The scan stays a plain loop that
anyone can read, and a path read once per lookup keeps the git part's work to
one read per path.

## Architecture Alignment

- **The core and its points**: conforms. The part is a crate of its own that fills one point.
- **One way in and out of each body of data**: conforms. The results file is reached only through `ResultStore`, and the part never reads the repository: it asks through the `read` the flow hands it.
- **The rules the architecture review holds**: conforms. `crates/results/tests/only_the_results_part_opens_the_file.rs` holds the door.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: A check that passed is answered "passed" for any commit and agent with the same inputs, and nothing runs, at landing or when an agent asks for it.
- AC-2: One input that differs (a file, a folder listing, a missing path now there or the reverse) gives "not known".
- AC-3: A failed check is answered "failed" with what it printed last, and becomes "passed" when run again with the same inputs and it passes.
- AC-4: Every one of 57 checks of a new commit is answered in under one second, with as many runs kept as the part ever keeps.
- AC-5: A result kept before a restart is there after it.
- AC-6: A test fails if any crate of the workspace, whatever its name, can reach a SQLite library except through the results part.

## You Are Done When

- AC-1 to AC-5: `crates/results/tests/results_by_inputs.rs` passes.
- AC-6: `crates/results/tests/only_the_results_part_opens_the_file.rs` passes, and was seen to fail on a copy where a crate named `git-part` depended on `rusqlite`.
- Not done here: running a check or noting what it reads (LAND-5), and the time the real git part takes to read a path (LAND-3).

## Falsifiability

If checks run again often because a file went back to a state older than the
newest 200 runs, the cap is too small, and an index of paths (the third
option) is revisited with the measured numbers.
