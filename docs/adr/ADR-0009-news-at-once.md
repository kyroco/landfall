# ADR-0009: News reaches an agent at once, with its open wait or its next request, and is kept in one SQLite file

## Status

Accepted, December 7, 2026 (LAND-8).

Revised December 21, 2026 by ADR-0052 (LAND-94): the helper answers the wait and the news of the agent's own checks, and the news of agents near each other is gone. The core keeps only the news of a clash.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core waits for news with Rust's standard library alone, and names no part.
- **R2 (every job is a declared point with a stand-in)**: conforms. `NewsDesk` stays the point for an agent's news; it now keeps and takes news, and its stand-in does the same in memory. The news part fills it.
- **R3 (one way in and out of each body of data)**: conforms. The news kept for agents is a body of data of its own, reached only through `NewsDesk`, and only the news part opens its file. The door check of ADR-0003 lets the news part reach SQLite and still refuses every other crate.
- **R4 (the simplest thing that meets the results)**: conforms. One condition variable in the core, one table in the news part, and no list of each agent's changed files kept apart from what the agent's folder already says.

## Context

After LAND-6 an agent heard news only when it asked "wait for news", which
answered at once, with or without news. LAND-8 asks for four things: an open
wait is answered the moment there is news; news for an agent with no wait
open comes with whatever it asks next, once, and outlives a restart of the
server; a wait with nothing to tell ends at a limit; and two agents changing
files that one check reads are told of each other when either runs it.

## Options Considered

- **Let the news part block while it waits.** Every news part, stand-in
  included, would carry its own waiting code. Not chosen.
- **Keep news only in memory.** Loses news on a restart, which the issue
  forbids. Not chosen.
- **Keep news in the results file.** That file belongs to the results part
  (R3). Not chosen.
- **The core waits; the news part keeps and takes.** The point has two
  calls, `keep` and `take`. The core holds the open waits and wakes them.
  Chosen.

## Decision

1. `Flow::handle` answers with a `Reply`: the answer, and every piece of news
   kept for the agent, taken after the answer is made so that news a request
   makes comes with it.
2. "Wait for news" answers `Answer::News(Vec<News>)` as soon as news is kept
   for the agent, and with an empty list once its limit passes. The limit is
   30 seconds unless the program that builds the flow sets another with
   `Flow::with_wait_limit`.
3. News about another agent's work (a clash, a failed check, a nearby agent)
   is kept through `NewsDesk::keep` and wakes the agent's open wait. News
   about the asker's own request (its landing, or its own clash or failure)
   goes only to the asker's open wait and is kept nowhere, because the
   answer to that request already says it. So no agent is told the same
   thing twice.
4. When an agent's own run of a check read a file it changed, every other
   agent with open work whose folder changed a file that run read is named,
   and both sides are told `News::Nearby { check, with }`, once for each
   check and pair of agents while both works stay open. An agent changed a
   file when its folder holds none of what the shared branch held at any
   point since its work started, so an agent that merged the shared branch
   in is not named for what others landed. The agents nearby are told before
   a run's result is kept, so a run whose news could not be kept runs again.
   Revised December 7, 2026 (LAND-13): a check answered from kept results
   tells them too, from the paths that kept run read, so two agents making
   the same change still hear of each other.
5. The news part (`crates/news`) keeps news in one SQLite file, one row per
   piece of news, taken and deleted in one transaction.

## Rationale

Waiting is part of the flow, not of how news is stored, so it lives once in
the core. Comparing an agent's folder with every commit the shared branch
held since its work started is what "changing a file" means; the flow
already keeps those landings, and reads both sides through `AgentFiles` and
`GitWork`.

## Architecture Alignment

- **The core and its points**: conforms. `NewsDesk` changes its calls; the news part fills it.
- **One way in and out of each body of data**: conforms. A new body of data, the news kept for agents, with `NewsDesk` as its door.
- **The rules the architecture review holds**: conforms. Tests go through the five requests.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: Scenarios 1, 2, 3 and 5 of LAND-8 hold with the stand-ins.
- AC-2: Scenario 4 holds with the news part across a restart.

## You Are Done When

- AC-1: `crates/core/tests/news.rs` passes.
- AC-2: `crates/news/tests/news_kept.rs` passes.

## Falsifiability

If an agent misses news, hears the same news twice, or is told of a nearby
agent that changed no file the check read, this record is revisited.
