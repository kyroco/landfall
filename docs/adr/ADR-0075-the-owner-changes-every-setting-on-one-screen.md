# ADR-0075: The owner changes every setting on one screen, and the server remembers its options

## Status

Accepted, December 29, 2026 (LAND-158). Revises ADR-0026, which said the
server has no settings file, and ADR-0074, which kept no options. Adds to
ADR-0072.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added.
- **R3 (one way in and out of each body of data)**: conforms. The screen reads `landfall.toml` and makes its commit through the git part, with one new call, `Git::change_file`. The saved options have one door, `saved.rs` in the server program.
- **R4 (the simplest thing that meets the results)**: conforms. The screen draws with the terminal's own codes, as `watch` does. A server that takes new settings does it by starting again, which it could do already.

## Context

Robert, December 29, 2026: "I want something like landfall-server config, we
will popup a screen where people can choose, I would like every configuration
we can add to this screen, why are you leaving some out?" The settings were in
two places: options typed after `start`, which `stop` forgot, and
`landfall.toml`, which a person had to edit, commit and push.

Robert chose, on the cards of that day: "Save and land it" for `landfall.toml`,
"Once it's idle" for when a running server takes a new option, and "Yes,
remember them" for the options after a stop.

## Options Considered

- **Keep the options in `landfall.toml`.** Everyone shares that file, and an
  agent can land it. The path of a key on one computer, and leave to run
  tests with no sandbox, belong to the owner of that computer. Not chosen.
- **Change the setup file that `--stay-up` writes.** A server in a terminal
  has none, and `stop` takes it away. Not chosen.
- **Send the new options to the running server on its socket.** Every part
  would need a way to change while it works. Not chosen.
- **A library that draws screens.** It is a large dependency for one list of
  rows. Not chosen.
- **A file in the clone that the server watches, and starts again for.**
  Chosen.

## Decision

1. `landfall-server config` shows each of the server's options and each
   setting of `landfall.toml`, and changes them. It needs a terminal. It has
   no row for `--repo`, which says which clone, not how the server runs.
2. The server's options are kept in `server.json` in `<git folder>/landfall`,
   also when `--data` keeps the rest elsewhere. An option not chosen is kept
   as not set, so it follows the default of the version that runs. The file
   holds the path of an SSH key and never the key.
3. `start` uses an option typed after it, else the saved one, else the
   default, and saves what it uses. A start that is refused, for a branch the
   remote does not have or a data folder that cannot be made, saves nothing.
   `--ssh-key` and
   `--agents-run-tests-without-sandbox` have no word that takes them back, so
   that is done on the screen.
4. The setup that `--stay-up` writes names the clone and the branch, and no
   other option, so an old value there never wins over the saved one. The
   options in the setup of an older Landfall are saved when this version first
   starts from it. Its branch is saved too, unless it is the one Landfall
   picks by itself, since that setup names a branch either way.
   Where nobody chose a branch, the setup's is used only while the remote
   cannot be asked which one to pick.
5. A running server looks at the file every 2 seconds. Once it differs from
   what the server runs with, the server waits until it is idle, 10 minutes at
   most, and starts again in the same process, as in ADR-0074. The screen
   shows the old value beside the new one until then.
6. A change to `landfall.toml` is a commit of its own in the owner's name,
   made in a copy of the repository for the screen and pushed to the shared
   branch, never forced. When somebody else moved the branch, the same
   settings are changed in the newest file and it is pushed again. Only a
   changed setting's own lines change. A file the server could not read is
   never pushed.
   When the branch or the remote changes in the same save, the commit goes to
   the branch the server lands on from then on.
7. The server's background log is always in `<git folder>/landfall`. So is
   `server.data`, which names the data folder the server last ran with, so
   that tests still running are ended when the data folder has changed.
8. The server's copy of the repository is made from the owner's clone, with
   every branch in it. When a server starts on a branch whose newest commit
   the remote's lacks, that commit is a landing waiting to go out only if
   Landfall made it and the clone does not have it. Otherwise it came from
   the clone, and the remote's branch replaces the copy's. So commits nobody
   handed in are never landed (ADR-0026), also when the branch is changed on
   the screen.

9. What the server keeps is of one repository: landings waiting to go out,
   open reds and what their tests printed, and test results. The data folder
   names the first repository it served in its file `repository`, and each
   other one has a folder of its own under `repositories`. So nothing of one
   goes out to another, and a server that goes back to one finds what it left
   there. A repository is told by its host and path, so a new way to sign in,
   such as ssh for https, keeps its data, and one that is renamed starts with
   new data. Two remotes that differ only by account, port or letter case
   count as one repository, and share it. Data from an older Landfall names none, so the address git last
   fetched it from tells, and data that does not tell is left alone.

## Rationale

A file in the clone works the same for a server in a terminal, under launchd
and under systemd, and it is there when no server runs. Starting again is the
one way of taking options that every part already has.

The commit does not go through a hand-in. A hand-in is work to be merged and
answered, and here the owner waits at a screen for one small file. A branch
that takes pushes only from the server's key takes this one too, since the
screen signs in with the same key.

## Architecture Alignment

- **The core and its points**: conforms. Nothing changes there.
- **What each build carries**: conforms. The server's program takes two more
  crates: `toml_edit`, which changes one setting and leaves comments as they
  are, and `unicode-width`, which says how many columns a letter takes. The
  helper's program uses neither.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: A running server goes on with a saved option once it is idle, and one started later uses it.
- AC-2: An option typed at `start` is used and saved in place of the old one.
- AC-3: Saving changes only the chosen settings of `landfall.toml` on the shared branch, on top of what others changed meanwhile.
- AC-4: A change that cannot land changes nothing, and stays on the screen.
- AC-5: Leaving without saving, or having no terminal, changes nothing.

## You Are Done When

- AC-1 to AC-5: the `land_158` tests in `crates/landfall/tests/remote.rs` and
  in `crates/landfall/src/bin/landfall-server/toml_file.rs` pass.

## Falsifiability

If owners are surprised that a plain `start` remembers an option from weeks
ago, `start` says which saved options it uses.
