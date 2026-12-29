# ADR-0052: The helper alone answers checks, the state and the wait for news, and the core only starts work and lands it

## Status

Accepted, December 21, 2026 (LAND-94). Revises ADR-0009 and ADR-0015.
Decision 4 revised by ADR-0069: an agent is no longer told of a later clash
with its landed work.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core loses code and gains none.
- **R2 (every job is a declared point with a stand-in)**: conforms. `ResultStore` and `CheckRunner` stay declared in `points.rs`, since the helper asks them, and leave `Parts`, since the flow does not.
- **R3 (one way in and out of each body of data)**: conforms. No door changes.
- **R4 (the simplest thing that meets the results)**: conforms. One way to run a check is left, where there were two.

## Context

The core could answer five requests, from the time when the helper sent each
one to the server. Since ADR-0024 and ADR-0025 the helper talks only to the
repository's remote, so the server asks the core for two of them: start work
and I am done. The other three, with the news of agents near each other, the
open waits and the lookup of kept results, were reached only by tests.

Robert, December 21, 2026: "If the helper can use the code then make it do
so, if its own check is good enough, then delete."

## Options Considered

- **Make the helper use the core's code.** The helper would need a whole flow
  of its own, with a git part and a work book it has no other use for. What the
  core's check did beyond the helper's was to tell agents of each other when
  both change files one check reads, and that needs a look into every agent's
  folder, which are on machines the server cannot see. Not chosen.
- **Delete it.** Chosen. The helper's own check already looks a check up in
  the results kept on the remote, runs only what is not known, sends each run
  with the next hand-in, and tells its agent when a landing changed what its
  checks read.

## Decision

1. The core answers two requests, start work and I am done.
2. The lookup and run of checks, the state, the wait for news, and the news of
   agents near each other leave the core, the wire, the news part and the work
   book.
3. The flow holds no results part and no check runner. The server's stand-in
   runner, which ran nothing, is gone.
4. News of a clash still comes with the agent's next hand-in, once. (Revised
   by ADR-0069: that news is no longer kept or told.)

## Rationale

Two ways to run a check can drift apart, and only one was used. An agent sees
no difference: no answer it can get today changes.

## Architecture Alignment

- **Leftovers**: conforms, and repairs a break of it. No point, stand-in or
  news for a request nobody sends is left.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: work is taken in, merged and landed, and a clash is told to both
  sides, as before.
- AC-2: a listed check runs in the agent's folder and is known again by what
  it read, as before.

## You Are Done When

- `cargo test --workspace --locked` passes.

## Falsifiability

This record is wrong if an agent is found that asked for a check, the state
or news and got a different answer than before.
