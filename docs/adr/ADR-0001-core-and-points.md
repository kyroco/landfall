# ADR-0001: The core knows only the flow, and every part plugs in through a declared point

## Status

Accepted, December 7, 2026 (LAND-1).

## Principle Alignment

- **R1 (the core names no part)**: conforms. This record is where R1 comes from: the core depends on nothing but Rust's standard library.
- **R2 (every job is a declared point with a stand-in)**: conforms. Seven traits, seven stand-ins.
- **R3 (one way in and out of each body of data)**: conforms. Only `GitWork` touches the repository and only `ResultStore` touches the kept results.
- **R4 (the simplest thing that meets the results)**: conforms. One trait per job in the brief and no more; no plug-in loader, no registry file.

## Context

Landfall lands agents' work with no waiting line: it takes work in, merges it
onto the shared branch, looks up the results of checks by the exact files each
check read, and lands the work or tells the agent. Seven jobs sit around that
flow: doing the git work, copying landed work out, keeping results, giving an
agent its files, running a check, telling an agent news, and taking requests.
Each has a first way of doing it in the brief of the project "Landfall 1:
agents land on Masthead with no line", and each could be done another way
later.

Robert, on how it is built: "I want you to follow the Kyroco engineering design
patterns. Everything you write should be pluggable not one core piece
intermingled with everything else." Kyroco's rule, in its
`docs/architecture.md`, is that the core never names an extra part, and parts
register through points the core declares.

## Options Considered

- **One crate, a module per part.** Simple to start, but nothing stops the
  flow from calling a part's insides, so "the core names no part" would rest on
  review alone. Not chosen.
- **A plug-in loader that finds parts at run time.** Lets a part be added with
  no rebuild, which nobody has asked for, at the cost of a loader, a file
  format and failure cases of its own. Not chosen.
- **A core crate of traits and the flow, a crate per real part, and the
  program choosing parts when it starts.** The compiler holds the direction,
  and it is the smallest thing Rust offers that swaps a part with no change to
  the core. Chosen.

## Decision

1. The core is the crate `crates/core`. It holds the flow (`flow.rs`), the
   points (`points.rs`) and their stand-ins (`stand_in.rs`).
2. Each of the seven jobs is a trait in `points.rs`: `GitWork`, `CopyOut`,
   `ResultStore`, `AgentFiles`, `CheckRunner`, `NewsDesk` and `FrontDoor`.
   Every trait has a stand-in that keeps everything in memory, and the flow
   runs from start to end on stand-ins alone.
3. The flow takes its parts as one `Parts` value. Whatever builds a program
   chooses each part; the core never does.
4. Each real part is its own crate under `crates/`, depends on the core, and
   fills one point.
5. The core depends on nothing but Rust's standard library, so the compiler
   refuses any line of the core that names a part or a part's library. The
   test `crates/core/tests/core_names_no_part.rs` fails if Cargo resolves any
   dependency for the core (with every feature, on every machine, of every
   kind), or if the compiler read any file outside `crates/core/src` to
   build the core (its own list of the files it read, with links followed).
6. To look up a result, the flow hands the results part a way to ask the git
   part for a path's content in the merged commit, so the results part never
   reads the repository itself.

The implementer writes a test that runs one agent's work through the whole
flow on stand-ins, because a flow that cannot run without a real part would
block every later issue.

## Rationale

The chosen option turns R1 from a review comment into a compile error, with
one small test to keep the core's dependency list empty. Stand-ins let every
later issue build and test its own part while the others are still stand-ins.
The loader was turned down because nothing in the brief needs a part added
without a rebuild.

## Architecture Alignment

- **The core and its points**: conforms. This record is what that section
  describes.
- **One way in and out of each body of data**: conforms. Decision 6 keeps the
  results part off the repository.
- **The rules the architecture review holds**: conforms. Direction is held by
  the compiler and `core_names_no_part.rs`.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: `cargo test --workspace --locked` builds everything and every test
  passes, on Linux x86_64 and on Mac arm64.
- AC-2: With every part a stand-in, one agent starts work, commits a change,
  runs a check, says it is done, and the shared branch moves to a merge commit
  whose parents are the old tip and the agent's commit; the agent hears that
  it landed, and the landing is copied out.
- AC-3: In that run the check runs once, when the agent asks for it; at
  landing its result is looked up and nothing runs.
- AC-4: Adding any dependency to `crates/core/Cargo.toml` makes
  `core_names_no_part.rs` fail and name the line.

## You Are Done When

- AC-1: the Gate on GitHub passes on both machines for the pull request.
- AC-2 and AC-3: `crates/core/tests/flow_with_stand_ins.rs` passes.
- AC-4: `core_names_no_part.rs` passes on the real core, and was seen to fail
  on a copy whose core named a part crate.
- Not done here: any real part, the two programs, and the install.

## Falsifiability

If adding or swapping a real part needs a change to `flow.rs` beyond a new
request the brief asks for, the points are drawn in the wrong place, and this
record is revisited. If the core truly needs a library (for example to read
the repository's settings file), this record is revised to name the one
library allowed and why, and the test with it.
