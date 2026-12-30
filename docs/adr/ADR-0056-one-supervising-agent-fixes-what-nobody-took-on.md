# ADR-0056: One supervising agent fixes what a landing broke and nobody took on

## Status

Accepted, December 25, 2026 (LAND-100). Builds on ADR-0055, and revises ADR-0033: Landfall now starts an agent that fixes reds.

Revised December 29, 2026 by ADR-0076 (LAND-161): the agent whose landing broke a red can take it over from the fixing agent.

Revised December 29, 2026 by ADR-0077 (LAND-162): why each try did not fix a red is kept with the red, and the second try is given what the first one said.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core claims the reds, hands them to a point and lands the commit that comes back. It knows of no agent, model or prompt.
- **R2 (every job is a declared point with a stand-in)**: conforms. `Fixer` is declared in `points.rs`, and its stand-in takes nothing on.
- **R3 (one way in and out of each body of data)**: conforms. Claims go through `NewsDesk`, and the fix reaches the repository through `GitWork`, as a merge agent's commit does.
- **R4 (the simplest thing that meets the results)**: conforms. Landfall starts one agent and stops it at the limit it already has. Who does what is the agents' own affair.

## Context

A red waited for a worker or a foreman to notice it. On December 23, 2026,
Korium's main failed its type check on 27 of 32 landings before anyone
repaired it. ADR-0055 names a break within minutes, and still nobody fixes it.

On December 13, 2026, Robert ruled that Landfall announces a problem and the
listener's own harness fixes it. On December 25, 2026, once Landfall ran
nothing that needs a database: "Since we don't have a db anymore why not
start a swarm of agents? Let them figure out amongst themselves what to do?"
And: "Yes have the swarm decide how to divvy up the work". Shown a second
agent that would read each fix that changes a test: "Why are we adding
specialized agents?", then "I guess landing can have one supervising agent".

## Options Considered

- **Landfall starts several agents and gives each a red.** Landfall would
  have to judge which breaks share a cause. Not chosen.
- **Each agent of the swarm claims and hands in through the remote, as a
  worker does.** Each would need the right to push, and a folder built for
  it. Not chosen.
- **A separate agent reads the fixes.** Robert turned that down. Not chosen.
- **One supervising agent that starts helpers of its own.** Chosen.

## Decision

1. **The repository asks for it.** `helpers` in the `[after_landing]` table
   of `landfall.toml` says how many helpers the agent may start, and 0 means
   it works alone. Without `helpers`, Landfall fixes nothing.
2. **When it starts.** After a check ends, and when the server starts, the
   core claims every open red nobody holds whose test the runners last saw
   fail, under the name `Landfall's supervising agent`, and hands them all to
   the fixer. A red for anything else is left alone, since the runners could
   never say it is fixed. The first claim still
   wins, so a red a worker holds is left alone, and a worker that comes later
   is told who holds it. Only one fix is made at a time.
3. **The agent works in one built folder** at the newest landing. It is told
   each break, the command that shows it, what it printed, and what the
   landings since say they did, oldest first and at most 4,000 characters.
   On a second try it is also told why the first one did not fix the break
   (ADR-0077).
4. **The helpers are all alike.** Each gets the whole list. They say who
   takes what in one file beside the folder, and take nothing another has
   named. Landfall assigns nothing, and how many are started is asked of the
   agent, not enforced.
5. **The supervising agent answers for each fix.** It reads and commits each
   one by itself, may change a test only when a landing meant to change what
   the test expects, and leaves a break rather than weaken a test.
6. **Landfall lands the commits**, as any other work, and only when they are
   on top of the landing the agent was given. The agent is told not to push,
   `git push` is refused to it, and its folder has no remote. What it
   committed before it failed or ran out of time lands too. A fix the shared
   branch loses to someone else's push is made again, as another try.
7. **Only the runners say what is fixed.** A landing of the supervising
   agent marks no red fixed. A red ends when its test passes, and what is still
   broken is let go. Since LAND-164 a worker's landing is treated the same way,
   except that a worker keeps its claim until a run has a result (ADR-0033,
   Decision 2).
