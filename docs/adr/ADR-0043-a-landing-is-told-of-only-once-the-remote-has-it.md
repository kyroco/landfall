# ADR-0043: A landing is told of only once the remote has it

## Status

Accepted, December 19, 2026 (LAND-80). Revises ADR-0041, Known limits.

Since December 29, 2026 (LAND-164, ADR-0033), a landing marks no red fixed by itself: the test of the red does. Decisions 1 and 5 and AC-1 say so.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core says only "published"; it names no remote, git or push, and still depends on the standard library alone.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added; the front door tells the flow where the published branch is with one call.
- **R3 (one way in and out of each body of data)**: conforms. Reds are still marked fixed through the news part, and open work kept through the work book.
- **R4 (the simplest thing that meets the results)**: conforms. A short list in memory and one call. No new push and no new fetch.

## Context

The core moved its own copy of the shared branch, then at once marked the
agent's claimed reds fixed, started the check agent and told the agent's
wait. The remote door pushed only after that. When the remote refused the
push, the door took the landing back and answered "refused", but a red
already showed fixed by a commit the remote never had, and a check agent
already ran on it. ADR-0041 wrote this down as a known limit, and Robert
ruled on December 18, 2026, "yes land now, and open an issue".

## Options Considered

- **Push the shared branch before the core answers.** A second push on
  every landing, which ADR-0041 already turned down. Not chosen.
- **Undo what the core did after a refusal.** A started check agent cannot
  be taken back. Not chosen.
- **Hold the news parts behind stand-ins that wait for the push.** The wait
  for news lives in the core, so it could not be held that way. Not chosen.
- **The core holds a landing's news until the front door says where the
  published branch is.** Chosen.

## Decision

1. `Flow::held_until_published` makes a flow that, after a landing, keeps
   it in a list in memory instead of taking it as the fix of its agent's
   reds (ADR-0033, Decision 2), starting its check and telling the agent's wait. The server started on a remote
   builds its flow this way. `Flow::new` still tells of each landing at
   once, so a flow with no remote behind it works as before.
2. The remote door calls `Flow::published` with the remote's shared branch
   after each hand-in's push and at the end of each round. Each held landing
   that branch holds is told of then, in the order they landed, once.
3. A held landing the server's own branch no longer holds was taken back
   after a refusal. It is dropped and never told of, and every other open
   work stops counting it among the landings since it started.
4. A landing whose push failed any other way stays held, and the round whose
   push gets it to the remote tells of it.
5. The reds file that shows a red fixed goes out with the next round's push,
   up to one round after its test passed.
6. While an agent's landing is held, a release of that agent's claims lets
   go of none, so the claims stay with the fix as ADR-0033 says.

## Rationale

The core still names nothing of the remote: "published" is any place the
door puts the shared branch. Holding the news is the only order that never
says something the remote does not show.

## Architecture Alignment

- **The core and its points**: conforms. The core gains one constructor and
  one call; no point changes.
- **One way in and out of each body of data**: conforms.
- **The rules the architecture review holds**: conforms. The scenarios are
  tested through the server against real repositories in SHA-1 and SHA-256,
  with the stand-in ssh and remote hook of LAND-78.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: A landing the remote takes counts as the fix of its agent's red and
  gets one check (LAND-80 S1, S5, S6).
- AC-2: A landing the remote refuses marks no red fixed and gets no check
  agent, alone or with another landing in the same push, and when a merge
  agent combined it (LAND-80 S2, S3, S7).
- AC-3: A landing whose push cannot reach the remote is told of once a
  later round's push gets it there (LAND-80 S4).

## You Are Done When

- AC-1 and AC-2: `the_server_pushes_with_a_key_of_its_own`, AC-3:
  `says_once_why_the_remote_cannot_be_reached`, both in
  `crates/landfall/tests/remote.rs`, pass in both formats.
- `cargo test --workspace --locked` passes.

## Known limits

- The held list is kept in memory. A server stopped while a landing's push
  is failing never tells of that landing after it starts again, though the
  next round still pushes it and answers its agent. Robert ruled, December
  19, 2026, to land with this limit ("Known limit is fine we'll see if it
  happens and deal with it then", on LAND-80).

## Falsifiability

If an agent is answered "landed" and its red does not show fixed by the
next round, or a check agent starts for a landing the remote does not hold,
this must be revisited.
