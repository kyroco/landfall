# ADR-0034: After a clean merge on top of new work, one check agent runs the tests the two changes share, and notes what it found on the landing

## Status

Accepted, December 13, 2026 (LAND-57, split from LAND-52).

Revised December 13, 2026 by ADR-0035 (LAND-58): Decision 8 now reports each failed test as a red.

Revised December 18, 2026 by ADR-0042 (LAND-77): Decision 2 no longer holds. Every clean landing gets one check agent, and one that landed alone is told about its one change.

Revised December 19, 2026 by ADR-0046 (LAND-85): the agent on new work also runs the tests the work's own change could break.

Revised December 19, 2026 by ADR-0047 (LAND-86): a landing the merge agent combined gets a note saying it was not checked again, and a check is no longer one try when the server stops during it.

Replaced December 25, 2026 by ADR-0055 (LAND-99): runners clear the landings that wait, with no database and no check agent.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core gains one point, `LandingCheck`, and two calls on `GitWork`, `note` and `notes`; it names no part and uses Rust's standard library alone.
- **R2 (every job is a declared point with a stand-in)**: conforms. `LandingCheck` is declared in `points.rs` with `StandInLandingCheck`, which checks nothing. The server uses the stand-in when `claude` cannot start, as it does for the merge step.
- **R3 (one way in and out of each body of data)**: conforms. The note is the repository's data, so only the git part writes it (`GitWork::note`) and hands it out (`GitWork::notes`, then `GitWork::pack`). The check agent's copy is the merge part's own `merge.git`, fed by packs as ADR-0032 says. The remote door pushes the notes from its own copy.
- **R4 (the simplest thing that meets the results)**: conforms. One agent per landing that needs it, started on a thread after the landing, one try, and the record in a git note. No line of checks, no pool, no script that picks tests.

## Context

ADR-0029 lands every hand-in that git merges as text, with no check at the
door. When others landed since the hand-in's base, the two changes merge as
text and can still break each other, and nobody has run them together. In the
Kyroco replay of December 13, 2026, two hand-ins each added the same tool to a
list, both passed alone, and together a count test went red.

Robert, December 13, 2026: "What we can't do is continuously run the whole
tests suite to say: yep", and "a swarm of agents could figure out which test
to actually run, not just run the harness constantly". Asked "Can Landfall's
server start agents on your Mac that run the tests of code other agents
handed in?", he answered "Yes of course". Asked if Haiku on high is right for
the swarm: "Yes", and later the same day: "Haiku has to be on high at all
times." On a hand-in with nothing landed since its base: "If the code merges
cleanly there's nothing to do."

The December 13 design session record proposed the shared record in git: what
two changes do to each other is a note on the landing commit. Robert has not
ruled on that form; LAND-52's scenario asks for it.

What the log counts was settled by the foreman on LAND-57, December 13, 2026,
from Robert's scoreboard for this design, "how many tests ran and did anything
run the full suite": the tests the agent ran out of the tests it counted in the
repository, not the checks in `landfall.toml`, which on Vitalaize are 4 and
would hide a run of the whole suite.

## Options Considered

- **Run the checks in `landfall.toml` after each landing.** The harness
  running all the time, which Robert ruled out. Not chosen.
- **A script that picks tests by the files they read.** On Kyroco it still ran
  992 of 1,762 test files per landing (December 7 replay), and Robert called a
  script "a sledge hammer to a nail". Not chosen.
- **The flow decides, and one Haiku agent picks and runs the tests after the
  landing, writing its record as a git note on the landing commit.** Chosen.

## Decision

1. **When.** After a hand-in lands by a clean merge, the flow calls
   `LandingCheck::check(agent, onto, work, landed)` on a thread of its own, so
   the landing and its answer never wait for it. A landing the merge agent
   combined is not checked again: that agent already ran the tests around
   the clash.
2. **Only on new work.** The check part brings `onto` and `work` into its copy
   as packs and asks git whether `onto` is in the work's history. When it is,
   nothing landed since the work's base, so no agent starts and nothing is
   noted.
