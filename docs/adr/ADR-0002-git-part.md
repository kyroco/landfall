# ADR-0002: The git part uses gitoxide and takes an agent's work in as a git pack

## Status

Accepted, December 7, 2026 (LAND-3).
Revised the same day (LAND-7, ADR-0006): `pack` is a call on `GitWork`, so the GitHub part can ask for one.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The git part is its own crate, `crates/git`; the core gains one call on its `GitWork` point and names no library.
- **R2 (every job is a declared point with a stand-in)**: conforms. The new call, `take_in`, is on the `GitWork` point and the stand-in fills it.
- **R3 (one way in and out of each body of data)**: conforms. Only the git part reads or writes a repository, the server's or the agent's own.
- **R4 (the simplest thing that meets the results)**: conforms. One library, git's own pack format for the hand-in, and no code of our own for merging.

## Context

Landfall must take in an agent's commits, merge them with the shared branch
without a checkout, and move the shared branch only if nobody moved it first,
on SHA-1 and SHA-256 repositories. Robert chose a git library built in over the
outside `git` program, and said that if the library lacks something, "or we
implement it ourselves and contribute the code".

A trial on December 7, 2026, about 9:55 AM Eastern, ran gitoxide (`gix` 0.91)
on a fresh SHA-1 and a fresh SHA-256 repository: it merged two commits with no
checkout, named the file of a same-line clash, moved a branch only when it
still pointed at the old commit, and `git fsck --full` passed on both. Nothing
was missing, so nothing is written for the library's project.

The core's `GitWork` point had no way to take commits in: the stand-in agent
commits straight into the stand-in repository. A real agent commits in its own
folder, on its own machine.

## Options Considered

- **Call the outside `git` program.** Ruled out by Robert's choice.
- **libgit2 through the `git2` crate.** Its own notes call SHA-256
  experimental, and it brings C code into the build. Not chosen.
- **gitoxide, with the hand-in as a list of objects in a format of our own.**
  Works, but invents a format git already has. Not chosen.
- **gitoxide, with the hand-in as a standard git pack.** The agent's side makes
  a pack of the commits the server lacks; the server reads it into its
  repository. Chosen.

## Decision

1. The git part is the crate `crates/git` (`landfall-git`), built on `gix` and
   `gix-pack`, with both hash formats turned on.
2. `GitWork` gains one call, `take_in(pack)`, which stores the commits of a git
   pack and moves no branch. The same git part, opened on the agent's own
   repository, makes that pack with `pack(work, since)`: every commit of
   `work` that `since` lacks, with the files and folders they add.
3. A merge is a merge commit whose parents are the shared branch's commit and
   the agent's commit, made by "Landfall", so the agent's commits keep their
   ids. A clash names every file with a change git would not settle.
4. A file's content id is the id git gives it. A folder's content id is the id
   git would give a file holding the folder's names, sorted, one a line, with
   a slash after each folder name. So a folder's id changes when a name in it
   does, and not when a file in it changes. A part that notes what a check
   read must name content the same way.
5. Carrying the pack from the agent's machine to the server is the front
   door's job (LAND-13), and calling `take_in` in the flow is the lander's
   (LAND-6).

## Rationale

gitoxide does every job on both formats with no gap and no C code. A git pack
is the form git itself uses to move commits between repositories, so it needs
no new format and no code of ours to read it. A folder's id that follows only
its names keeps a check that lists a folder from running again each time a
file in that folder changes.

## Architecture Alignment

- **The core and its points**: conforms. One call added to an existing point.
- **One way in and out of each body of data**: conforms. The repository is
  still reached only through `GitWork`.
- **The rules the architecture review holds**: conforms. The core still
  depends on nothing.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: Each scenario of LAND-3 holds on a SHA-1 and on a SHA-256 repository.
- AC-2: The same run passes with no `git` program to be found.

## You Are Done When

- AC-1 and AC-2: `crates/git/tests/git_work.rs` passes, run with an empty
  `PATH`.

## Falsifiability

If a real agent's pack cannot be read by the server (for example a library
change breaks one format), or a merge gitoxide makes differs from git's on the
same two commits, this record is revisited, starting with the trial on both
formats.
