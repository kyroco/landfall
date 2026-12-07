# ADR-0011: A path git ignores is not an input of a check

## Status

Accepted, December 7, 2026 (LAND-19).

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core does not change.
- **R2 (every job is a declared point with a stand-in)**: conforms. No new
  point or call. `AgentFiles::run` hands back fewer inputs, and the stand-in
  has no ignore rules to apply.
- **R3 (one way in and out of each body of data)**: conforms. Only the folder
  part reads the ignore rules, from the checkout it already owns, through the
  git library.
- **R4 (the simplest thing that meets the results)**: conforms. One filter
  where the folder names a run's inputs, and the rules that decided it added
  as inputs. No setting and no list of our own.

## Context

A check that reads its own earlier build output, the way `cargo test` reads
`target/` and `mix test` reads `_build/`, got a result keyed on that output.
A fresh folder and the merged commit never hold it, so the result was never
found there, and every compiled check ran again cold at landing. Robert was
asked whether files git ignores should be left out of a check's inputs, with
the cost stated (an ignored file that is not build output, such as a local
settings file, could change a result without Landfall seeing it, the same
trust every build cache makes). His answer on December 7, 2026, 12:48 PM
Eastern: "yes to both".

## Options Considered

- **Our own list of build folders (`target/`, `_build/`, `node_modules/`).**
  Knows languages, which Landfall must not, and misses the next one. Not
  chosen.
- **A setting in `landfall.toml` naming paths to leave out.** The issue rules
  it out: git's own ignore rules are the only list. Not chosen.
- **Ask git, through the git library, whether it ignores each path the run
  read, in the agent's checkout as it is when the run ends.** Chosen.

## Decision

1. When a run ends, each path it opened, listed, looked at or found missing
   is left out of its inputs when git ignores it in that checkout: the
   `.gitignore` files in the folder, `.git/info/exclude` and the user's
   global excludes file, read with gitoxide. A path under a folder git
   ignores is ignored. A path git tracks, or a folder holding one, is never
   ignored, as in git. A
   missing path is left out when git would ignore it as a file or a folder,
   since the run may make either there.
2. When a run leaves any path out, the `.gitignore` file in each folder above
   the first ignored part of that path is an input, as if the run opened it
   (missing when there is none). Changing those rules then makes the result
   not found, so a path that stops being ignored is never skipped by an old
   result.
3. A folder's listing, wherever the folder part names it, leaves out the
   names git ignores, as it already leaves out `.git`. So the listing matches
   what a fresh folder and the merged commit show.
4. Each folder still builds for itself. Nothing is shared between agents.

## Rationale

Git already knows which files are build output or local to one machine, in
every language, so asking it needs no knowledge of the language. Adding the
deciding `.gitignore` files keeps a result honest when the rules change, and
costs one input per folder on the way to an ignored path, usually just the
top `.gitignore`. Rules from `.git/info/exclude` and the global excludes
file live only on one machine, never in a commit, so they are trusted like
the ignored files themselves and are not inputs.

## Architecture Alignment

- **The core and its points**: conforms. No point changes.
- **One way in and out of each body of data**: conforms. The folder part
  reads its own checkout.
- **The rules the architecture review holds**: conforms. No new point, call
  or seam.

Builds: Linux x86_64 and Mac arm64 (the folder is empty on the Mac).

## Acceptance Criteria

- AC-1: A run that builds into a folder git ignores and reads it back has no
  ignored path among its inputs, still holds the sources it read and a file
  git neither ignores nor tracks, and holds the `.gitignore` that decided it.
- AC-2: A small Rust project with `cargo test` as its check, run twice by one
  agent with a source change between, is found known at landing and by a
  second agent on a fresh folder, with nothing run, on SHA-1 and SHA-256.

## You Are Done When

- AC-1: `crates/folder/tests/folder.rs` passes on a cloud agent's machine.
- AC-2: `crates/checks/tests/run_checks.rs` passes on a cloud agent's machine.

## Falsifiability

If a check's result changes because of a file git ignores that is not build
output, in real use, this record is revisited.
