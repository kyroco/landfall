# ADR-0078: The owner lists more commands the fixing agent may run, on the server's computer

## Status

Accepted, December 29, 2026 (LAND-166). Adds to ADR-0071 and ADR-0075.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point changes. The merge part is given the list when it is made, as it is given the leave to run tests with no sandbox.
- **R3 (one way in and out of each body of data)**: conforms. The list is one more of the server's options, read and written only through `saved.rs`.
- **R4 (the simplest thing that meets the results)**: conforms. Landfall already writes each test command into a file and allows only that file. These are written and allowed the same way.

## Context

Some breaks can only be fixed with the repository's own build. A test in Korium
wanted new values in a file that `node site-korium/build.mjs` works out. The
fixing agent may run only the tests, the checks and a few git commands
(ADR-0071), so it failed twice, and said it could not work the values out with
the tools it was allowed.

Robert, December 29, 2026, to the plan "let a repository list extra commands
the fixing agent may run. This does widen the lockdown, but only for commands
you list yourself": "fix the landfall ones". Asked where the list should be, he
chose "On the server's computer".

## Options Considered

- **A setting in `landfall.toml`.** Every server would share one list, but work
  handed in can change that file, so an agent could add to the list of the next
  one. Not chosen: this is Robert's choice above.
- **Allow the command by its text.** Not chosen, for the reason in ADR-0071: a
  command can be several lines of shell, and Claude Code matches a rule against
  one command line.
- **Guess the build from the repository, or ship a ready-made list.** Not
  chosen: only the owner can say what an agent may run.

## Decision

1. `landfall-server start --fixing-agent-may-run '<command>'`, given once for
   each command, lists what the fixing agent may run beside its tests and
   checks. `landfall-server config` has a row for the list under THIS SERVER.
   Nothing is listed until the owner lists it.
2. The list is saved in `server.json` with the other options (ADR-0075). The
   commands typed at `start` are the whole list and take the place of the saved
   one. With none typed, the saved list is used. The last one is taken back on
   the screen.
3. Before the fixing agent starts, Landfall writes each command into a file of
   its own, `command-1` and on, beside `list`, `run` and `check-1`. The prompt
   names each file and the command it runs.
4. The rule for such a file has no star, so Claude Code refuses it with
   anything after it. The tests keep their star, since `run` takes the names of
   tests.
5. The command runs in the same sandbox as the tests, with no network, the same
   hidden places and the same parts of the store it cannot write. Where the
   sandbox cannot run, the agent gets none of these commands, as it gets no
   tests, unless the owner started the server with
   `--agents-run-tests-without-sandbox`.
6. The merge agent and the setup agent are given none of them.

## Rationale

A listed command runs the repository's code, and an agent can change that code
first. So the list does not limit what the command can do. The sandbox does, as
it does for a test. That is why the list follows the tests where there is no
sandbox.

What the command changes is landed and tested as any other fix.

A change to `landfall.toml` cannot add to the list. A landed test can do anything
the server's owner can, as `SECURITY.md` says, so it could change the server's
own files, this list among them. That gives nobody anything new, since such a
test already runs with no sandbox.

## Architecture Alignment

- **The server**: conforms. It keeps one more option of its own, and hands it to
  the merge part when it makes that part.
- **One way in and out of each body of data**: conforms. The list is read and
  written through `saved.rs` with the server's other options.
- **Points**: conforms. The fixer still fills the `Fixer` point, and the core
  knows nothing of the list.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: The fixing agent is told of each listed command, may run it exactly as
  listed, and is refused it with anything added, and any other command.
- AC-2: With nothing listed, its list is what it was.
- AC-3: With no sandbox, it gets none of them by default, and gets them with
  `--agents-run-tests-without-sandbox`.
- AC-4: A landed change to `landfall.toml` adds nothing to the list.

## You Are Done When

- AC-1, AC-3 and AC-4: the `land_166` tests in `crates/landfall/tests/remote.rs`
  pass. That Claude Code refuses the rest was seen with the real program on
  Linux, in its sandbox.
- AC-2: `what_nobody_took_on_is_fixed_by_one_supervising_agent_sha1` passes.

## Falsifiability

This is wrong if a fixing agent runs a listed command with anything added to
it, or if a change to `landfall.toml` changes the list.
