# ADR-0040: Merge and check agents start in copies of the repository that are kept built and used again

## Status

Accepted, December 18, 2026 (LAND-56). Revises ADR-0039: the setup line is now learned or checked when the server starts, not at the first agent.

Revised December 19, 2026 by ADR-0045: a check agent waits its turn for the kept copy, and one more copy is made only for a merge agent.

Revised December 25, 2026 by ADR-0055 (LAND-99): runners take the check agent's place, and the setup starts nothing for the tests.

Revised December 25, 2026 by ADR-0057 (LAND-102): the copies are kept in `~/.landfall/copies`, outside `.git`.

Revised December 29, 2026 in LAND-165, Decision 6: when a fixing try takes a
ready copy, another is built at once, and whoever finds no copy ready waits for
one that is being built. Robert, the same day, asked whether to add "build a new
folder as soon as a fixing try uses one up" to the release: "fix the landfall
ones".

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched.
- **R2 (every job is a declared point with a stand-in)**: conforms. The copies are part of the agent part's own work behind `MergeStep` and `LandingCheck`; no point is added.
- **R3 (one way in and out of each body of data)**: conforms. The copies are worktrees of the agent part's own `merge.git`, kept beside it in `merge.copies`, and only that part touches them.
- **R4 (the simplest thing that meets the results)**: conforms. A list of free folders and git's own reset and clean; Landfall still knows nothing about any language.

## Context

In the Kyroco replay of December 13, 2026, a check agent's tests took 5
seconds, but its fresh folder first spent 39 to 132 seconds compiling and
43 to 135 seconds bringing a database up to date. On Korium, December 18,
2026, a check agent in a folder that was not built spent about 4 minutes
installing and compiling before its first test. Robert's idea, as the plan
records it: a starting pool that grows when busy and never stops agents.
LAND-74 already gives each repository a setup line that makes a folder
ready (ADR-0039).

## Options Considered

- **A fixed number of copies, and agents wait for a free one.** Agents
  would wait in a line. Not chosen.
- **Copy a built folder for each agent.** Five seconds a copy on Kyroco,
  and each copy is thrown away after. Not chosen.
- **Keep each agent's folder after it, bring it to the commit the next agent
  needs, and make one more when every copy is in use.** Chosen.

## Decision

1. When the repository has a setup line, a merge or check agent works in a
   copy: a worktree of `merge.git` kept in `merge.copies` beside it. A free
   copy is brought to the commit the agent needs, the newest landing, with
   `git reset --hard` and `git clean -f -d`, which keep what git ignores,
   where a build leaves its output. The setup line still runs in it before
   the agent, and finds the build done.
2. When every copy is in use, one more is made, and no agent waits or is
   refused. Copies are never taken away while the server runs.
3. A copy whose agent ended well is handed back to be used again. A copy
   whose agent failed, or ran past its time limit, is taken away, so a
   broken folder is never used again.
4. When the server starts, it learns or checks the setup line and makes one
   copy ready at the shared branch's newest commit, on a thread of its own.
   Copies kept from before a restart are used again.
5. When the repository has no setup line, each agent gets a fresh folder in
   the system's temporary folder, taken away after it, as before.
6. Added in LAND-165. A copy a fixing try takes is thrown away after it
   (ADR-0071 Decision 8), so another is built as soon as the try takes it, at
   the commit the try works on, the shared branch's newest. These are built one
   after another, on a thread of their own. This changes Decision 2: whoever
   finds no copy ready waits for one that is being built, unless as many wait
   already as are coming, and only then builds one more. A run whose other
   runners have taken every test does not wait. One that cannot be built is said
   in the log and is not tried again until a copy is needed. A try that found no
   copy ready and built its own is not followed by another, so no more copies
   are kept than before it. A copy a merge agent uses up is not replaced early.

## Rationale

The setup line already knows how to bring a folder up to date, and on a
built folder it does only what changed. Keeping folders costs disk, as many
copies as agents ever ran at once, and saves the whole build on every agent
after the first.

## Architecture Alignment

- **The core and its points**: conforms. Only `crates/merge` and the line
  in `landfall-server` that starts the first copy change.
- **One way in and out of each body of data**: conforms. The copies belong
  to the agent part, beside its own store.
- **The rules the architecture review holds**: conforms. The scenarios are
  tested through the server against real repositories in SHA-1 and SHA-256.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: A copy is made ready when the server starts, and the first check
  agent starts in it with no build (LAND-56 S1).
- AC-2: While every copy is in use, one more is made and both agents start
  (LAND-56 S2).
- AC-3: A copy handed back is used again, at the newest landing, with no
  build (LAND-56 S3).
- AC-4: With no setup line, a check agent starts in a plain folder (LAND-56
  S4).

## You Are Done When

- AC-1 to AC-4: `a_merge_or_check_agent_starts_in_a_copy_already_built` in
  `crates/landfall/tests/remote.rs` passes in both formats.
- `cargo test --workspace --locked` passes.

## Falsifiability

If kept copies fill the Mac's disk, or a build left in a copy breaks the
next agent's tests, revisit: copies may need a limit on their number or age,
or a full clean between agents.
