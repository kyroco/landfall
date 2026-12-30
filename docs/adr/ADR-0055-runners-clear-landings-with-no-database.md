# ADR-0055: Several runners clear the landings that wait, with what the repository names and no database

## Status

Accepted, December 25, 2026 (LAND-99). Replaces ADR-0034, ADR-0042, ADR-0045, ADR-0046, ADR-0050 and ADR-0053, and revises ADR-0039, ADR-0040 and ADR-0047.

Revised December 25, 2026 (LAND-101): the server raises its own limit on open files when it starts, since macOS gives a background program 256, and what each failing test or check printed is kept in a file beside the store that the log names.

Revised December 28, 2026 (LAND-149): decision 11 no longer holds for the first line. A note of a run now begins "Checked by Landfall after <branch> landed.", since no check agent has run since this record, and Masthead reads both the old words and the new from the release after 2.0.12 (MAST-172). Each test's line keeps its ending.

Revised December 29, 2026 (LAND-160): in decision 3, a command that ends with exit code 77 can say why, in a line that starts with `landfall: cannot run here:`. Landfall keeps the text after that and nothing else the command printed, and shows it to the owner (ADR-0072). An earlier Landfall ignores the line. In decision 4, Landfall also keeps why a run left a test without an answer.

Revised December 29, 2026 (LAND-163): decisions 4, 6, 7 and 8. A test that failed with no landing to blame used to wait, with no red, until the list command named it again. On Korium one waited so through 41 landings, and nobody was asked to fix it. Now the next run takes it again, and it gets a red when it still fails.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core loses one call, `LandingCheck::combined`, and names no part.
- **R2 (every job is a declared point with a stand-in)**: conforms. The runners fill `LandingCheck`, which exists, and its stand-in is unchanged.
- **R3 (one way in and out of each body of data)**: conforms. Where each test last passed is the merge part's own memory, one file in its store beside the setup line, and nothing else reads it. The results that agents share stay with the results part.
- **R4 (the simplest thing that meets the results)**: conforms. The check agent, the rerun proof and the upkeep of a database leave, and one program that runs commands takes their place.

## Context

A hand-in lands in 3 to 4 seconds, but its check waited in a line of one
(ADR-0045), because the tests shared one database. On December 23, 2026,
from 8 PM to midnight Eastern, a typical Korium landing waited 38 minutes
for its result, and 1 in 10 waited over 58.

The check agent also ran tests and nothing else. Korium's main failed its
type check on 27 of the 32 landings of that night, and Landfall said nothing.
Of the 10 reds Korium ever had, 6 came from tests that need a database; 3 of
those were false and 2 came from one mistake in a test file.

Robert, December 24, 2026: "now if we do a runner with no db that means we
can run multiple runners. No database runs for landfall and no substrate for
it simplifies things. db break for up to a day is fine." And: "but keep your
idea from reading the anthropic write up", which is that Landfall remembers
when each test last passed, a landing puts only some tests in doubt, and a
failure points at the landings since that test last passed. December 25, 2026,
asked whether to file the design below: "Yes and get it done".

The design was first replayed on those 32 landings, on an otherwise idle
Mac, with two runners and no database. A typical landing was cleared in 24
seconds and the slowest in 3.2 minutes. The breaks of KOR-63 and KOR-65 were
each traced to the right landing, and running all 895 of Korium's test files
that need no database at seven of the landings showed nothing the runners
had missed.

## Options Considered

- **Two or more check agents.** Each would need a database of its own, and
  each spends a model's time on choosing tests. Not chosen.
- **The whole suite again and again.** Robert ruled that out on December 13,
  2026. Not chosen.
- **Landfall works out which tests a change touches.** Landfall would have to
  know each repository's language (ADR-0042). Not chosen.
- **A swarm of agents that runs the checks.** Finding a break took no
  judgment in the replay, and each agent would build and test the same code
  on the same Mac. Not chosen for finding a break. Fixing one does take
  judgment, so a swarm that divides the fixes among its agents is LAND-100,
  on Robert's word of December 25, 2026.
- **Runners that run what the repository names.** Chosen.

## Decision

1. **The repository says what to run**, in the `[after_landing]` table of
   `landfall.toml`, read from the landing itself. `list` prints test names,
   every one when `$1` is empty, else those that may have changed since the
   commit `$1`. `run` runs the tests it is given. `[after_landing.checks]`
   names commands run whole at every run, such as a type check. With no such
   table, a landing's note says it was not checked, and why.
