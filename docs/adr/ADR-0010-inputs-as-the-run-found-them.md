# ADR-0010: A check's inputs are named as the run found them, noted just before its first change to each path

## Status

Accepted, December 7, 2026 (LAND-18). Decision 1 revised December 28, 2026 (LAND-144): a change from outside to a name the run only looked at is noted too.

## Principle Alignment

- **R1 (the core names no part)**: conforms. Nothing in the core changes.
- **R2 (every job is a declared point with a stand-in)**: conforms. No new point or call. `AgentFiles::run` hands back the same `FolderRun`, with content ids taken earlier.
- **R3 (one way in and out of each body of data)**: conforms. Only the folder part reads the agent's checkout, as before.
- **R4 (the simplest thing that meets the results)**: conforms. One table per run, filled only when the run changes a path, and read once when the run ends.

## Context

ADR-0004 (decision 3) names each input's content after the run ends. A
check that reads a file and then rewrites it, such as a formatter in write
mode or a tool that updates a lock file, was kept under the bytes it wrote.
A later lookup on those bytes answered "passed, already known" for files the
check never ran on. The same held for a file saved by writing a temporary
file and renaming it over the old one, for a file the check deleted, and for
a folder it listed and then added to.

## Options Considered

- **Name every input when the run first reads it.** Needs the folder to read
  each file's bytes at open time, on every open, which is the cost passthrough
  removed (LAND-2). Not chosen.
- **Copy the checkout when the run starts and name inputs from the copy.**
  Correct, but costs a copy of the whole repository per run. Not chosen.
- **Note a path just before the run's first change to it.** The folder already
  hears every open, create, rename, delete and size change, before it makes
  the change. Only paths the run changes cost anything, once per run. Chosen.

## Decision

1. Just before a change to a path, the folder notes what the path holds, as a
   content id (ADR-0008) or none when nothing is there, for every run in
   progress that has not noted it yet and has already opened or listed it.
   For the run's own change, a path it only looked at or found missing counts
   too, so a file it looks at and then deletes is named as it was. A change
   from outside the run to a path it has only looked at is noted too, since a
   run that looks and never opens saw it as it was (LAND-144). A change from
   outside the run, made before the run opens or lists a path, is what the
   run then reads: once the run opens or lists that path, the note from
   outside is dropped and the path is named as it stands; the folder tells the
   run's own requests from others by their session. A change is: opening a file to
   write or to empty it, setting its size, creating, deleting or renaming a
   name (both the old and the new name), and making a folder, link, hard link
   or device node.
2. A change to a name also changes the listing of the folder that holds it, so
   that folder is noted the same way.
3. When the run ends, each input takes its noted content when there is one,
   and otherwise its content as the path stands then (ADR-0004, decision 3,
   revised). A path the run found missing stays missing, as before.
4. With passthrough the folder never sees the writes themselves, only the
   open, so the note is taken at the open for writing, not at the first write.

Not noted, by design: a path under a folder the run renamed, and a change
made through a file opened before the run started.

## Rationale

The folder already sits in front of every change to a name and every open,
so noting the old content there costs one read of each changed file and one
listing of each changed folder, once per run. Checks that change nothing in
the folder pay nothing.

## Architecture Alignment

- **The core and its points**: conforms. No change.
- **One way in and out of each body of data**: conforms. Unchanged doors.
- **The rules the architecture review holds**: conforms. No new point, call
  or seam.

Builds: Linux x86_64 and Mac arm64 (the folder is empty on the Mac).

## Acceptance Criteria

- AC-1: A run that rewrites a file it read, saves over it through a renamed
  temporary file, deletes it, or adds to a folder it listed, hands back each
  as it was when the run started, on SHA-1 and SHA-256 repositories.
- AC-2: A check that rewrites what it read runs again on the rewritten files,
  and is known once it has run on them.
- AC-3: Masthead's full check in the folder still takes no more than one fifth
  longer than in a plain checkout on the same machine.

## You Are Done When

- AC-1: `crates/folder/tests/folder.rs` passes on a cloud agent's machine.
- AC-2: `crates/checks/tests/run_checks.rs` passes.
- AC-3: `crates/folder/examples/trial.rs time`, run on Masthead, shows a time
  within one fifth, with the numbers on LAND-18.

## Falsifiability

If a kept result is found for content a check never ran on because the check
changed it, or a check that changes many files in the folder costs more than
one fifth, this record is revisited.
