# ADR-0054: A landing that someone else's push beat to the remote is landed again on top of it

## Status

Accepted, December 22, 2026 (LAND-71). Revises ADR-0041, Decision 4.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added; only the remote door changes.
- **R3 (one way in and out of each body of data)**: conforms. The door reaches the remote through git and the server's repository through `GitWork`.
- **R4 (the simplest thing that meets the results)**: conforms. The round already lands any hand-in it is given, so the door only gives the beaten ones back to it.

## Context

When someone's push reached the shared branch after the server merged a
hand-in and before it pushed that landing, the server's branch and the
remote's each held a commit the other lacked. Every later push was
rejected, so nothing landed and no agent was answered until a person
repaired the branch. ADR-0041 accepted that; LAND-71 S2 says the landing
holds both and is answered landed. Robert, December 22, 2026: "Build the
fix".

## Options Considered

- **Merge the two branches in one commit.** Still needs another way when
  the two change the same line. Not chosen.
- **Refuse the landings and have each agent hand in again.** Nothing was
  wrong with their work. Not chosen.
- **Give the landings up and let the next round land the work again.**
  Chosen.

## Decision

1. When git rejects a push because the remote's shared branch moved, the
   server fetches it. If the remote's branch still holds the newest commit
   both sides were known to share, someone only added commits, and the
   server's branch moves to the remote's.
2. The answer of every landing that was not pushed is taken away before the
   branch moves. No agent has seen it, and none is told "taken", which would
   end its wait. The server remembers those hand-ins by their commits, and
   the next round lands them on top, even when the agent's branch has moved
   on. Work that now changes the same lines goes the way of any clash.
3. If the remote's branch no longer holds that commit, someone rewrote it
   and may have dropped a landing on purpose. Nothing is landed again, and
   no answer goes out, as before.

## Rationale

An agent is told "landed" only for a landing the remote holds, because the
answer goes out in the same push. So an unpushed landing can be given up
without taking anything back from anyone.

## Architecture Alignment

- **The core and its points**: conforms. The core already drops a held
  landing its branch no longer holds (ADR-0043).
- **One way in and out of each body of data**: conforms.
- **The rules the architecture review holds**: conforms. The scenarios are
  tested through the server against real repositories in SHA-1 and SHA-256.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: A landing beaten by a person's push lands on top of it and is
  answered landed (LAND-71 S2).
- AC-2: One that changed the same line as the person is answered as a clash.
- AC-3: No landing goes onto a shared branch that a person rewrote.

## You Are Done When

- AC-1 to AC-3: `hand_ins_that_clash` in `crates/landfall/tests/remote.rs`
  passes in both formats.

## Known limits

- A server stopped between the person's push and its own next push still
  refuses to start, because the two branches have moved apart.
- A server stopped in the seconds between giving a landing up and landing it
  again finds the hand-in only if it is still the newest commit on its branch.
- Work a merge agent combined goes to a merge agent again when its landing
  was beaten and it still clashes.

## Falsifiability

If the log says "could not push" for the same landing round after round
when nobody rewrote the shared branch, this must be revisited.
