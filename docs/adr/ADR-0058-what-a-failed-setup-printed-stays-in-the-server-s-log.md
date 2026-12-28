# ADR-0058: What a failed setup printed stays in the server's log, and the remote is told only which command failed

## Status

Accepted, December 28, 2026 (LAND-119). Revises ADR-0039, Decision 3, and adds to ADR-0047, Decision 2, and ADR-0031, Decision 1, for the setup only.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added or changed.
- **R3 (one way in and out of each body of data)**: conforms. Notes and reds are still written only through the parts that own them. Only the words they are given change.
- **R4 (the simplest thing that meets the results)**: conforms. The setup's own runner logs the end of what it printed, and the reason it hands back names only the command.

## Context

ADR-0039 Decision 3 says that when the setup line fails, the log names the
line and the last five lines it printed. The reason that held those lines
went further than the log. A check runner hands it to the note that says a
landing was not checked (ADR-0047 Decision 2), and to the red that says no
folder can be made ready (ADR-0031). Both are pushed to the remote.

A setup line often compiles the code, and a compiler prints the line of code
that is wrong. In the review of Landfall 1.0.3 (LAND-119), a file with a
mistake on the line that held a key put that key into the server's log and
into the note on the remote. CLAUDE.md says no content of a user's files goes
into a log. SECURITY.md lists "what is in your files" in the log or on the
remote as a problem to report.

Robert was asked on December 28, 2026: "should those five printed lines stop
going to GitHub and stay only in the log on your Mac?" The option as he was
given it: "GitHub gets only which command failed. The five lines stay in the
server's log on your Mac, where you need them to fix the problem. The rule in
CLAUDE.md would then need an exception for that log." He answered: "yes".

## Options Considered

- **Leave it as it was.** A key in a file can reach GitHub. Not chosen.
- **Keep the lines out of the log too.** The owner then cannot see why the
  setup failed without running it by hand. Not chosen.
- **The lines go only into the server's log, and the remote is told which
  command failed.** Chosen.

## Decision

1. When the setup line fails, the server's log on the owner's machine names
   the line, how it ended, and the last five lines it printed. This is the
   one exception to the rule that no content of a user's files goes into a
   log.
2. Nothing the setup printed goes onto the remote: not into a note, an
   answer or a red. The remote is told which command failed and how it
   ended, such as its exit status.
3. This is about the setup line only. What a failing test or check prints
   still goes into its red, as ADR-0031 and ADR-0035 say.

## Rationale

The owner needs the lines to fix the setup, and the log on their own machine
is where they look. Agents on the remote need to know only that no folder can
be made ready and which command failed, so they do not blame their own work.

## Architecture Alignment

- **The core and its points**: conforms. Only `crates/merge` changes. The
  setup's runner (`run_setup` in `crates/merge/src/setup.rs`) is the only
  code that sees what the setup printed. It writes the end of it to the log
  and hands back a reason with only the command and how it ended, so every
  way that reason travels (the merge agent's prompt, the "not checked" note,
  the setup red, a supervising agent's fault) carries no printed line.
- **One way in and out of each body of data**: conforms, as R3 says.
- **The rules the architecture review holds**: conforms. The scenario is
  tested through the real server in SHA-1 and SHA-256.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: A landing after which no folder can be made ready gets one red. The
  red names the command, and neither the red nor the landing's note holds
  what the setup printed (LAND-119).
- AC-2: The server's log holds what the setup printed (LAND-119).

## You Are Done When

- AC-1 and AC-2: `a_repository_is_set_up_once_and_every_run_starts_set_up`
  in `crates/landfall/tests/remote.rs` passes in both formats.

## Falsifiability

This is wrong if an owner cannot fix a failing setup from the log alone, or
if a note, an answer or a red on the remote is found to hold a line the setup
printed.