3. **The agent.** Otherwise it makes a folder at the landing commit in the
   system's temporary folder, as the merge agent's folder is made, and starts
   `claude -p` there on Haiku at high effort with the owner's settings, hooks,
   plugins and MCP servers kept out, as ADR-0032 Decision 3 does. Its tools
   are reading and the shell; it has no tool to edit files, and a command
   that starts with `git push` is refused it. The limits of ADR-0032 Decision 4
   hold: they keep a well-behaved agent from pushing by mistake, and are not a
   wall. The prompt, on standard input, names the commits to compare (the
   work's base, the work, and the shared commit it landed on), gives the full
   message of every commit each side brings, and asks it to run only the
   tests the two changes could break together, to change and commit nothing,
   and to report each test as its command and whether it passed, and how many
   tests the repository holds as it counted them.
4. **One try.** An agent that cannot start, runs past 10 minutes, ends with
   an error or answers with no JSON is not replaced; the log says it failed
   and why, and nothing is noted. So does a check whose copy or folder could
   not be made, and a note that could not be written is logged too. The core
   keeps no log, so the check part says each failure itself and hands the
   flow nothing to drop. The landing stands either way.
5. **The note.** The check part writes its record through the git part
   (`GitWork::note`) as a note on the landing commit, on `refs/notes/landfall`, which the remote door pushes with
   the shared branch, so `git fetch origin refs/notes/landfall:refs/notes/landfall`
   then `git log --notes=landfall` shows it to any agent. The note says whose
   work was checked, the commits compared, and each test as its command and
   "passed" or "failed", out of the tests the agent counted. The door pushes
   the notes ref with `+`, since the server is its only writer.
6. **The log.** One line when the agent starts, and one when it ends with the
   tests it ran, each as its command cut to one line of at most 80
   characters and "passed" or "failed", how many of the tests the agent
   counted in the repository that is, how long it took and the tokens it
   used. The total is the agent's own count, not one Landfall checked, and
   the line says so. No line holds the agent's other words, git's own words
   or a file's content (ADR-0032 Decision 7).
7. **Where.** The check part is the merge part, `crates/merge`, which fills
   both `MergeStep` and `LandingCheck`: both start the same agent program in
   folders made from the same copy, and a second crate would copy that code
   or name the first. The door crate already fills three points the same way.
8. Each test the agent found failing is also reported to the server as a
   red, through the same call as `Flow::report_red` (ADR-0031), as ADR-0035
   says.

This revises ADR-0029's "nothing runs" for a clean merge: nothing runs before
the landing, and after it one check agent runs when work landed since the
hand-in's base.

## Rationale

The flow already knows the moment a clean merge lands, so it is the one place
to start the check without making the landing wait. The merge part already
holds a copy fed by packs and a way to start one agent and read its JSON
answer, so the check agent is a second prompt on the same machinery. A git note
is where the next agent already looks, beside the landing message ADR-0029
Decision 4 writes, and it needs no new file format or door.

## Architecture Alignment

- **The core and its points**: conforms. One point added with its stand-in; two calls added to `GitWork`, each with a default for fillers that keep no notes.
- **One way in and out of each body of data**: conforms. The notes are part of the repository and pass only through `GitWork`; the check agent's copy and folders are the merge part's body of data, behind `crates/merge`.
- **The rules the architecture review holds**: conforms. The scenarios are tested through the real server against a local bare remote, in SHA-1 and SHA-256, with a stand-in `claude` on the server's `PATH`, so no model runs in a test.

Builds: Linux x86_64 and Mac arm64. The check agent is meant for the Mac,
where the server runs; on Linux it starts only where `claude` is installed and
signed in.

## Acceptance Criteria

- AC-1 (LAND-57 S1): A hand-in that lands by clean merge on top of work landed
  since its base is answered landed while its check agent still runs; one
  check agent starts on Haiku at high effort, is given the messages of both
  sides, and its record is a note on the landing commit on the remote.
- AC-2 (LAND-57 S2): A hand-in whose base was the shared branch's newest
  commit starts no agent and gets no note.
- AC-3 (LAND-57 S3): The log says each test the agent ran with passed or
  failed, and how many of the tests it counted in the repository that is.

## You Are Done When

- AC-1 to AC-3: `crates/landfall/tests/remote.rs` passes in
  `cargo test --workspace --locked`, in SHA-1 and SHA-256.

## Falsifiability

If check agents run most of the repository's tests, or miss more than 1 real
break in 5 that two changes made together, this record is revisited with the
count, as Robert's R4 asks. If a fresh server's force push of the notes ref
loses notes another server wrote, the push is made to merge them instead.
