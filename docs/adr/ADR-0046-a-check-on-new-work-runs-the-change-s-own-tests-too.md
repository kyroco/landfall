# ADR-0046: A check on new work also runs the tests the change alone could break

## Status

Accepted, December 19, 2026 (LAND-85). Revises what the check agent is told in ADR-0034 and ADR-0042, Decision 2.

Replaced December 25, 2026 by ADR-0055 (LAND-99): runners clear the landings that wait, with no database and no check agent.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added.
- **R3 (one way in and out of each body of data)**: conforms. Nothing about data changes.
- **R4 (the simplest thing that meets the results)**: conforms. One sentence of the check agent's instructions changes, and nothing is added.

## Context

Since ADR-0042 every clean landing gets a check agent. One that landed alone
is told to run the tests its change could break. One that landed on top of
work that landed since its base is told to run "only the tests that the two
changes could break together ... not a test that only one of the changes
touches", which ADR-0034 wrote when a check started only on new work.

So a change is checked less when other work lands first. On December 19,
2026, on Korium, KOR-997 removed the old name reader from code, services and
docs, and landed at 9:29:41 PM Eastern on top of other work. Its check agent
ran two tests of the site and no Elixir test.

Robert, December 18, 2026: "if the Landfall agents are capable of running
targeted database tests just for the code that changed, then that's a whole
different question because it solves the need to run batch to find out if
the code is broken."

Robert, December 19, 2026, about 9:40 PM Eastern, asked "Should a check on
new work also run the tests the change alone could break?": "Yes. Let's file
and fix".

## Options Considered

- **Leave it.** A change's own tests are run by Landfall only when it lands
  alone. Not chosen.
- **Two check agents for a landing on new work, one for each question.**
  Twice the agents for the same landing. Not chosen.
- **One agent, told to run both: the tests the work's own change could
  break, and the tests the two changes could break together.** Chosen.

## Decision

1. A check agent for a landing on top of work that landed since its base is
   told to run the tests the work's own change could break, and the tests
   the two changes could break together.
2. It is still told not to run the whole suite, and not to run a test that
   only the work landed since its base could break, since that work had a
   check of its own.
3. When the work's own change can break no test, it runs only the tests the
   two could break together, or none.
4. A landing that landed alone is checked as ADR-0042 says.

## Rationale

Every landing now gets the same check of its own change, whether or not
other work landed first, and a landing on new work gets the check of the two
together on top. The work that landed before is not checked twice.

## Architecture Alignment

- **The core and its points**: conforms. Nothing in the core changes.
- **One way in and out of each body of data**: conforms.
- **The rules the architecture review holds**: conforms. No test is added,
  since what changes is the words a real agent reads, which the stand-in
  `claude` ignores, and this repository tests no wording.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1 (LAND-85 S1): on a real repository, a hand-in whose change could
  break tests the other landed work does not touch lands on top of that
  work, and its check agent's note lists those tests.
- AC-2 (LAND-85 S2): `every_clean_landing_gets_one_check_agent` still passes.

## You Are Done When

- AC-1: seen in the server's log or in a note on a real landing, and written
  on LAND-85.
- AC-2: `cargo test --workspace --locked` passes, in SHA-1 and SHA-256.

## Falsifiability

This record is wrong if check agents on new work start to run out of their
time limit, or if they still skip the tests of the work's own change. Either
is brought to Robert with the counts from the server's log.
