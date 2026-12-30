# ADR-0076: The agent whose landing broke a test can take the red over from the fixing agent

## Status

Accepted, December 29, 2026 (LAND-161). Makes one exception to ADR-0033, Decision 1, and to ADR-0056, Decision 2.

Revised December 29, 2026 (LAND-163): in decision 1, a test that goes on failing after its red was closed as false opens no new red (ADR-0055, decision 8).

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core decides who wins a claim, and tells its fixer that a red was taken over. It knows of no process to stop.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added. `Red` says whose landings broke it, `Fixer::fix` can ask what was taken over, `Fixer::let_off` hears of a fix that is dropped, and `NewsDesk::claim_red` is told whose claim it may go over. The stand-ins do the same in memory.
- **R3 (one way in and out of each body of data)**: conforms. Whose landings broke a red is kept with the red, reached only through `NewsDesk`.
- **R4 (the simplest thing that meets the results)**: conforms. One column, and the check that already stops an agent at its time limit. There is no timer and no queue.

## Context

The fixing agent claims a red in the moment it opens, so the agent whose
landing broke the test never had a chance at it. On December 29, 2026 the
fixing agent held a red for more than seven minutes and tried twice without a
fix, while the session that broke the test was told "taken".

The rule was put to Robert that day: "I recommend the submitting agent gets
priority, because it knows what it just changed. The fixing agent would still
start right away, in case that session has already ended. If the submitting
agent claims the failure, the fixing agent stops and hands it over. That needs
no timer, which you've said you don't like. The cost is some wasted
fixing-agent tokens at each handover." Robert answered: "yes fix the other 5,
and figure out the ones you're not sure of".

## Options Considered

- **The fixing agent waits a while before it starts.** It is a timer, and
  nothing is fixed meanwhile when that session has ended. Not chosen.
- **Only the one red is taken from the fixing agent, which goes on with the
  rest.** Its helpers share one folder and one list, so what it did for one
  break could not be told from the rest. Not chosen.
- **The fixing agent is stopped, and starts again on what is left.** Chosen.

## Decision

1. **Whose landing broke it.** A red the runners open keeps the branch names
   of the agents whose landings they blame, read from Landfall's own landing
   messages. When the title of such a message cannot hold the names as they
   are, a `Landfall-Agent` trailer gives each one. A test that goes on failing
   after its red ended without a run that saw it pass opens a red with the same
   names. A red somebody reports names nobody.
2. **Who can take it over.** While the fixing agent works, a claim by any of
   those branches wins over the fixing agent's. The first of them wins, and
   none has priority over a worker that already holds the red. Any other
   claim is answered as before.
3. **Until when.** Once the fixing agent has handed back a fix, the claim
   stays with that fix until its check ends. The core decides under one lock,
   so either the fix lands or the claim wins, never both.
4. **The fixing agent stops** the way it does at its time limit, and nothing
   from that run lands. It starts again at once on the reds it had left. The
   run that was stopped counts as no try at any of its reds.
5. **The agent is told.** In the reds file, `broke_by` lists those branches,
   and `fixer_on` is true only while the red can be taken over. The helper of a
   listed branch then says in `landfall wait` and `landfall state` that
   `landfall claim` takes the red over.

## Rationale

The agent that made the change knows most about it, and may still be there.
Starting the fixing agent at once costs some tokens when it is not needed,
and loses no time when that agent is gone.

## Consequences

- Priority goes by branch name. An agent that lands from one branch and
  claims from another is answered as any other agent.
- A folder that is still being made ready when the claim comes is finished
  first, and the fixing agent then does not start on it.

## Architecture Alignment

- **The core and its points**: conforms. The core still depends on nothing but Rust's standard library.
- **What each build carries**: conforms. No new dependency.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: The agent whose landing broke a red takes it from the fixing agent, which stops, and nothing that run made lands.
- AC-2: Nobody else does, and nobody takes it from a worker or from a fix that was handed in.
- AC-3: The fixing agent starts again on what is left, with the tries it had.
- AC-4: The agent that broke it is told it can take the red over, and no other agent is.

## You Are Done When

- AC-1 to AC-4: the `land_161` tests in `crates/core/tests`, and in
  `crates/landfall/tests/remote.rs` and `branch.rs`, pass.

## Falsifiability

If agents that take a red over often leave it unfixed, the fixing agent's own
claim is made to stand again.
