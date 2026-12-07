# ADR-0003: The results of checks are kept in one SQLite file, found by a key of their exact inputs

## Status

Accepted, December 7, 2026 (LAND-4).

Revised December 7, 2026 (LAND-8): the news part keeps its own SQLite file
(ADR-0009), so AC-6 lets it reach SQLite too; every other crate still cannot.
Revised the same day: runs are found by key through the sets of paths each check reads, so every run is kept; an agent's ask is answered from the store; the door check walks every crate.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The results part is the crate `crates/results`; the core still depends on nothing.
- **R2 (every job is a declared point with a stand-in)**: conforms. The part fills `ResultStore` and nothing else.
- **R3 (one way in and out of each body of data)**: conforms. Only `crates/results` opens the file, and a test fails if any other crate can reach SQLite on its own.
- **R4 (the simplest thing that meets the results)**: conforms. Two tables, a key per run and a list of the sets of paths each check reads; no shared database.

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
- **One row per run, its inputs packed in one value, read newest first.** The
  same 57 checks took about 0.3 seconds in a test build, but the time grows
  with every run kept, and capping the runs kept forgets passes the brief
  says are never run again. Not chosen.
- **A key of the exact inputs per run, and per check the few sets of paths
  it reads.** A lookup reads each set's paths now, makes the key, and asks
  for it, so its time follows the number of sets, not of runs. 57 checks
  with 400 runs each over 20 sets take about 0.1 seconds in a test build.
  Chosen.

## Decision

1. The part is `SqliteResults` in `crates/results`, opened on a path the
   program that builds the server chooses. SQLite is built in (`rusqlite`
   with `bundled`), so the install needs no SQLite on the machine.
2. Table `runs`: the check's name, a SHA-256 of its inputs in path order,
   whether it passed, and the end of what it printed. The name and the
   SHA-256 are unique together, so a run with the same inputs replaces the
   one before and becomes the newest. Table `read_sets`: each distinct set of
   paths a check has read. Every run is kept.
3. A lookup reads, for each of the check's read sets, each path once, makes
   the key from what they read now, and asks `runs` for it. The newest match
   is the answer: passed, failed with what it printed, or unknown. At landing the flow
   reads through the git part; when an agent asks for a check, it reads
   through the agent's folder (a new call, `AgentFiles::content`), and a
   check that passed with those inputs is not run again.
4. The core's `CheckRun` gains `printed_last`, and `Known::Failed` carries it,
   so the lander can hand a failure's words to the agents.
5. SQLite is optimized in test builds too, so the timing test measures the
   code and not unoptimized C.

## Rationale

A check reads nearly the same files run after run, so its read sets stay few
while its runs pile up. Looking up by key keeps every pass findable and the
time inside its number, and a path read once per lookup keeps the git part's
work to one read per path.

## Architecture Alignment

- **The core and its points**: conforms. The part is a crate of its own that fills one point.
- **One way in and out of each body of data**: conforms. The results file is reached only through `ResultStore`, and the part never reads the repository: it asks through the `read` the flow hands it.
- **The rules the architecture review holds**: conforms. `crates/results/tests/only_the_results_part_opens_the_file.rs` holds the door.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: A check that passed is answered "passed" for any commit and agent with the same inputs, and nothing runs, at landing or when an agent asks for it.
- AC-2: One input that differs (a file, a folder listing, a missing path now there or the reverse) gives "not known".
- AC-3: A failed check is answered "failed" with what it printed last, and becomes "passed" when run again with the same inputs and it passes.
- AC-4: Every one of 57 checks of a new commit is answered in under one second, with 400 runs kept per check over 20 read sets, and a pass is still found after 400 later runs of its check.
- AC-5: A result kept before a restart is there after it.
- AC-6: A test fails if any crate of the workspace, whatever its name, can reach a SQLite library except through the results part.

## You Are Done When

- AC-1 to AC-5: `crates/results/tests/results_by_inputs.rs` passes.
- AC-6: `crates/results/tests/only_the_results_part_opens_the_file.rs` passes, and was seen to fail on a copy where a crate named `git-part` depended on `rusqlite`.
- Not done here: running a check or noting what it reads (LAND-5), and the time the real git part takes to read a path (LAND-3).

## Falsifiability

If a real check reads so many different sets of paths that its lookup nears
one second, the read sets are the wrong shape, and this record is revisited
with the measured numbers.
