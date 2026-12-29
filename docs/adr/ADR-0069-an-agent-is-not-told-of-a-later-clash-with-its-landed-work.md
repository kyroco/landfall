# ADR-0069: An agent is not told when later work clashes with its landed work

## Status

Accepted, December 28, 2026 (LAND-146). Revises ADR-0052, Decision 4.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core loses code and gains none.
- **R2 (every job is a declared point with a stand-in)**: conforms. `NewsDesk` loses its `keep` and `take` calls, and so does its stand-in.
- **R3 (one way in and out of each body of data)**: conforms. The news part is still the only part that opens the news file.
- **R4 (the simplest thing that meets the results)**: conforms. No feature is left that reaches no agent.

## Context

When an agent's hand-in clashed, the core kept news of the clash for each
agent whose landed work it met. That news was to be told with the agent's
next request (ADR-0009, ADR-0052 Decision 4). Since ADR-0024, the server asks
the core only when a hand-in opens and when it is done. The news taken when a
hand-in opened was thrown away, and the helper set the news of every answer
to an empty list. So the news never reached an agent (LAND-146).

To deliver it, Landfall would have told an agent, with its next hand-in,
about work of its own that had already landed. That could be hours later,
and the agent would have nothing to do about it.

Asked "Remove the late clash message, or fix it?", Robert answered on
December 28, 2026: "remove it".

## Options Considered

- **Deliver the news** with the agent's next hand-in. About 20 lines in the
  door. Not chosen: the news comes late, about work that has landed, and the
  agent has nothing to do about it.
- **Take it out.** Chosen.

## Decision

1. A clash is told to the agent whose hand-in clashed, with the files and
   the agents whose landed work it met, as before. The agents it met are told
   nothing.
2. The core keeps no news for an agent. These are gone:
   - `News`, and the `keep` and `take` calls of `NewsDesk`;
   - the news in the core's `Reply`;
   - the helper's clash news, and its line in the command line's output.
3. The answer the server writes still carries a `news` field, which the
   server now always leaves empty. So a helper not yet updated still reads
   every answer. The other way round, an updated helper reads news of a kind
   it does not know and passes it over. So an answer an earlier server left
   on the remote, with clash news in it, is still read.
4. The news part no longer makes its `news` table. A news file an earlier
   server made keeps the table and any news in it, but nothing reads it, and
   the server starts on such a file as before. The table is left in place,
   since removing data is the owner's choice.

## Rationale

The news reached no agent, and an agent whose work has landed has nothing to
do about a later clash. The agent that has to act is the one whose work did
not land, and it is already told whom it met.

## Architecture Alignment

- **Leftovers**: conforms. No point, stand-in or table write is left for news
  nobody is told.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: an agent whose hand-in clashes is told the files and whom it met, as
  before.
- AC-2: the server starts on a news file that holds news kept by an earlier
  server.

## You Are Done When

- `cargo test --workspace --locked` passes.

## Falsifiability

This record is wrong if an agent turns out to need news of a later clash with
its landed work in order to act.
