# ADR-0051: A server takes away the lock files a dead one left in its copy of the repository

## Status

Accepted, December 20, 2026 (LAND-87).

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added.
- **R3 (one way in and out of each body of data)**: conforms. Only the server writes in its own copy, and it is the server that clears it, before anything else opens it.
- **R4 (the simplest thing that meets the results)**: conforms. Files are removed by their ending in one folder at one moment. Nothing waits, retries or keeps a list.

## Context

A hand-in was refused three times with "could not move the shared branch:
Could not lock packed refs": once on Robert's Mac on December 19, 2026,
once in the batch run for the first release candidate on Linux on
December 20, and once on purpose that afternoon, in a loop of the same
test with git's trace of every git program it started.

The first guess, fixed in 0.3.12, was git's own upkeep after the server's
start-up fetch. The trace showed it wrong: that upkeep ran in the
foreground for 1 to 3 milliseconds and held no lock, and no git program
was in the server's copy when the hand-in was refused.

The failed run's folder showed the cause. Two empty files were in the
server's copy, `packed-refs.lock` and `refs/notes/landfall.lock`. The log
showed the server had been ended while it wrote a check agent's note. The
git library takes those locks to write, and a process that is ended cannot
give them back. After the restart every note failed on the first and every
landing on the second, for good.

So a server that is ended in the middle of a write, by a crash, a kill or
a power cut, refused every hand-in from then on until a person removed the
files.

The same loop showed a second fault of the same family. A server ended
while its setup agent ran leaves that agent's folder in the machine's
temporary folder. A later server that gets the same process id cannot make
its own, its setup agent fails, and every agent then starts with no setup
until the next start.

## Options Considered

- **Wait longer for the lock.** The library already waits a second. A lock
  no process holds is never given back. Not chosen.
- **Retry the write.** The same. Not chosen.
- **Have the server take the lock files away as it starts.** Only the
  server writes in its copy, and at that moment it has written nothing
  yet, so any lock there is a dead server's. Chosen.

## Decision

1. As it starts, before it reads or fetches anything, the server removes
   every file ending in `.lock` under `refs` in its own copy of the
   repository (`repo.git`), and `packed-refs.lock`, and says how many it
   took away when there were any.
2. Two servers started in one clone is not a way Landfall is run, and
   nothing here makes it one.
3. The folder a setup agent works in passes over a name that is in use, as
   a check agent's folder does since ADR-0047.

## Rationale

The lock files are how the git library keeps two writers apart. With one
writer, a lock found at the start says only that the last writer died. To
remove it is the only way on, and the server is the one that knows.

## Architecture Alignment

- **The core and its points**: conforms. Nothing in the core changes.
- **One way in and out of each body of data**: conforms.
- **The rules the architecture review holds**: conforms. The scenario is
  tested through the real server against a local bare remote, in SHA-1 and
  SHA-256.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: with `packed-refs.lock`, the shared branch's lock and the notes'
  lock left in the server's copy, the server starts and writes the notes
  of the checks it runs again.
- AC-2: with the same locks left, a hand-in made after that start lands,
  and is not refused.
- AC-3: a server that finds no lock in its copy starts as before and says
  nothing about locks.

## You Are Done When

- AC-1 and AC-2: `a_check_the_server_stopped_before_it_finished_is_run_again`
  passes in `cargo test --workspace --locked`, in SHA-1 and SHA-256.
- AC-3: `says_when_a_newer_landfall_is_out` passes there, since it reads
  everything the server says before it serves.

## Falsifiability

This record is wrong if a hand-in is refused again with "Could not lock
packed refs" on a server of this version or later. The server's copy is
then looked at before anything is removed, and what is found is brought to
Robert.
