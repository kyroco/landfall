# ADR-0057: Built copies are kept outside the .git folder, and a merge agent's folder is set up before the work is merged in

## Status

Accepted, December 25, 2026 (LAND-102). Revises ADR-0040, Decision 1 (where the copies are kept), and ADR-0039, Decision 2 (when a merge agent's folder is set up).

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added.
- **R3 (one way in and out of each body of data)**: conforms. The copies are still worktrees of the agent part's own `merge.git`, and only that part touches them.
- **R4 (the simplest thing that meets the results)**: conforms. The copies move to another folder, and two steps change places.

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
   `merge.copies` when it starts, since a built copy can take gigabytes.
3. **The setup line runs before the work is merged in**, on the shared
   branch as it stands. The merge agent is told the line, so that it can run
   it again when the work changes what it needs.
4. **Work git cannot merge is handed back.** When the setup wrote a file that
   the work also adds, git merges nothing. The server looks for that, so work
   is never landed without its changes.

## Rationale

The shared branch as it stands is what the setup line was learned on, so it
builds there, and what it built is still there after the merge. The home
folder is the one place that is outside `.git`, survives a restart, and is
already Landfall's.

## Consequences

- The first start after the update builds a copy again.
- Someone who deletes a clone has to delete its folder in
  `~/.landfall/copies` too.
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
- AC-3: work that adds a file the setup wrote is handed back with the reason.

## Falsifiability

If Claude Code comes to refuse changes in `~/.landfall` as well, or merge
agents still hand back more clashes than they combine, revisit.

## You Are Done When

- [ ] AC-1 to AC-3 pass in SHA-1 and SHA-256: `cargo test --workspace --locked`.
- [ ] Real agents, started by a real server, have combined a real clash and fixed a real break on a scratch repository whose setup line compiles.
