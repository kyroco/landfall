# ADR-0053: Landfall runs a failed test again before it opens a red, and a passing test ends one

## Status

Accepted, December 21, 2026 (LAND-94). Revises ADR-0032, ADR-0033, ADR-0035 and ADR-0047.

Replaced December 25, 2026 by ADR-0055 (LAND-99): runners clear the landings that wait, with no database and no check agent. Since December 29, 2026 (LAND-163), a test that was failing before a landing no longer goes without a red for good: it gets one at the next run, when it still fails.

The last sentence of decision 4 no longer holds since December 29, 2026 (LAND-164, ADR-0033): when a test still fails on the landing taken to fix its red, the same red stays open and its claim is let go.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core gains one small trait, `Reds`, which it fills itself, and names no part.
- **R2 (every job is a declared point with a stand-in)**: conforms. `LandingCheck` takes `Reds` in place of a call that kept a red, and `NewsDesk` gains one call that marks one red fixed. Both stand-ins fill them.
- **R3 (one way in and out of each body of data)**: conforms. Only the news part writes a red, and only the git part says what a landing holds.
- **R4 (the simplest thing that meets the results)**: conforms. The test runs again in the folder the check already has, with the setup it already has.

## Context

Landfall took an agent's word for a failed test. On the four repositories it
served by December 21, 2026, 4 of the 6 reds were not new breaks (two bad
setups, one path too long, one test that fails now and then), and 5 of the 6
were still open, one of them for a test that passed on the next landing. And
when a merge agent's own test failed, the work landed and only the server's
log said so.

Robert, December 21, 2026, shown these as items 1, 2 and 3: "open an issue
and do 1,2,3".

## Options Considered

- **Tell the check agent to compare with the commit before.** It is still the
  agent's word, and costs tokens for what a program does. Not chosen.
- **Run the whole suite before and after each landing.** Robert ruled out
  running the whole suite again and again. Not chosen.
- **Landfall runs each failed test again itself.** Chosen.

## Decision

1. **A failed test is run again** by the server, in the same folder, with the
   same setup, on the landing. If it passes there, it opens no red.
2. **A test that fails again is run on the shared commit before the landing.**
   If it fails there in the same way, it opens no red, and the note lists it
   as `(failing before this landing)`. If it already has an open red, that red
   takes the landing, as ADR-0048 says.
3. **In doubt, it is a new break.** That is so when the test printed nothing,
   printed something on the landing that it did not print before, ran past the
   limit or could not start, or when the folder could not be set up at the
   commit before. A word that starts with a digit, such as a time or a count,
   is left out when the two are compared, and so is a line number after a
   file's name. A name that holds a digit is kept.
4. **A passing test ends its red.** The check agent is given the command of
   each open red. When it says one passed, the server runs it too, and if it
   passes the red is fixed by that landing, whoever holds it. A landing that
   lacks one the red was seen on, or is one of them, ends nothing. When the
   server sees the test fail, the note says so, and the red takes the landing.
   A landing that was taken to fix a red, since its agent held it, and on which
   the test still fails, opens a new one.
5. **A merge agent's failed test is proved the same way.** The work still
   lands. Its note lists each test the agent ran, and a new break is a red.
   Work combined once more before it lands keeps what was found on it.
6. **When the server cannot run a merge agent's tests again,** the agent's
   word stands, so no break goes unannounced.

## Rationale

A red sends an agent to work, so a false one costs more than running one test
twice. Checks run one at a time, so a landing with a failure takes longer by
up to two more runs of that test and one more setup. A landing with no
failure and no open red takes no longer.

The server now runs commands an agent wrote. The check and merge agents
already have a shell in that folder, so this gives them nothing new. Limiting
that shell is LAND-64, and must cover these runs too. The agents are told to
write no password into a command, since the command is in the log, the note
and the red, and what the setup line exports is set when it runs again.

Two breaks can still open no red. A break that the check of its own landing
missed is old by the next one, so only that landing's note lists it, as
Robert's item 1 asks ("announces only new breaks"). And where the tests share
one database that stays up (ADR-0050), a landing that changes the database
itself leaves it changed for the run before the landing, which can then fail
in the same way. Emptying it between the two runs would cost each repository
a second setup line, so it is left to LAND-96.

## Architecture Alignment

- **The core and its points**: conforms, as R1 and R2 say.
- **The rules the architecture review holds**: conforms. Each scenario is
  tested through the real server against a local bare remote, in SHA-1 and
  SHA-256, with a stand-in `claude` and real test scripts.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: a test the landing broke, or a failing test it added, opens a red.
- AC-2: a test that failed the same way before opens none, and the note says so.
- AC-3: a test that passes when run again opens none, and the note says so.
- AC-4: a landing whose run of an open red's test passes marks it fixed, and an
  agent's claim of a pass that the server does not see marks nothing.
- AC-5: a merge agent's failed test is in the landing's note and opens a red.
- AC-6: a test an agent saw fail before it ran out of time is proved too.

## You Are Done When

- AC-1 to AC-4: `every_clean_landing_gets_one_check_agent` passes in
  `cargo test --workspace --locked`, in SHA-1 and SHA-256.
- AC-5: `a_text_clash_is_combined_by_one_merge_agent` passes there too.
- AC-6: `an_agent_past_its_limit_is_asked_to_stop_and_cleans_up_first` passes
  there too.

## Falsifiability

This record is wrong if a landing breaks a test its agent saw fail and no red
opens, or if a red is marked fixed while its test fails on that landing.
Either is brought to Robert with the landing commit.
