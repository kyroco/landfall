# ADR-0015: Each agent's open work is kept in one SQLite file, and a start keeps commits not handed in as the open work

## Status

Accepted, December 7, 2026 (LAND-20).

Revised December 13, 2026 (LAND-46): decision 5 and AC-3 changed. A start
that finds commits not handed in no longer refuses: it keeps the folder and
takes those commits up as the open work, because a helper started again
after a restart had no other way to hand them in, and the old way out
(`git reset --keep`) lost them.

Revised December 21, 2026 by ADR-0052 (LAND-94): the open work no longer keeps which checks an agent shares with others.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core still depends on nothing but Rust's standard library. It declares one new point and hands its open work to it as plain values.
- **R2 (every job is a declared point with a stand-in)**: conforms. Keeping open work is the point `WorkBook` in `points.rs`, with `StandInWork` keeping it in memory. `crates/work` fills it.
- **R3 (one way in and out of each body of data)**: conforms. The agents' open work is a body of data of its own, the file `work.sqlite` in the server's data folder, reached only through `crates/work`.
- **R4 (the simplest thing that meets the results)**: conforms. The whole of the open work is small (a few agents, a few landings each), so it is written whole on each change, in one transaction, and read once when the server starts.

## Context

Until now the server kept each agent's open work only in memory: the shared
commit it started from, the landings since then, and the checks it was told
it shares with other agents. A restart forgot all of it, so "I am done" was
refused, and "start work" replaced the agent's folder, which lost every
commit the agent had not handed in. The server runs on one machine that is
restarted for updates, so this happens in real use (ADR-0012 named the gap).

## Options Considered

- **Keep open work in the news part's file.** One file fewer, but one part
  would then own two bodies of data. Not chosen.
- **Write one row per change (an agent started, a landing, a check shared).**
  Faster for many agents, but more code for the same result at this size.
  Not chosen.
- **Write the whole of the open work in one transaction on each change, and
  read it back when the flow is made.** Chosen.

## Decision

1. The core declares `WorkBook`: `open_work` hands back every agent's open
   work as last kept, and `keep` keeps all of it in place of what was kept.
   `Landing` and `OpenWork` are plain values in `points.rs`. `Parts` gains
   `work`.
2. `Flow::new` reads the open work from `WorkBook`, so it can fail, and hands
   back a `Result`. The flow keeps the open work after each change: a start,
   a landing, and a check newly found shared between two agents.
3. `crates/work` fills the point with `SqliteWork`, one SQLite file
   (`work.sqlite`) in the server's data folder, three small tables, all
   rewritten in one transaction, so a restart never finds half a change.
4. A check that was running when the server stopped is not kept. The agent
   runs it again.
5. On the agent's machine, "start work" never replaces a folder that holds
   commits not handed in. It keeps the folder and takes those commits up as
   the open work, started from the shared commit the folder was given at, so
   "run checks", "I am done" and "what is the state" work on them, also from
   a helper started again after the old one stopped. The answer says the
   folder holds the agent's commits that are not handed in. When the agent's
   work lands, the helper notes the landed commit as the folder's own, so a
   later start gives a fresh folder.

## Rationale

The flow already held exactly the values a restart needs, so keeping them
through a point changes no rule of landing: work that lands after a restart
lands by the same rules as without one. Refusing the start on the agent's
machine keeps the folder whole without asking the server anything.

## Architecture Alignment

- **The core and its points**: conforms. One new point, one stand-in, one part in its own crate.
- **One way in and out of each body of data**: conforms. `work.sqlite` is reached only through `crates/work`.
- **The rules the architecture review holds**: conforms. Only `crates/landfall` names the new part, in the server program. Tests go through the command line, against a real server started again and real helpers, on SHA-1 and SHA-256 repositories.

Builds: Linux x86_64 and Mac arm64. The part is plain Rust and bundled SQLite.

## Acceptance Criteria

- AC-1: An agent with commits not handed in says "I am done" after the server
  starts again, and its work lands by the same rules as without a restart.
- AC-2: After a restart, "what is the state" shows each agent the same open
  work, landings since it started, and shared checks as before.
- AC-3: "Start work" with commits not handed in keeps the folder and makes
  those commits the open work, also in a helper started again, and they land
  by the same rules as any hand-in on an older shared commit.

## You Are Done When

- AC-1 to AC-3: `open_work_outlives_a_restart_sha1` and `_sha256` in
  `crates/landfall/tests/command_line.rs` pass on Linux.
- AC-3 as revised: `open_work_is_kept_after_a_helper_restart_sha1` and
  `_sha256` in `crates/landfall/tests/branch.rs` pass on Linux.

## Falsifiability

If many agents with long-open work make writing the whole open work on each
change slow, it is changed to write one row per change, with the measured time.
