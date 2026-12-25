# ADR-0045: One check agent runs at a time, in a copy whose setup brings up what the tests need

## Status

Accepted, December 19, 2026 (LAND-84). Revises ADR-0040, Decision 2, for check agents, and adds to ADR-0039 and ADR-0042.

Revised December 20, 2026 by ADR-0050 (LAND-91): Decision 2 no longer holds. What the tests need is brought up by a line of its own, in a folder of the server's own, and not by the line that makes an agent's folder ready.

Replaced December 25, 2026 by ADR-0055 (LAND-99): runners clear the landings that wait, with no database and no check agent.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched; it still hands every clean landing to `LandingCheck` on a thread of its own.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added.
- **R3 (one way in and out of each body of data)**: conforms. The copies and the saved setup line stay the merge part's own.
- **R4 (the simplest thing that meets the results)**: conforms. One lock is added, and two agents' instructions gain a few sentences. Landfall still knows nothing about any language or database.

## Context

Robert, December 18, 2026: "if this works, what we could do is make sure
that the Landfall workers have a substrate they can keep testing against so
they don't have to rebuild it. So it comes up once if it's down, and they
use it for tests, so Postgres, Valkey and what ever else we need".

On December 19, 2026, the first Masthead 2.0 run on Korium went through
Landfall 0.3.8. Two reds were opened on tests that had not failed:

- Red 1, 5:24 PM Eastern. The check agent ran a database test before any
  database was up for its folder. The run printed "0 tests, 11 invalid", the
  agent wrote "Environment failure (no Postgres), not a red from the change",
  and Landfall reported it as a red. The same agent then brought Korium's
  test stack up for its folder, and the same test passed.
- Red 2, 5:54 PM Eastern. The check agent ran a test from the wrong folder
  ("run the tests from the umbrella's root"), then from the right one, where
  it passed. Both runs were reported, and the first became a red.

Two workers were shown red 1 at their hand-in, and the foreman gave it to a
worker to fix.

The setup line Landfall had learned for Korium fetched packages and
compiled. It brought nothing up, since the setup agent was never told that
tests may need something running. And ADR-0040 makes one more copy whenever
every copy is in use, so a second check agent at the same time gets a copy
built from nothing (231 seconds on Korium) with nothing running for it.

Robert, December 19, 2026, about 5:55 PM Eastern: "One agent runs db tests
so that there is no conflict and the db stays up. I believe that was the
solution. If you fix that now the right way, test it for the korium run then
learn what works, then land batch release update".

## Options Considered

- **Leave each check agent to bring up what it needs.** That is today, and
  it gave red 1. Not chosen.
- **Landfall starts a database itself.** Landfall would have to know which
  one, how, and on which port, for every repository. ADR-0042 keeps Landfall
  free of any language or database. Not chosen.
- **A second kind of agent that only runs database tests.** Landfall cannot
  tell which tests need a database without reading the repository as an
  agent does. Not chosen.
- **One check agent at a time, in the kept copy, whose setup line brings up
  what the tests need and leaves it up.** Chosen.

## Decision

1. **One at a time.** One check agent runs at a time for a repository. A
   landing whose check finds another running waits its turn, and the log
   says so. The answer to the hand-in never waits, as ADR-0034 says. The
   copy made ready when the server starts is made in that same turn, so a
   check that comes meanwhile waits for it and builds no second copy.
2. **What the tests need.** The setup agent is told to find what the
   repository's tests need running, such as a database or a cache, and the
   repository's own way to bring it up when it is down and leave it running.
   Its line does that, and never takes it down or empties it.
3. **Learned again.** A setup line saved before this record was learned
   without that, so its mark no longer counts and a setup agent is asked
   again at the next start.
4. **The check agent is told how its folder was made ready**, so it builds
   nothing again and runs each test with the same tools.
5. **A run that could not start is not a failed test.** The check agent is
   told that a command that could not run its tests at all, because of its
   folder or of something missing around it, is to be run again the right
   way, and that run is neither listed nor reported. What Landfall does with
   a test reported as failed does not change (ADR-0035).
6. **Merge agents are not changed.** One still takes a kept copy, or one
   more when every copy is in use, since a hand-in waits on it.

## Rationale

A check runs after the answer, so a line of checks holds no agent back; it
only makes a red arrive later. With one check at a time there is one copy
to keep built and one set of what the tests need to keep up, and two checks
never use it at once. The repository says how to bring that up, and the
setup agent reads it, so Landfall still knows no language and no database.

This reverses one line of ADR-0034's Options Considered, which turned down a
line of checks, on Robert's words above.

## Architecture Alignment

- **The core and its points**: conforms. Nothing in the core changes.
- **One way in and out of each body of data**: conforms.
- **The rules the architecture review holds**: conforms. The scenarios are
  tested through the real server against a local bare remote, in SHA-1 and
  SHA-256, with a stand-in `claude`.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1 (LAND-84 S1): while a check agent runs, a second hand-in is answered
  "landed", its check agent has not started, and no second copy is built.
- AC-2 (LAND-84 S2): when the first ends, the second starts in the same
  copy, at its own landing, with no build.
- AC-3 (LAND-84 S3): a setup line saved by an earlier Landfall is learned
  again when the server starts.

## You Are Done When

- AC-1 and AC-2: `a_merge_or_check_agent_starts_in_a_copy_already_built`
  passes in `cargo test --workspace --locked`, in SHA-1 and SHA-256.
- AC-3: `a_repository_is_set_up_once_and_every_agent_starts_set_up` passes
  there too.

## Falsifiability

This record is wrong if, on Korium, a check agent still reports a test that
could not start as failed, or if reds arrive so late behind the line of
checks that a worker has ended before it could hear of its own. Either one
is brought to Robert with the count from the server's log.
