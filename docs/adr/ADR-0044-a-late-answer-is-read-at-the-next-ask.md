# ADR-0044: An answer that comes after done stops waiting is read at the agent's next ask

## Status

Accepted, December 19, 2026 (LAND-82).

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added or changed.
- **R3 (one way in and out of each body of data)**: conforms. The helper still reads the answer ref only through `crates/door/src/branch.rs`.
- **R4 (the simplest thing that meets the results)**: conforms. No timer and no thread: the one look without waiting that state already makes for a taken hand-in now covers this hand-in too.

## Context

`landfall done` waits 2 minutes for the server's answer (ADR-0025). When the
answer came later, the helper never read it unless the agent said done again,
so landed work still looked open and `landfall stop` refused for good. A
hand-in answered 206 seconds late, during a server stall (LAND-81), did this.

Robert, December 18, 2026: "Ok let's do that", to the helper reading a late
answer without the agent saying done again. Robert, December 13, 2026: "yes, I
am not much of a fan of timers if you didn't notice".

## Options Considered

- **Look in the background on a schedule.** Settles the folder with no ask,
  but adds a timer and a thread, which Robert does not want. Not chosen.
- **Look once at each ask that depends on it.** Every place the agent can
  see the result reads the answer first, so the agent never sees stale work.
  Chosen.

## Decision

1. While a hand-in's answer is unread after done stopped waiting, `state`,
   `wait`, `stop`, `start`, `claim`, `red` and `release` each look at the answer ref
   once, without waiting, before they answer. An answer found there is acted
   on as done acts on it: a landing settles the folder and the work is no
   longer open, a taken hand-in is with a merge agent, and a refusal or a
   clash leaves the work open, and done again gives it.
2. Until then `state` says the hand-in is in flight, in its existing words.
   After a landing, `state` names the commit the work landed as, in done's
   words, until work starts again, and `wait` tells of it at once.
3. When the folder holds commits made after the hand-in, the late answer
   changes nothing in the folder: those commits are open work, and the next
   done hands them all in.
4. A helper that was stopped and started again keeps no hand-in, so it reads
   no late answer, as before.

This revises ADR-0025 and extends ADR-0037 Decision 2 to every hand-in.

## Rationale

The answer only matters when the agent asks something that depends on it,
and each of those asks already reaches the remote, so one more look there
costs one read and needs nothing running in between.

## Architecture Alignment

- **The core and its points**: conforms. Nothing in the core or the points changes.
- **One way in and out of each body of data**: conforms. No new body of data.
- **The rules the architecture review holds**: conforms. Tested through the
  command line against the real server and a local bare remote, in SHA-1 and
  SHA-256.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: After a late landing, `stop` passes and takes the folder away (LAND-82 S1).
- AC-2: After a late landing, `state` names the commit the work landed as and shows no open work, `start` begins from the landing, and `wait` tells of it at once (LAND-82 S2).
- AC-3: With no answer yet, `state` says the hand-in is in flight and `stop` refuses (LAND-82 S3).

## You Are Done When

- AC-1 to AC-3: `land82_a_late_answer_settles_the_folder_*` in
  `crates/landfall/tests/branch.rs` passes on Linux and on a Mac, in SHA-1
  and SHA-256.

## Falsifiability

If agents often leave a late-landed folder in place because they never ask
the helper again, a look in the background is weighed again, with the count.
