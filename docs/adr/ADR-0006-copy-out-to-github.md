# ADR-0006: Each landing is copied out by pushing the newest landed commit to GitHub, forward only

## Status

Replaced by ADR-0026, December 12, 2026 (LAND-35): the server pushes the shared branch to the remote itself (ADR-0024), so there is no copy out.

Accepted, December 7, 2026 (LAND-7).

## Principle Alignment

- **R1 (the core names no part)**: conforms. The GitHub part is its own crate, `crates/github`; the core gains a state for the copy and names no host.
- **R2 (every job is a declared point with a stand-in)**: conforms. The part fills `CopyOut` and nothing else, and reaches the repository only through `GitWork`, which gains four calls the stand-in fills.
- **R3 (one way in and out of each body of data)**: conforms. The GitHub part never opens the repository: it asks the git part for a pack, a count of landings and the copy's mark.
- **R4 (the simplest thing that meets the results)**: conforms. One push of the newest commit, from one thread of the part's own, and no queue of copies.

## Context

Robert: "Landfall holds the repo, agents don't push to github." People, CI and
release steps still look at GitHub, so GitHub must follow what lands, never
move backward, keep landing when GitHub is away, and never erase commits
someone pushed to GitHub by hand (LAND-7). Agents land with no waiting line,
so a slow GitHub must not hold up an agent's "I am done".

The git library Landfall uses, gitoxide 0.91, can fetch but has no push. Its
transport can open git's push service over HTTPS, but it wraps everything
written in git's line form, and a push sends its commits unwrapped after the
lines.

## Options Considered

- **Call the outside `git push`.** Ruled out by Robert's choice of a built-in
  git library (ADR-0002).
- **Copy each landed commit in turn, with a queue.** Keeps an order of copies
  and must replay it after GitHub comes back. More moving parts for the same
  end state. Not chosen.
- **Push inside "I am done", before the answer.** Simple, but a GitHub that
  hangs holds every landing for up to a minute. Not chosen.
- **Always push the newest commit of the shared branch, from the part's own
  thread, only when GitHub's branch is on its line.** One push brings GitHub
  level however many landings it missed, a late copy can never send GitHub
  backward, and no landing waits on GitHub. Chosen.
- **Push through gitoxide's transport.** Its line wrapping does not fit a
  push's body, so the code would fight the library. Not chosen; the push is
  two HTTPS requests written in the part, about forty lines.

## Decision

1. The GitHub part is the crate `crates/github` (`landfall-github`). It takes
   a repository (`owner/name`, or a full address) and a branch, and reads the
   key GitHub accepts from the machine setting `LANDFALL_GITHUB_TOKEN`. The key
   is sent only over HTTPS, as a header, and is never put in a fault or a log.
2. The part copies on a thread of its own. After each landing the flow wakes
   it and answers the agent at once; the thread also wakes on its own every
   so often, so GitHub catches up after an outage with no new landing.
3. Each round asks GitHub where its branch is, then asks the git part how many
   landings lead from there to the shared branch's newest commit. When GitHub
   is on that line, it sends a git pack of what GitHub lacks and moves the
   branch only if it is still where GitHub said, as `git push` does. When
   GitHub has no such branch, the round makes it at the newest commit. When
   GitHub is not on that line, someone pushed there by hand, and the copy
   leaves it alone. Because every round asks, a hand push shows even when
   nothing new lands.
4. "What is the state" carries `CopyState`: not set, up to date, behind by a
   number of landings, or holding commits Landfall does not hold. The commit
   GitHub was last seen to hold is kept in Landfall's repository as
   `refs/landfall/copied`, the way git keeps a remote's branches, so the count
   holds after a restart while GitHub is away. With no such mark yet, the
   part keeps the shared branch's newest commit as the mark when it first
   starts, so the count starts there and holds after a restart even if GitHub
   never answered; with nothing landed since, the state says GitHub has not
   been reached.
5. A copy out is optional in `Parts`. With none set, Landfall lands as before
   and the state says the copy is not set. The answer to "I am done" no longer
   says whether the copy went through; the state says how the copy stands.
6. `GitWork` gains `pack(work, since)`, which was the git part's own call
   (ADR-0002), with `since` empty for a branch GitHub does not have, and
   `landings_between(older, newer)`, which follows first parents, since every
   landing is a merge whose first parent is the shared branch, and
   `copy_mark` and `set_copy_mark`, which keep the mark of decision 4.
7. The GitHub part's tests run on the git part, since a test needs a real
   repository and only the git part opens one; its code names no other part.

## Rationale

Pushing the newest commit makes "never backward" and "catch up later" one
rule instead of two. Doing it on the part's own thread keeps GitHub out of the
landing's path. Counting first parents gives the number of landings, not the
number of the agents' own commits. Leaving a hand push alone, and saying so,
matches Robert's rule that GitHub is a copy: a direct push is a mistake to
show, not to erase.

## Architecture Alignment

- **The core and its points**: conforms. Four calls added to `GitWork`, one to
  `CopyOut`, and one plain value, `CopyState`.
- **One way in and out of each body of data**: conforms. The repository is
  still reached only through `GitWork`.
- **The rules the architecture review holds**: conforms. The core still
  depends on nothing, and the GitHub part's code names no other part; its
  tests use the git part, as the Direction rule allows.

Builds: Linux x86_64 and Mac arm64. The part trusts the machine's own
certificates, so a Mac and a Linux machine behind its own certificate work as
they are.

## Acceptance Criteria

- AC-1: Each scenario of LAND-7 holds on a SHA-1 and on a SHA-256 repository,
  against a server that answers git's push over HTTP.
- AC-2: A real push to a branch on github.com, from a SHA-256 repository,
  moves that branch to the landed commit.

## You Are Done When

- AC-1: `crates/github/tests/copy_out.rs` passes.
- AC-2: the trial in the LAND-7 record comment shows the branch on GitHub at
  the landed commit.

## Falsifiability

If GitHub refuses a pack the git part makes, or a hand push is ever
overwritten, this record is revisited, starting with the trial against
github.com.
