# ADR-0018: "Start work" is refused while a program sits inside the agent's folder, and the answer says to leave it

## Status

Accepted, December 7, 2026 (LAND-21).

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core does not change.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point changes. The check runs in the helper before it asks the server anything, as the check for commits not handed in does (ADR-0015).
- **R3 (one way in and out of each body of data)**: conforms. The check reads only the list of running programs the system keeps in `/proc`. It reads no file of the repository and no result.
- **R4 (the simplest thing that meets the results)**: conforms. One function of about twenty lines in the helper, and no new setting.

## Context

The first real use of v0.1.0 (MAST-78) found that an agent whose shell sits
inside its folder, and that asks to start work again, gets "could not take
the folder down: Device or resource busy". An agent's shell is very often
inside its folder. The folder part asks the system to take the mount down
lazily, so the path is already gone when the error comes back, while the
shell still sees the old files. The agent is told nothing it can act on.

## Options Considered

- **Let the new work start anyway.** The old mount is already detached, so
  a new one could be served at the same path. But the agent's shell would go
  on seeing the old, detached folder and not the new one, with nothing to
  tell it so. Not chosen.
- **Refuse the start before anything is taken down, and say in one sentence
  to leave the folder and ask again.** Chosen.

## Decision

1. Before the helper asks the server to start work, it looks for a running
   program whose working folder, or one of whose open files, is inside the
   folder it last gave the agent. It matches the folder by its real path.
   It leaves itself out, since it may have been started from inside the
   folder and it never needs to leave.
2. When it finds one, it does not ask the server. It answers in one
   sentence that the folder is in use by a program inside it, such as a
   shell whose working folder is there, so it was kept as it is, and that the
   agent should leave the folder, for example with `cd ~`, then start work
   again. Nothing is taken down and nothing of the agent's changes.
3. A machine without `/proc` (a Mac, where no folder is served) finds
   nothing, so the start goes on as before.

## Rationale

The answer tells the agent the one thing it needs to do, and the folder keeps
serving the shell it is in, so nothing is lost and nothing is half done.

## Architecture Alignment

- **The core and its points**: conforms. No change.
- **One way in and out of each body of data**: conforms. Nothing new is kept.
- **The rules the architecture review holds**: conforms. The test goes through the command line and the MCP tools, against a real server and real helpers, on SHA-1 and SHA-256 repositories.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: An agent with landed work whose folder has a program inside it asks
  to start work, and is told in one sentence that the folder is in use by a
  program inside it and to leave the folder and ask again; its folder still
  serves its files.
- AC-2: Once that program has left the folder, the same agent's start work
  gives it a new folder.

## You Are Done When

- AC-1 and AC-2: `tokens_are_each_agents_own_and_problems_say_what_to_do_sha1`
  and `_sha256` in `crates/landfall/tests/command_line.rs` pass on Linux.

## Falsifiability

If agents are refused because of programs they cannot see or leave, such as
another user's program holding the folder, the helper names the program in
the answer, or the start takes the folder down lazily as option one did.
