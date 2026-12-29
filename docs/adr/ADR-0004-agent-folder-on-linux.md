# ADR-0004: An agent's folder on Linux is a FUSE mount over a plain checkout, and the kernel moves file contents

## Status

Accepted, December 7, 2026 (LAND-2).

Revised December 7, 2026 (LAND-17, ADR-0008): names looked at without opening
are now noted, the kernel no longer keeps looked-up names (decision 5), and
content ids start with their kind (decision 7).

Revised December 7, 2026 (LAND-18, ADR-0010): a path the run changed is named
as it was just before the first change to it after the run read it (ADR-0010
says which changes count), not after the run (decision 3).

Revised December 16, 2026 (LAND-66, ADR-0038): on a Mac the folder is a plain
checkout with no file list, and the agent runs its own tests (decision 1).

## Principle Alignment

- **R1 (the core names no part)**: conforms. The folder is its own crate, `crates/folder`, and the core does not name it.
- **R2 (every job is a declared point with a stand-in)**: conforms. It fills `AgentFiles`, which keeps its stand-in, and a run's reads come back through the point's own `run` call.
- **R3 (one way in and out of each body of data)**: conforms. The agent's folder is a new body of data, and only this crate serves it. It does not touch the server's repository, which stays behind `GitWork`.
- **R4 (the simplest thing that meets the results)**: conforms. One mount, one note per open, listing or missing name, and nothing kept between runs.

## Context

Landfall keeps a check's result under the exact content of what the check
read. So the helper must know, with no help from the check, every file a
check opened, every folder it listed, and every path it asked for that was
not there, inside the agent's folder, in any language and across the
processes the check starts. In the research the recorder was `strace`, and
it made checks about 4 times slower. The brief allows one fifth. Robert does
not need a Mac folder now ("I don't need mac file reading right now"), and
the agents run on Linux as root, on one cloud machine image.

## Options Considered

- **Trace the check's system calls (`strace`, ptrace).** Sees everything, but
  stops the check at every call. About 4 times slower in the research. Not
  chosen.
- **Watch the files with fanotify.** Cheap, but it never hears about a path
  that was not there, so a check that looks for a file and finds none would be
  kept as if it never looked. Not chosen.
- **Load a library into every process (`LD_PRELOAD`).** Misses programs that
  do not use the C library, such as Go programs and static tools. Not chosen.
- **A program loaded into the kernel (eBPF).** Sees everything at low cost,
  but needs rights and kernel features that vary between machines and is a
  large thing to build. Not chosen.
- **Serve the folder with FUSE, over a plain checkout.** The kernel asks the
  helper each time a name is looked up, a file is opened or a folder is
  listed, from any process and any language. With FUSE passthrough the kernel
  then reads and writes the checkout's file itself, so file contents never
  pass through the helper. Chosen.

## Decision

1. The crate `crates/folder` fills `AgentFiles` with `LinuxFolders`. It is
   Linux only and builds empty on a Mac.
2. Starting work clones the repository with the git library (gix, both
   formats) into a checkout beside the folder, points the branch the clone
   starts on at the commit asked for, and checks it out. The folder is a FUSE
   mount of that checkout, so the agent works on that branch with git as it
   always does. Cloning from a path on the same machine makes gix start
   `git-upload-pack`, as `git clone` itself does. A repository with
   submodules is refused in plain words, since their files are not checked
   out and git in the folder would see them as deleted.
3. `AgentFiles` gains `run`, so a command's reads come back through the point.
   It runs the command in the folder in a new session, and hands back its exit
   status and what it read, each path with its content id as `content` names
   it after the run, or as it was just before the first change to it after
   the run read it (ADR-0010), or none when it was missing. A read belongs to a run when
   the process asking has that run's session id, so the processes a command
   starts count, and two runs at once each get only their own reads. Other
   folders refuse `run` unless they can see what a command reads.
4. What is noted: an open, a create or a link read is "opened"; opening a
   folder is "listed"; a name that is looked up and not there is "missing".
   When a path is missing from a folder that is itself missing, only the first
   missing name is noted, since nothing under it can be there without it.
   Opening a file notes every name it has, since the kernel says which file
   and not by which name. A run that read a name that is not text is refused,
   since an input names its path as text.
5. The kernel may keep attributes for a day, because nothing but the folder
   changes the checkout. It keeps no name, found or missing, so every look at
   one reaches the helper and is noted (ADR-0008).
6. File contents use FUSE passthrough when the kernel and the helper's rights
   allow it, and otherwise come through the helper.
7. The content of a path in the folder is named the way the git part names
   it: its kind (ADR-0008), then for a file or link the id git would give its
   bytes, for a folder the id of its listing. Git's own `.git` folder is left out of the top listing,
   since no commit holds it.

Not noted, by design: reads by a process that leaves the run's session. A
process still in the session when the run's first process ends is stopped
then (ADR-0068).

Looking at an existing name without opening it (such as `test -f`), and a
path through a file (such as `a.txt/x`), were a known gap here, closed by
ADR-0008.

## Rationale

FUSE is the only option that sees missing paths, every language and every
process at once, and passthrough removes the cost that made tracing slow: the
helper is asked only about names, opens and listings, and the kernel keeps
the answers it can. It needs nothing installed on the cloud machine image: the
kernel's FUSE module is there and the helper runs as root.

## Architecture Alignment

- **The core and its points**: conforms. A real part for `AgentFiles`, in its
  own crate.
- **One way in and out of each body of data**: conforms. Only this crate
  reads and writes the agent's checkout, and the agent reaches it only through
  the folder.
- **The rules the architecture review holds**: conforms. The core gains one
  call on its point, `AgentFiles::run`, which refuses by default, so every
  other folder and the stand-in work unchanged, and it names no part.

Builds: Linux x86_64 and Mac arm64 (empty on the Mac).

## Acceptance Criteria

- AC-1: In a folder served from a commit of a SHA-1 and of a SHA-256
  repository, every file reads as git holds it (content, the executable mark,
  links), and the agent changes, adds and deletes files and commits with git.
- AC-2: A run hands back every file opened, folder listed and path missing,
  by the command and the processes it starts, and two runs at once each get
  only their own.
- AC-3: On Masthead's full check, the notes miss nothing a system trace of the
  same run shows inside the folder.
- AC-4: Masthead's full check in the folder takes no more than one fifth
  longer than in a plain checkout on the same machine.
- AC-5: It runs on a cloud agent's machine as it comes.

## You Are Done When

- AC-1, AC-2 and AC-5: `crates/folder/tests/folder.rs` passes on a cloud
  agent's machine.
- AC-3 and AC-4: the trial in `crates/folder/examples/trial.rs`, run on
  Masthead, shows no miss and a time within one fifth, with the numbers on
  LAND-2.
- Not done here: running a check through the helper and keeping its result
  (LAND-5), and getting the repository onto the agent's machine from the
  server (LAND-9).

## Falsifiability

If a check's result changes because of a read the notes did not hold, this
record is revisited. If the folder costs more than one fifth on a real check,
or a cloud machine image comes without FUSE, the choice of FUSE is revisited.
