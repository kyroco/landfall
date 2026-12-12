# ADR-0014: The owner starts Landfall in a repository with one command, adds and takes away agents with one more, and settings live in two files

## Status

Replaced by ADR-0026, December 12, 2026 (LAND-35): the server has no settings file; `serve` reads its defaults from the clone, and `init` writes only `landfall.toml`.

`add-agent` and `remove-agent` are replaced by `new-token`, ADR-0020 (December 9, 2026).

Accepted, December 7, 2026 (LAND-15).

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core gains one call on a point it already has, and still depends on nothing but Rust's standard library.
- **R2 (every job is a declared point with a stand-in)**: conforms. `GitWork` gains `read`, the bytes of a file at a commit, and the stand-in fills it. No point is added.
- **R3 (one way in and out of each body of data)**: conforms. The server reads `landfall.toml` from the shared branch only through `GitWork::read`. The agents file is still reached only through `crates/door/src/agents.rs`, which the owner's commands call. The server's own settings file is read in one function of the server program, and nothing else reads it.
- **R4 (the simplest thing that meets the results)**: conforms. Four commands on the program that already exists, one small settings file, and defaults taken from the repository itself.

## Context

Robert: "Last but not least this needs to be easily installable and
configured." Until now an owner had to start `landfall-server` with every
flag typed out, and add an agent by calling a library function. LAND-15 asks
for one command to start on any repository that already exists, one to add
an agent and one to take it away, a set-up command that writes every setting
with what it does, and a plain answer when a setting is wrong.

## Options Considered

- **The owner's commands on the `landfall` program, as `landfall serve`.**
  ADR-0012 keeps the server's parts out of the agent's program. Not chosen:
  the commands go on `landfall-server` (foreman ruling).
- **The server's settings (branch, address, GitHub copy) in `landfall.toml`.**
  One file, but `landfall.toml` is an input of every check, so changing where
  landings are copied would make every check run again. Not chosen.
- **The server's settings as flags only.** Meets "starts with working
  defaults", but no file shows every setting, and the owner types them at
  every start. Not chosen.
- **`landfall.toml` for the checks, and a small `settings.toml` in the
  server's data folder for the server's own settings, a flag winning over the
  file.** Chosen (foreman ruling).

## Decision

1. `landfall-server` has four commands, each run in the repository, from any
   folder of it, with no flag needed:
   - `serve` starts the server. Its defaults come from the repository: the
     branch HEAD names, the data folder `<git folder>/landfall`, the address
     `127.0.0.1:7777`, and no copy to GitHub. It prints its address first,
     then the branch, whether landings are copied to GitHub and how to turn
     that on, and the command an agent's machine runs to connect.
   - `init` writes `landfall.toml` in the working folder and `settings.toml`
     in the data folder, each with every setting shown and one sentence
     saying what it does, and leaves a file that is already there as it is.
     The owner only has to fill in the checks and commit the file.
   - `add-agent <name>` prints the agent's new token once, and the command to
     run on its machine with that token, naming the address the server last
     listened at, which `serve` keeps in the file `address` in the data
     folder. `remove-agent <name>` takes the agent's access away; the server
     reads the agents file on every request (ADR-0012), so it holds at once.
     The agents file is locked with a file lock while it is rewritten, so
     owner commands run side by side lose no agent.
   - `--repo <path>` and `--data <folder>` point any of them elsewhere.
2. The server's own settings are `branch`, `listen` and `copy_to`, in
   `settings.toml` in the data folder, so they are no check's input. A flag
   (`--branch`, `--listen`, `--copy-to`) wins over the file. The key for
   GitHub is never in a file: it is read from the machine setting
   `LANDFALL_GITHUB_TOKEN` (ADR-0006). With `copy_to` set and no key there,
   `serve` stops, since GitHub would refuse every copy.
3. `landfall.toml` holds only the checks. A name it does not know, such as
   `[check]`, is a mistake, since a misspelled table would quietly run no
   check. No answer about `landfall.toml` quotes it, neither a name in it
   nor the TOML reader's own words, since an agent can land that file and
   the server's answer reaches its log: each names the line of the mistake
   and what a right one looks like. An answer about `settings.toml`, which
   only the owner writes, may name a value set there, such as a branch the
   repository does not have, but never the TOML reader's own words.
4. On a mistake in either file, or in a flag, `serve` stops before it
   listens, and says which setting is wrong and what a right value looks
   like. A mistake in `landfall.toml` on the shared branch is found by
   `serve`, which reads it with `GitWork::read`, and by an agent's
   `landfall start`, whose helper reads it in the agent's folder with the
   same reading.
5. Run in a working clone where the shared branch is checked out, `serve`
   says one sentence more, which the readme repeats: Landfall moves that
   branch as work lands, so do not commit on it in that folder; work in
   another clone, or on another branch. Nothing more is built for it.

## Rationale

The repository already knows its branch and where git keeps its data, so the
owner types nothing more than the command. Keeping the server's settings
beside its data, not in the tree, keeps every kept result valid when the
owner changes where landings are copied. Reading `landfall.toml` when the
server starts means the owner hears of a mistake at once, not later from
every agent.

## Architecture Alignment

- **The core and its points**: conforms. `GitWork::read` is filled by the git part and the stand-in.
- **One way in and out of each body of data**: conforms. The repository's files only through `GitWork`, the agents file only through `agents.rs`, the server's settings file only in the server program.
- **The rules the architecture review holds**: conforms. Only `crates/landfall` names parts: the server program uses the checks part's reading of `landfall.toml` and the git part's `Git::find`. Tests go through the commands, on SHA-1 and SHA-256 repositories.

Builds: Linux x86_64 and Mac arm64. The server and its commands run on both.

## Acceptance Criteria

- AC-1: In a working clone with no Landfall settings, `landfall-server serve`
  run from a subfolder starts, and prints its address and the command an
  agent's machine runs.
- AC-2: `add-agent` prints a token once that the agent's helper works with;
  adding the same name again is refused; `remove-agent` refuses the agent's
  next request and leaves other agents working.
- AC-3: `init` writes both files with every setting shown, and a check
  filled in and committed runs.
- AC-4: An unknown table or broken TOML in `landfall.toml`, and an unknown
  setting, a bad address, a bad GitHub repository or a missing branch in
  `settings.toml`, each stop `serve` with an answer naming the setting and a
  right value; the agent's `landfall start` says the same of `landfall.toml`.

## You Are Done When

- AC-1 to AC-4: `crates/landfall/tests/command_line.rs` passes on Linux, for
  both formats.

## Falsifiability

If owners want the server's settings kept in version control after all, the
settings file moves into the repository, and changing it is weighed against
every check running again.
