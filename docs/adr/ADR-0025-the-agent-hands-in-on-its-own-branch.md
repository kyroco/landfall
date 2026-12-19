# ADR-0025: The agent's side hands in on its own branch and talks to no server

## Status

Accepted, December 12, 2026 (LAND-34).

Revised December 13, 2026 by ADR-0030 (LAND-50): done runs and looks up no check, hands in once with the runs the agent made with check, and gives the one answer; the loop that merged a newer shared commit and handed in again, and AC-1's rerun, end.

Revised December 19, 2026 by ADR-0044 (LAND-82): an answer that comes after done stops waiting is read at the agent's next state, wait, stop, start, claim, red or release, so a late landing settles the folder without done again.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not changed.
- **R2 (every job is a declared point with a stand-in)**: conforms. The agent's side uses the points it used before: `AgentFiles` and `CheckRunner` for the folder and its checks, and `ResultStore` to read the kept results.
- **R3 (one way in and out of each body of data)**: conforms. The helper's own git folder, the mirror, is reached only through `crates/door/src/branch.rs`. The kept results are opened only with the results part.
- **R4 (the simplest thing that meets the results)**: conforms. Plain git commands against the remote the clone already has, with the sign-in git already has.

## Context

ADR-0024 lays out the refs on the remote, and says LAND-34 builds the agent's
side against them. Robert, December 12, 2026, 9:32 AM Eastern: "Ohhhh yeah I
made a bad decision before this is much better." An agent in the cloud may
push only its own work branch.

## Options Considered

- **Fetch into the agent's own clone.** Its refs would gain Landfall's, and a
  folder cloned from it would not hold the shared branch unless it is one of
  the clone's own branches. Not chosen.
- **A git folder of the helper's own, the mirror.** Chosen.

## Decision

- `landfall helper` with no `--server` is run inside a clone of the
  repository, on the agent's work branch. The branch's name is the agent's
  name on the remote; its folder's name is the same with each `/` made `-`.
  The remote is `origin` unless `--remote` names another. The shared branch is
  `--branch`, or else `landing` when the remote has it, or else the remote's
  default branch.
- The helper keeps a bare git folder of its own beside the agent's folder, the
  mirror. It fetches the shared branch, the kept results and its own answer
  into the mirror, and the agent's folder is cloned from it, so the folder's
  `origin` holds the shared branch.
- **start** fetches the shared branch and gives a folder at its newest commit.
- **check** reads `refs/landfall/results` again only when its id on the
  remote changed, looks each check up there, runs only the rest in the
  folder, and keeps those runs to report with the next hand-in.
- **done** looks up every check the repository lists, runs those with no
  kept result for exactly the folder's files, and reports all of them, passed
  or failed, since the server looks up only the checks a hand-in reports
  (ADR-0024). It makes the hand-in commit of ADR-0024 in the mirror and pushes
  it to the agent's branch, replacing what the branch held: the branch is the
  agent's drop box. Saying done again for the same work sends no second
  hand-in and reads the answer again. It asks for the answer every second, for
  2 minutes unless `--answer-wait` says otherwise; when none comes, it says
  so, and that the work is safe on the branch.
- When the answer is "run these checks on top of shared commit X", done
  merges X into the folder with git, runs the checks again there and hands in
  again, up to 20 hand-ins, then gives the last answer. A merge that clashes
  is undone and answered as a clash naming its files, as the server's clash is.
- **wait** asks the remote every second, for up to 30 seconds, whether the
  shared branch moved. When a landing changed a path one of the agent's checks
  read (or added or removed a name in a folder it listed), the agent hears
  which commit, which check and which files.
- **state** gives the shared branch's newest commit and the landings since
  the agent's work started. The remote holds no list of other agents' open
  work, so none is named.

## Rationale

The mirror keeps Landfall's refs out of the agent's clone, holds the shared
branch as its own branch so a folder can be cloned from it, and uses the
remote's address with the sign-in git already has, so nothing new is set up.
Asking only when an id on the remote changed keeps a lookup to one
`git ls-remote` when nothing moved.

## Architecture Alignment

- **One way in and out**: conforms. The mirror is a body of data of the
  agent's machine whose one door is `crates/door/src/branch.rs`.
- **Seams**: conforms. `crates/landfall` picks the folder, checks and results
  parts for the helper once.
- **What each build carries**: conforms. The agent's program now carries the
  results part, to read the kept results, which ADR-0024 calls for.

Builds: Linux x86_64 (the helper, which needs Linux for the folder) and Mac
arm64 (the program builds there and its helper says it needs Linux, as before).

## Acceptance Criteria

- AC-1: With push rights to its own branch only, done pushes the work and its
  results there and gives the server's answer; asked to run checks on a newer
  shared commit, it merges it, runs them and hands in again (LAND-34 S1).
- AC-2: A check whose exact files passed is answered from the kept results
  (S2).
- AC-3: A landing that changes a file the agent's check read is heard within
  10 seconds (S3).
- AC-4: With no server, done says so after its stated wait, and that the work
  is safe on the branch (S4).
- AC-5: Ten agents hand in at once through the real server, some clashing:
  each gets one answer, each one that does not clash lands once, each clash
  names its files, and the shared branch holds all landed work (S7).
- AC-6: All of these in SHA-1 and SHA-256 repositories.

## You Are Done When

- AC-1 to AC-6: `crates/landfall/tests/branch.rs` passes in
  `cargo test --workspace --locked`.

## Falsifiability

If a server often takes longer than 2 minutes to answer a hand-in, done's
default wait grows. If asking the remote every second slows GitHub's answers,
the asking slows to every 2 seconds, as the server's does.
