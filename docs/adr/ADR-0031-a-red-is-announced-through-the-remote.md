# ADR-0031: A red reported to the server is announced to every listener through the remote

## Status

Accepted, December 13, 2026 (LAND-62).

Revised December 20, 2026 by ADR-0048 (LAND-88): a report of a check that already has an open red adds its landings and what it printed to that red.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core gains two calls, `report_red` and `reds`, and the plain values `Red` and `KeptRed`; it names no part and uses Rust's standard library alone.
- **R2 (every job is a declared point with a stand-in)**: conforms. Keeping the reds is a job of `NewsDesk`, which gains `keep_red` and `reds`; its stand-in keeps them in memory and the news part keeps them in its SQLite file.
- **R3 (one way in and out of each body of data)**: conforms. The reds are news kept on the server, reached only through `NewsDesk`. The remote door writes them to the remote from its own folder, and the helper reads them into its mirror; neither touches the other's folder.
- **R4 (the simplest thing that meets the results)**: conforms. One table, one ref on the remote written the way the kept results are, and one commit subject on the agent's branch. Landfall starts no agent and writes no fix.

## Context

Work lands with no test at the door (ADR-0029), so the shared branch can be
red for a while. Robert, December 13, 2026: "everyone will be running their
own harness. Is there a way to say (in plain human terms) Landfall will
notify through SSE about a problem it found. Your workflow needs to watch
these events and act on them". Asked where a person decides what gets fixed:
"Nowhere. Why can't the swarm deal with it?" (Korium 13be9fc8).

How it travels, Robert, December 13, 2026, about 6:35 PM Eastern: "I think
it's GitHub only?" and "I might not run cloud agents for a while. So I want
the option of being in the cli first and then test the cloud as Anthropic
improves it", then "Yes" to "GitHub only, no live feed" (LAND-55).

A red is reported by Landfall's own check agent, inside the server
(LAND-58), by an agent that tripped on it, or by the owner after the full
tests before main. Claiming a red, and a fix that marks it fixed, are LAND-63.

## Options Considered

- **A live stream from the server.** Reaches only a listener that can
  connect to the owner's Mac, which a cloud agent cannot without a tunnel.
  Rejected by Robert's ruling above.
- **Each red as news kept per agent, taken once.** On the remote the server
  knows only agents that handed in, so a listener that never handed in would
  hear nothing, and the state could not show a red to anyone. Not chosen.
- **One list of open reds on the server, written to one ref of the remote
  whenever it changes.** Every listener reads the same ref with the git
  sign-in it already has, the way it reads the kept results. Chosen.

## Decision

1. **The call.** `Flow::report_red(Red)` is the one door a red comes in by:
   `Red` holds the failing check's name, what it printed, and the landings
   (shared commits) it was found on. The flow keeps it through
   `NewsDesk::keep_red` with the time it arrived, and hands back the
   `KeptRed`: its number and that time. A report of a check that already has
   an open red is answered with that red and announces nothing new. Landfall's
   check agent (LAND-58) calls `report_red` inside the server.
   `Flow::reds()` hands back every open red, oldest first.
2. **Through the remote.** Anyone who can push a branch reports a red with
   a commit on top of that branch whose subject is exactly `landfall: red` and
   whose body, after one blank line, is JSON:
   `{"check": name, "printed": text, "landings": [commit ids]}`. The server
   takes it in the same round it takes hand-ins, calls `report_red`, and
   answers on `refs/landfall/answers/<branch>` as it answers a hand-in, with
   `{"answer": "reported", "red": number, "check": name}`. A report that
   names no landing is refused, since every listener is told where the red
   was found. A report is answered once, and a stop and start reads the
   answer there.
3. **The announcement.** The server writes every open red to
   `refs/landfall/reds`: a commit with no parent whose one file, `reds.json`,
   is a list of `{"red": number, "check": name, "printed": text,
   "landings": [commit ids], "since": seconds since 1970}`, oldest first. It
   compares the flow's reds with that file each round, so a red reported
   inside the server goes out too, and pushes the ref with the shared branch
   and the answers. A new entry in that file is the one event a red makes.
4. **The listener.** `landfall wait` asks the remote for the reds ref with
   the shared branch, and tells each open red this helper has not told yet, as
   news carrying its number, check, what it printed and its landings. A
   helper with no open work still waits for reds, so a harness that only
   listens hears them.
5. **The state.** `landfall state` shows every open red with how long it has
   been open. Every red is unclaimed until LAND-63 adds claims.
6. **The agent's report.** `landfall red <check>` reports a check that failed
   in this helper's last run of it, with what it printed and the shared
   commit the agent's folder came from. It is refused while the agent's last
   hand-in has no answer, since the report replaces that hand-in on the
   branch. It waits for the server's answer as `done` does.

Landfall starts no agent to fix a red. The listener's own harness fixes it
under its own rules.

## Rationale

The remote is the one place every agent, on the same machine or in the
cloud, already reaches. Writing the whole list each time keeps a late
listener and a restarted server as simple as a first one: the file says
what is open. The time a red was reported is kept on the server, so every
listener sees the same age.

## Architecture Alignment

- **The core and its points**: conforms. `NewsDesk` changes its calls; the news part fills it.
- **One way in and out of each body of data**: conforms. A new body of data, the news kept for agents, with `NewsDesk` as its door. The reds are kept there.
- **The rules the architecture review holds**: conforms. Tests go through the five requests and the command line, on real repositories in SHA-1 and SHA-256.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1 (LAND-62 S1): An agent reports a red; every listening helper hears it
  once, with the check's name, what it printed and its landing, and the
  remote's `refs/landfall/reds` holds it.
- AC-2 (LAND-62 S2): With a red reported and nobody claiming it, `landfall
  state` shows it open and unclaimed, with how long.
- AC-3: Both in SHA-1 and SHA-256 repositories.

## You Are Done When

- AC-1 to AC-3: `crates/landfall/tests/branch.rs` passes in
  `cargo test --workspace --locked` on Linux, through the real server.

## Falsifiability

If a listener misses a red, hears one twice, or sees one the server does
not hold, this record is revisited. If the reds file grows past what a fetch
carries in a second, the closed reds LAND-63 adds leave it.
