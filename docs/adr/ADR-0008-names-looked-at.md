# ADR-0008: A name a check only looked at is an input: a file by its content, anything else by its kind

## Status

Accepted, December 7, 2026 (LAND-17).

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core gains a flag on `Input`
  and a `kind` reading of a content id, and names no part.
- **R2 (every job is a declared point with a stand-in)**: conforms. No new
  point or call. The stand-ins name content with its kind and compare a folder
  or link only looked at by its kind, as the real parts do.
- **R3 (one way in and out of each body of data)**: conforms. The kind comes
  back inside the content id that `GitWork::content` and `AgentFiles::content`
  already hand back, so the results part still reads nothing of the
  repository itself.
- **R4 (the simplest thing that meets the results)**: conforms. One flag, one
  word in front of each content id, and the kernel keeps no names.

## Context

A check's result is kept under what it read. ADR-0004 notes files opened,
folders listed and paths missing, and names a gap: a check also looks at a
name without opening it (`test -f`, `os.path.exists`, a language searching its
import path), and asks for a path through a file (`a.txt/x`), which the kernel
answers itself after looking up `a.txt`. Neither was an input, so a pass could
be reused after such a name was deleted or became another kind. Two things
stood in the way: nothing said what kind a content id names, and the kernel
kept looked-up names for a day, so a second run never asked the folder.

## Options Considered

- **Key every name looked at by its kind only.** First chosen, then turned
  down by the foreman on evidence from LAND-5: build tools (cargo, make, mix)
  judge their kept build output by looking at each source file without
  opening it, so a warm run reads only its output and, keyed by kind, would
  answer "passed" after a source changed. Not chosen.
- **New calls on `GitWork` and `AgentFiles` for the kind of a path, and a
  second reader on `ResultStore::lookup`.** Works, but adds a call to two
  points and every part and stand-in behind them. Not chosen.
- **Put the kind in front of every content id (`file:`, `folder:`, `link:`).**
  The id already passes through every point, so the results part can read the
  kind from it with no new call. It also stops a file and a link, or a file
  and a folder, with the same bytes from sharing an id. Chosen.
- **Clear the kernel's names when each run starts.** Two runs at once would
  still hide names from each other. Not chosen; the kernel keeps no names.

## Decision

1. A content id is the kind of what is there, a colon, then the id as before:
   `file:<id>`, `folder:<id of its listing>`, `link:<id>`. A program file is a
   `file`. A pipe, socket or device in a folder is `other:` with no bytes
   read, since no commit holds one and reading a pipe can wait for ever.
   `landfall_core::kind` reads the kind from an id.
2. `Input` gains `looked`: true when the check only looked at the name. Its
   `content` is the content id as now, named by the folder when the run ends,
   not read by the check. A file counts by that content id; a folder or link
   counts only by its kind.
3. The folder notes each name a lookup finds there as looked at, for the run
   that asked. A name also opened or listed keeps that input instead. Git's
   own `.git` is left out, since every served folder has it and no commit does.
4. The kernel keeps no looked-up name (ADR-0004, decision 5, revised), so
   every look at a name reaches the folder. It still keeps attributes for a day.
5. The results part keeps a name looked at marked as such in its read set: a
   file by its content id, a folder or link by its kind. So a file's new
   bytes, a change of kind or the name going away each run the check again,
   and a folder's new names or a link's new target do not.
6. That rule is one function in the core, `counted`. The results part, the
   stand-ins and the flow all use it, so the flow names another agent in news
   (a failed check, or work nearby) only for a change that counts, and a
   failed result hands back its inputs with their flag, not bare paths.

## Rationale

The kind rides inside a value every part already hands back, so the change
adds no call to any point. Keeping no names costs one more request to the
folder per name a program looks at, and naming each looked-at file's content
costs one read of it when the run ends; both are timed in AC-3.

## Architecture Alignment

- **The core and its points**: conforms. `Input` and the content id are plain
  values declared in `points.rs`.
- **One way in and out of each body of data**: conforms. Unchanged doors.
- **The rules the architecture review holds**: conforms. No new point, call
  or seam.

Builds: Linux x86_64 and Mac arm64 (the folder is empty on the Mac).

## Acceptance Criteria

- AC-1: A run's inputs hold each name it looked at without opening, with its
  kind, and the file on the way to a path through a file.
- AC-2: A kept pass with a name looked at is not found when that file's
  bytes change, when the name goes away or when it changes kind, and holds
  when a folder looked at gains or loses a name or a link looked at points
  elsewhere.
- AC-3: Masthead's full check in the folder still takes no more than one fifth
  longer than in a plain checkout on the same machine.

## You Are Done When

- AC-1: `crates/folder/tests/folder.rs` passes on a cloud agent's machine.
- AC-2: `crates/results/tests/results_by_inputs.rs` passes.
- AC-3: `crates/folder/examples/trial.rs time`, run on Masthead, shows a time
  within one fifth, with the numbers on LAND-17.

## Falsifiability

If a check's result changes because of a name the notes did not hold, or the
folder costs more than one fifth on a real check because the kernel keeps no
names, this record is revisited.