2. **One run clears every landing that waits.** It is on the newest of them.
   Landings that arrive meanwhile share the next run, so the wait does not
   grow with the number of landings.
3. **Several runners share a run**, two unless the repository says, each in a
   built folder of its own. Landfall starts nothing for the tests and learns
   no way to. A command that ends with exit code 77 says that what it was
   given cannot run on this machine: it is neither passed nor failed.
4. **Memory.** Landfall keeps where each test last passed, which ones fail,
   and which ones a run left without an answer. The next run takes those that
   fail and those without an answer too, whatever landed, each failing one
   alone.
5. **A failure is proved before it is a red.** A group that fails is split in
   halves until each failing test is known by name, and that test runs once
   more alone. If it passes, it opens no red. When a group runs past the
   limit, each of its tests runs alone, so one that never ends silences no
   other, and it counts as failed itself.
6. **A failure is traced.** The test runs on the landings since it last
   passed, halving them, and the landing before the one to blame is run too.
   When it fails even where it last passed, something other than a landing
   changed, and no red opens at that run. A test that nobody named before the
   run is a break of the landings of that run.
   One run traces at most 10 failures, and leaves the rest for the next.
7. **The first run ever blames nobody**, nor does the first run after a
   repository starts to name tests. A test that fails then was failing before.
   When a test or check that failed with no red fails at the next run too, a
   red opens that names only the landing it was seen on, and nobody who broke
   it, so no agent has priority on it (ADR-0076). The server's log says so.
8. **A red ends when its test passes** on a later landing, whoever holds it.
   A test with an open red is run at every run. When somebody closed its red as
   false, it is still run at every run while it fails, and no new red opens
   until it has passed once and failed again.
9. **A repository that can no longer be built is one red**, for making a
   folder ready, traced the same way, and not one for each test. Before that,
   the setup agent is asked again, since a landing may have changed how a
   folder is made ready. A repository that can no longer name its tests is
   one red too, and its checks still run.
10. **Work a merge agent combined is checked like any other landing.** What
    that agent says of its own tests goes to the log and opens no red.
11. **The note keeps its words.** Its first line still says "Checked by
    Landfall's check agent", and each test's line its ending, since Masthead
    reads both.
12. **A stopped server leaves nothing running.** Each command is written down
    while it runs, and the next server ends what is left and does not use its
    folder again.

## Rationale

The line came from the database, so taking the database away takes the line
away. What is given up is known: a break only a database test shows, or only
another build of the repository shows, can sit on the shared branch until the
repository's own full run, up to a day, which Robert accepted.

The first run after an install runs every test named, since Landfall has no
memory yet. On Korium that is about 2.5 minutes on two runners.

A run in which nearly everything fails ends: one group is split at most 24
times, and what is left is said to have given no answer and is run again.

LAND-64 asked for check agents to be kept from running any command while
they read text other agents wrote. No agent does that after a landing now.
The commands the runners run are the repository's own, from the landing, as
its tests already were. The merge agent is unchanged.

## Architecture Alignment

- **The core and its points**: conforms, as R1 and R2 say.
- **The rules the architecture review holds**: conforms. Each scenario is
  tested through the real server against a local bare remote, in SHA-1 and
  SHA-256, with real test scripts.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1 (S1, S4 to S10): `landings_are_cleared_by_runners`.
- AC-2 (S2, S3): there too, with three landings that arrive during a run.
- AC-3 (S11): `a_repository_is_set_up_once_and_every_run_starts_set_up`.
- AC-4 (S12): `a_text_clash_is_combined_by_one_merge_agent`.
- AC-5: a command past its limit is asked to stop, and is a break that hides no other:
  `a_command_past_its_limit_is_asked_to_stop_and_cleans_up_first`.

## You Are Done When

All five pass in `cargo test --workspace --locked`, in SHA-1 and SHA-256, and
a real Korium landing has been cleared by the runners on Robert's Mac.

## Falsifiability

This record is wrong if, on Korium, a typical landing waits more than 5
minutes for its result while workers run, if a red names a landing that did
not break its test, or if a repository's full run finds a break that a named
test shows without a database and the runners passed. Each is brought to
Robert with the landing commit.
