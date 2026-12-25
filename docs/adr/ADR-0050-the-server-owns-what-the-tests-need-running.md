# ADR-0050: The server owns what a repository's tests need running, in one folder of its own, and takes it down only on stop

## Status

Accepted, December 20, 2026 (LAND-91). Replaces ADR-0045 Decision 2, and revises ADR-0039 and ADR-0040.

Replaced December 25, 2026 by ADR-0055 (LAND-99): runners clear the landings that wait, with no database and no check agent.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added.
- **R3 (one way in and out of each body of data)**: conforms. The folder for what the tests need is a worktree of the merge part's own store, beside its copies, and only that part touches it.
- **R4 (the simplest thing that meets the results)**: conforms. Landfall still knows no language and no database. It runs two more lines a setup agent learned, in a folder that never moves.

## Context

Robert, December 18, 2026: "make sure that the Landfall workers have a
substrate they can keep testing against so they don't have to rebuild it.
So it comes up once if it's down, and they use it for tests".

ADR-0045 (LAND-84, 0.3.9) met that by telling the setup agent to bring up
what the tests need inside the one line that makes a folder ready. That
made the database belong to a folder. Korium names each test stack after
the folder it is started from. Folders come and go, and nothing in Landfall
took a stack down. By December 20, 2026, two stacks had been left running
by setup agents' trial folders, and the same leak was open wherever a copy
is taken away: a check that fails or runs out of time, a merge agent's
second copy, and a server that is stopped.

Robert, December 20, 2026: "interesting, this doesn't seem like a: oops
let's patch this to bring down the stack, it feels more like a: oops we
misdesigned it". Asked whether each server should own one substrate for its
repository, brought up when the server starts and taken down when it stops:
"yep, this makes more sense. why would it not make sense?" Asked whether
Landfall takes it down on `landfall-server stop` or never: "yes it should".
Shown the shape below: "yes".

## Options Considered

- **Take the stack down after the setup agent's trial.** It closes one of
  four leaks and leaves the cause. Not chosen.
- **Landfall gives each repository a name for its stack, and the folder
  line uses it.** The repository's own scripts would need a way to take a
  name, and ports, from outside. Korium has one, but a repository need not.
  Not chosen.
- **Take it down each time the server stops for any reason.** A server
  stops at every update, so the database would be rebuilt each time, which
  is what Robert asked to avoid. Not chosen.
- **The server keeps one folder of its own, whose path never changes, and
  brings up and takes down what the tests need only there.** A repository
  that names its stack after a folder then has one name for good, with no
  change to its scripts. Chosen.

## Decision

1. **Three lines.** The setup agent learns `setup`, which makes a folder
   ready and must not start, stop or empty anything the tests need running;
   `up`, which brings that up only when it is down and leaves it running;
   and `down`, which takes down what `up` brought up and nothing else. Each
   is empty when the repository has no need of it. All three are saved with
   the files they were learned from.
2. **One folder.** The merge part keeps `merge.services` beside
   `merge.git`, a worktree of its store. `up` runs only there, brought to
   the commit the agent works at: when the server starts, and before each
   merge or check agent. Two agents never run it at once.
3. **The environment travels.** What `up` exports is the environment
   `setup` starts from in the agent's folder, and so the environment the
   agent has. A folder needs no stack of its own.
4. **Kept across restarts.** Nothing takes anything down when the server
   restarts or is updated.
5. **Down on stop.** `landfall-server stop`, the owner's own command, runs
   `down` in that folder, whether or not a background server was running,
   and says whether it worked.
6. **The trial cleans up.** The setup agent is told to try `up` and then
   `down` in its own folder, so its trial leaves nothing running and `down`
   has run once before it is saved.
7. **Learned again.** A setup saved by an earlier Landfall has no `up` of
   its own, so its mark no longer counts and a setup agent is asked again.

## Rationale

What the tests need now has one owner, the server, and one life, from the
first start to the owner's stop. No folder owns it, so taking a folder
away leaves nothing behind. The repository still says how, and a setup
agent still reads it.

Two things are left as they are and are known. A merge agent can run
beside a check agent, so the two can use the one database at once; in
Korium's 16 landings of December 19 and 20 no merge agent ran. And `down`
is a line a model wrote: it could name something that is not Landfall's.
It runs only in the server's own folder, and only after the setup agent
has run it once there.

Stacks left running by 0.3.9 to 0.3.13 are not hunted down. They are the
owner's to remove.

## Architecture Alignment

- **The core and its points**: conforms. Nothing in the core changes.
- **One way in and out of each body of data**: conforms.
- **The rules the architecture review holds**: conforms. The scenarios are
  tested through the real server against a local bare remote, in SHA-1 and
  SHA-256, with a stand-in `claude`.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1 (LAND-91 S1, S3): what the tests need is brought up only in the
  server's own folder, through a first check, a second check, a merge
  agent and a restart, and never in an agent's folder.
- AC-2 (LAND-91 S2): an agent in a copy has the environment `up` left.
- AC-3 (LAND-91 S4): a restart takes nothing down.
- AC-4 (LAND-91 S5): `landfall-server stop` runs `down` in that folder.
- AC-5 (LAND-91 S7): a repository that needs nothing running hands its
  agent nothing, as before.
- AC-6: a setup saved by an earlier Landfall is learned again.

## You Are Done When

- AC-1 to AC-5: `a_merge_or_check_agent_starts_in_a_copy_already_built`
  passes in `cargo test --workspace --locked`, in SHA-1 and SHA-256.
- AC-6: `a_repository_is_set_up_once_and_every_agent_starts_set_up` passes
  there too.
- LAND-91 S6, the trial that leaves nothing running, is words a real agent
  reads. It is shown on Korium and written on the issue.

## Falsifiability

This record is wrong if a test stack is found running that no server owns,
on a machine that has only run this version or a later one, or if a
database test fails in an agent's folder because it could not reach what
`up` brought up from the server's folder. Either is brought to Robert.