8. **A break is taken on at most twice** until it has passed again, or the
   server starts again. After that it is open to anyone, so a break the agent
   cannot fix spends no more.
9. **No timer lets a claim go.** The core lets the agent's claims go when it
   ends, and a server that starts ends the agent a killed one left running
   and lets go of what it held.

## Rationale

- Agents that share one folder need no second merge, and only one folder has
  to be built.
- An agent that says it fixed a break can be wrong, and the runners see the
  test for themselves.
- An owner who updates should not find agents writing code, and spending
  tokens, that nobody asked for.

Tried on December 25, 2026, with Haiku at high effort on a small library.
Four breaks with three causes were fixed in 40 seconds, and nine separate
ones in 66, by the supervising agent alone. Told to use three helpers on the
same nine, it had them all fixed in 53 seconds: the helpers took three each,
and none was taken twice. No test was changed.

## Consequences

- A fix waits for the others of its run, since they land together.
- A test weakened in spite of Decision 5 passes, and its red ends. The
  commit is by Landfall and is asked to say when it changed a test, so it can
  be found.
- A break that only the server's own machine causes costs two tries and
  stays open.
- An agent that looks for another way to push can find one, as a merge agent
  can: it runs any command, with the sign-in of the machine's owner.
- A break found while the agent works is taken on after it.
- When a server is killed, the next one ends the agent it left. A command the
  agent was running then ends by itself, in a folder that is taken away.
- A repository that sets `helpers` needs a server that knows the setting: an
  older one says the landing was not checked.

## Architecture Alignment

- **The core and its points**: conforms, as R1 and R2 say. One job is added.
- **One way in and out of each body of data**: conforms. No body of data is
  added, and how often a break was tried is the merge part's own memory.
- **The rules the architecture review holds**: conforms. Each scenario is
  tested through the real server against a local bare remote, in SHA-1 and
  SHA-256.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

In `what_nobody_took_on_is_fixed_by_one_supervising_agent`
(`crates/landfall/tests/remote.rs`), against the real server in both git
formats, with a stand-in for `claude`, and in `crates/core/tests/fixing.rs`,
on the stand-in parts, where that is named:

- AC-1: two breaks are given to one agent, and both end when its commit has
  passed its check.
- AC-2: a worker's claim on a red the agent holds is told who holds it.
- AC-3: a fix that does not work ends no red, is tried once more, and the
  red is then open and unclaimed. The red keeps its number:
  `a_fix_that_does_not_work_never_marks_the_red_fixed`.
- AC-4: a red a worker holds starts no agent:
  `a_red_a_worker_holds_is_left_to_the_worker`.
- AC-5: a break that has passed is taken on again when it next breaks, and a
  server stopped meanwhile lets its claim go.
- AC-6: with no `helpers`, no agent starts:
  `landings_are_cleared_by_runners`.
- AC-7: an agent that fails lets its claims go
  (`a_fixer_that_fails_lets_the_red_go`), and what it committed still lands.
- AC-8: a fix lost to someone else's push is made again:
  `a_fix_the_shared_branch_lost_is_made_again`.

## Falsifiability

- If the fixes of a month show a test weakened to pass, Decision 5 is not
  enough, and something other than the agent has to look at changed tests.
- If more breaks are left after two tries than are fixed, the agent costs
  more than it gives, and reds go back to the listeners alone.
- If workers often find that the agent took a red they were about to fix,
  Decision 2 starts it too soon.

## You Are Done When

- [ ] AC-1 to AC-8 pass in SHA-1 and SHA-256: `cargo test --workspace --locked`.
- [ ] The core still depends on nothing but Rust's standard library: `crates/core/tests/core_names_no_part.rs`.
- [ ] Real agents have fixed real breaks on a scratch repository, with no test changed (Rationale).
- Not done here: turning `helpers` on in any repository, and any limit on tokens.
