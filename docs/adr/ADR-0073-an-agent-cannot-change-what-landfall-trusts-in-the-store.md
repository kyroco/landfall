# ADR-0073: An agent's commands cannot change what Landfall trusts in the store

## Status

Accepted, December 29, 2026 (LAND-154). Revises ADR-0071 Decision 5, which
said the sandbox keeps writes in the folder, the worktree's own git folder and
the temporary folder.

## Principle Alignment

- **R1 (the core names no part)**: conforms. Nothing in the core changes.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point changes.
- **R3 (one way in and out of each body of data)**: conforms. The store is still the merge part's own, and the agent's commits still reach the server's repository only through the git part's `take_in`.
- **R4 (the simplest thing that meets the results)**: conforms. Two files move, one sandbox setting is added, and two variables are set on the agent and cleared for its tests.

## Context

On Linux, a test that an agent ran inside Claude Code's sandbox could write
most of the store, `.git/landfall/merge.git`: its `objects`, `refs`, `HEAD`,
`info` and its root. Claude Code lets a sandboxed command write a linked
worktree's whole common git folder, and every agent's folder is a worktree of
the store. Two files that Landfall trusts outside the sandbox lived there:

- `landfall-setup.json`, the setup line, which Landfall runs in every folder
  with the network and the owner's keys;
- `landfall-passed.json`, where each test last passed, which decides which
  tests a run skips.

The commits and refs there are what runners check out and run. Robert,
December 29, 2026: "Open an issue for all 3 and get them fixed".

## Options Considered

1. Block writes to the whole store. Claude Code then also blocks the folder's
   own `worktrees/<name>`, which sits inside it, and git cannot write its
   index. Rejected.
2. Move the store out of the worktrees' reach, with a store per agent folder.
   It would change how every merge brings its commits. Rejected as more
   machinery than the fix needs.
3. Move the two files beside the store, block writes to the store's parts
   that Landfall trusts, and have git in the agent's folder write its new
   objects to the folder's own git folder. Chosen.

## Decision

1. The setup line is kept in `merge.setup.json` and where tests last passed in
   `merge.passed.json`, in the server's folder beside the store, which the
   sandbox cannot write. When the server starts, the old setup file in the
   store is taken away, so the setup agent is asked once more, since Landfall
   runs that line outside the sandbox. The old record of passed tests is moved
   beside the store the first time it is read, so a break in the first run
   after the update is still blamed on its landing.
2. Each agent's sandbox settings refuse writes to the store's `objects`,
   `refs`, `reftable`, `info`, `HEAD`, `packed-refs` and `description`. On
   Linux the sandbox refuses only a path that is there, so Landfall makes an
   empty `packed-refs` and an empty `info` folder when the store has none. The
   store is made with refs kept as files, whatever the owner's git makes by
   default, so the refs are where the settings name them.
3. Each agent starts with `GIT_OBJECT_DIRECTORY` set to `objects` in its
   folder's own git folder, and `GIT_ALTERNATE_OBJECT_DIRECTORIES` set to the
   store's, so `git add` and `git commit` still work. The commands Landfall
   writes for the tests give the folder's objects to git only as objects to
   read, so a test's own repositories keep their objects where git and other
   tools look for them, and the tests still see the agent's commits. When the
   supervising agent ends, Landfall reads its commits from there, packs them,
   and the git part takes the pack in, which works out each object's id from
   what it holds. An object planted there under another's id is not taken.
4. Landfall's git on the store is given `GIT_COMMON_DIR` as the store itself,
   as its git in a folder already is (ADR-0071 Decision 7). A sandboxed
   command can add a new file at the store's root, and a `commondir` file
   there would otherwise send git to a repository the command made, whose
   settings and hooks would run outside the sandbox. Claude Code's sandbox
   already refuses writes to the store's `config` and `hooks`, which a run on
   Linux showed.
5. Four more places are hidden: `~/.claude/.credentials.json` (Claude Code's
   own sign-in on Linux), `~/.cargo/credentials`, `~/.pypirc` and
   `~/.config/git/credentials`.
6. SECURITY.md and the security page say what was missing: Claude Code still
   lets every agent run its own read-only commands, such as `cat` and `git
   blame`, on files inside its folder, and a test sees the server's
   environment variables.

## Rationale

Landfall runs the setup line and the runners outside the sandbox, so anything
they read must be out of a sandboxed command's reach. The data folder already
is, which is why the commands and the running markers live there. Blocking the
store's parts keeps the worktrees' own folders writable, so git works as it
did.

What stays open: a command can still add a new file at the store's root, such
as `shallow`, since the root cannot be blocked without blocking the worktrees.
A `shallow` file changes which commits git thinks are parents. It can make a
merge or a fix fail, and the runners still check every landing, but it is not
refused.

The old record of passed tests is brought along although a test could have
changed it before the update. Dropping it would leave every break in the first
run unblamed, and a change made before the update has already had its effect.
The setup line is not brought along, since Landfall runs it.

## Architecture Alignment

- **Points**: conforms. No point changes.
- **Simplest thing**: conforms. No new process, file format or setting.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: the setup line and the passed tests are read from and written to the
  data folder, not the store.
- AC-2: every agent's settings refuse writes to the store's `objects`, `refs`,
  `HEAD` and `packed-refs`, and hide `~/.claude/.credentials.json`.
- AC-3: the supervising agent's commit is still taken in and landed.

## You Are Done When

- The tests of `crates/merge` and `crates/landfall` pass.
- On Linux with bubblewrap, a sandboxed test cannot write the store's
  `objects`, `refs` or `HEAD`, and a supervising agent still commits.

## Falsifiability

This is wrong if a sandboxed command can change a commit, a ref, the setup
line or the passed tests that Landfall uses outside the sandbox, or if the
supervising agent can no longer commit.
