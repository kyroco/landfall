# ADR-0039: A setup agent learns once how a folder is made ready, and each merge or check agent starts in a folder set up that way

## Status

Accepted, December 17, 2026 (LAND-74).

Revised December 18, 2026 by ADR-0040: the line is learned or checked when the server starts, which also makes the first copy ready.

Revised December 25, 2026 by ADR-0055 (LAND-99): runners take the check agent's place, and the setup starts nothing for the tests.

Revised December 25, 2026 by ADR-0057 (LAND-102): a merge agent's folder is set up before the work is merged in, and a setup that fails no longer stops it.

Revised December 28, 2026 by ADR-0058 (LAND-119): what a failed setup printed goes only into the server's log, and the remote is told only which command failed.

Revised December 28, 2026 by ADR-0071 (LAND-148): the setup agent no longer builds or tries its line. It may only read, look at git history and find programs, and Landfall runs the line.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched.
- **R2 (every job is a declared point with a stand-in)**: conforms. The setup is part of the agent part's own work behind `Merge` and `LandingCheck`; no point is added.
- **R3 (one way in and out of each body of data)**: conforms. The setup line is kept in the agent part's own copy, `merge.git`, and only that part reads it.
- **R4 (the simplest thing that meets the results)**: conforms. One agent and one saved file; Landfall knows nothing about any language.

## Context

Merge and check agents start bare (`--setting-sources ""`), so they are not
given the repository's CLAUDE.md, and each works out from nothing how to set
the repository up. On Korium, December 17, 2026, three of five check agents
that ran Elixir tests used the Mac's Homebrew Elixir instead of the one
Korium requires, which also throws the build away. Robert chose: "D for
sure. that way we look, we set it up once for the server install and done.
When the server restarts or is updated, we check the repo again to make
sure nothing changed." On how to check again: "your proposal is fine and
more effective than mine".

## Options Considered

- **Hand each agent the repository's CLAUDE.md.** Each agent still works the
  setup out, every time. Not chosen.
- **Start agents with the owner's full Claude settings.** Ties Landfall to
  one owner's tools. Not chosen.
- **The owner writes the setup line in `landfall.toml`.** Every repository
  must learn Landfall first. Not chosen.
- **A setup agent reads the repository once, and the server keeps its
  line.** Chosen.

## Decision

1. Before the first merge or check agent after the server starts, the agent
   part looks for a saved setup in `merge.git`. It keeps it when every file
   the setup was learned from is the same on the shared branch; otherwise it
   starts one setup agent (Haiku at high effort, started like the check
   agent), which answers a shell line and the files it read. The line and
   the id of each file are saved.
2. The line runs with `sh` in each merge or check agent's folder before the
   agent starts, and the agent inherits the environment it left. A merge
   agent's commit leaves out every file the line wrote.
3. When the line fails, the agent does not start, and the log names the line
   and the last five lines it printed. When the setup agent fails, agents
   start with no setup until the server starts again.
4. The check agent is told to wait for each test it runs, never to sleep.

## Rationale

The repository already says how it is set up. One agent reading it once
costs one run, where every check agent reading it costs one run each and
guesses wrong. Comparing the files read is the cheapest way to know the
line still holds.

## Architecture Alignment

- **The core and its points**: conforms. Only `crates/merge` changes.
- **One way in and out of each body of data**: conforms. The saved setup
  lives in the agent part's own copy.
- **The rules the architecture review holds**: conforms. The scenarios are
  tested through the server against real repositories in SHA-1 and
  SHA-256.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: The first check agent after the server starts runs in a folder the
  learned line set up, with the environment it left (LAND-74 S1, S2).
- AC-2: After a restart with no file read changed, no setup agent starts
  (LAND-74 S3).
- AC-3: After a file read changed on the shared branch, a restart asks the
  setup agent again (LAND-74 S4).
- AC-4: A failing line starts no agent, and the log names it and what it
  printed (LAND-74 S5).

## You Are Done When

- AC-1 to AC-4: `a_repository_is_set_up_once_and_every_agent_starts_set_up`
  in `crates/landfall/tests/remote.rs` passes in both formats.
- `cargo test --workspace --locked` passes.
- Not done here: keeping built folders and reusing them (LAND-56).

## Falsifiability

If setup agents write lines that fail or leave folders not ready on real
repositories, revisit: the owner may need to correct the line by hand.
