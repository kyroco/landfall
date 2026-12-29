# ADR-0057: Built copies are kept outside the .git folder, and a merge agent's folder is set up before the work is merged in

## Status

Accepted, December 25, 2026 (LAND-102). Revises ADR-0040, Decision 1 (where the copies are kept), and ADR-0039, Decisions 2 and 3 (when a merge agent's folder is set up, what its commit leaves out, and what happens when the setup fails). Narrowed by ADR-0071 (LAND-148), Decision 8: a copy a merge or supervising agent used is taken away afterward, not kept.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added.
- **R3 (one way in and out of each body of data)**: conforms. The copies are still worktrees of the agent part's own `merge.git`, and only that part touches them.
- **R4 (the simplest thing that meets the results)**: conforms. The copies move to another folder, two steps change places, and what was in the folder before the agent started is left out of the commit, as before.

## Context

On Korium, December 23 and 24, 2026, one of seven pieces of work that
clashed was combined by a merge agent. The other six went back to their
authors. There were two causes, and either one was enough to stop an agent.

The setup line ran after git had merged the work in, so git's conflict
markers were in the files. A setup line that compiles the code fails on the
first marker, and then no agent starts.

The copies were kept in `merge.copies`, inside the clone's `.git` folder.
Claude Code changes no file anywhere under a `.git` folder unless a person
says yes, and a merge agent has nobody to ask. ADR-0032 knew this and kept a
merge agent's folder outside `.git`. ADR-0040 brought it back in with the
copies. Tried on December 25, 2026, with Landfall's own settings: two agents
in a folder under `.git` were refused the edit and left the conflict as it
was, and two agents outside it combined the same conflict in 13 seconds. The
supervising agent of ADR-0056 works in the same copies, so it was held back
in the same way.

The tests missed both, since the stand-in for `claude` writes its files with
the shell, and no setup line in them failed on a marker.

## Options Considered

- **Let the agents skip every permission.** They could then change files in
  `.git`, and anything else as well. Not chosen.
- **Tell the agents to write with the shell.** It is a way around a refusal,
  and an agent that forgets leaves the conflict there. Not chosen.
- **Keep the copies in the system's temporary folder.** A Mac clears it, and
  each copy would be built again. Not chosen.
- **Keep the copies in the owner's home folder, and set a folder up before
  the merge.** Chosen.

## Decision

1. **The copies are kept in `~/.landfall/copies`**, in a folder for each
   clone, named after the clone's folder and a hash of its whole path. The
   helper already keeps its folders in `~/.landfall`.
2. **A server takes away the copies an earlier Landfall left** in
   `merge.copies` when it starts with `claude` signed in, since a built copy
   can take gigabytes.
3. **The setup line runs before the work is merged in**, on the shared
   branch as it stands. The merge agent is told the line, so that it can run
   it again when the work changes what it needs.
4. **A setup that fails does not stop a merge agent.** It is told what
   failed, and starts all the same: it can combine text in a folder that does
   not build, and the work may be what mends the setup.
5. **What the setup or a build wrote never lands.** The server lists what is
   in the folder and in neither side, ignored or not, once the work is merged
   in and before the agent starts. It leaves all of that out, and takes no
   notice of what the agent staged. What the works add or change lands, even
   where git ignores it or the setup wrote the same file: before the merge,
   the setup's own is cleared away so that git can merge. A file the agent
   adds or renames lands too, as when two changes took the same number, and
   the agent is told to take away what its own runs wrote.
6. **A folder with no merge under way is never landed.** The server looks
   for the merge before the agent starts, so work cannot land without its
   changes.

## Rationale

A list made before the merge would miss a build folder that the work stops
ignoring, and a whole build would land. Letting only the files of the two
sides land was tried and dropped: an agent that gives one of two files with
the same number a new name would have lost that file, and its author would
have been told it landed.

The shared branch as it stands is what the setup line was learned on, so it
builds there, and what it built is still there after the merge. The home
folder is the one place that is outside `.git`, survives a restart, and is
already Landfall's.

## Consequences

- The first start after the update builds a copy again.
- Someone who moves or deletes a clone has to delete its folder in
  `~/.landfall/copies` too. The guide says so.
- A file that a merge agent's own runs write, that git does not ignore and
  that the agent leaves there, lands. The agent is told so.
- A test that a Landfall before this one ran inside `.git` now runs outside
  it, as it does for a person.

## Architecture Alignment

- **The core and its points**: conforms. Only `crates/merge`, and the line of
  `landfall-server` that says where the copies go, change.
- **One way in and out of each body of data**: conforms, as R3 says.
- **The rules the architecture review holds**: conforms. The scenarios are
  tested through the real server in SHA-1 and SHA-256.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

In `a_merge_agent_or_a_run_starts_in_a_copy_already_built`
(`crates/landfall/tests/remote.rs`), in both git formats:

- AC-1: with a setup line that fails on a conflict marker, a clash is still
  combined and lands.
- AC-2: no agent and no run starts in a folder under `.git`, and the copies
  an earlier Landfall left there are gone.
- AC-3: work that brings its own of what the setup wrote, and stops ignoring
  what the setup built, lands with its own files and none of the setup's.
- AC-4: work that mends a broken setup lands, though it clashes.

In `a_text_clash_is_combined_by_one_merge_agent`:

- AC-5: a file that a work joining the merge adds lands, even one the
  repository ignores, and under the new name when the agent renames it.

In `what_nobody_took_on_is_fixed_by_one_supervising_agent`:

- AC-6: the supervising agent works in a built copy outside `.git`.

## Falsifiability

If Claude Code comes to refuse changes in `~/.landfall` as well, or merge
agents still hand back more clashes than they combine, revisit.

## You Are Done When

- [x] AC-1 to AC-6 pass in SHA-1 and SHA-256: `cargo test --workspace --locked`.
- [x] Real agents, started by a real server, have combined a real clash and fixed a real break on a scratch repository whose setup line compiles.
