# ADR-0071: Each agent runs only what it needs, in Claude Code's sandbox where the machine has one

## Status

Accepted, December 28, 2026 (LAND-148). Revises ADR-0032 Decision 4, and
ADR-0039, where the setup agent tried its line itself. Narrows ADR-0057: a
copy a merge or supervising agent used is no longer kept (Decision 8).

## Principle Alignment

- **R1 (the core names no part)**: conforms. Only the merge part changes.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point changes, and the stand-in merge step is untouched.
- **R3 (one way in and out of each body of data)**: conforms. The merge part still reads `landfall.toml` through the git part, from the shared branch.
- **R4 (the simplest thing that meets the results)**: conforms. Claude Code's own permission rules and sandbox do the refusing. Landfall writes the commands an agent may run into files of its own, and names them in the rules.

## Context

The first outside feedback on Landfall, December 28, 2026, said that the merge
and check agents could run any shell command except `git push` while reading
commit messages other agents wrote, and that the README said nothing about it.

Robert, the same day: "on point 1 he's right. while adding a security section
is important and we will, what tools does landfall really need to run, and can
we limit it to that?" Then, to the plan in LAND-148: "yes and also the other 4
issues get them all fixed".

Until now each agent was started with `--allowedTools "Bash ..."` and one
refusal, `Bash(git push:*)`. ADR-0032 Decision 4 said plainly that this was
not a wall, and that instructions planted in a commit message could reach the
owner's files and git sign-in. The check agent the feedback names was removed
in LAND-99, so three agents are left: the merge agent, the supervising agent
that fixes breaks (ADR-0056), and the setup agent (ADR-0039).

## Options Considered

- **Keep the shell, and tell the agents more firmly.** Not chosen: words in a
  prompt are what a planted instruction overrides.
- **Allow the test commands by their text.** Not chosen: the commands in
  `landfall.toml` are often several lines of shell, and Claude Code matches a
  rule against one command line.
- **Write each command into a file of Landfall's, and allow only those
  files.** Chosen.
- **Claude Code's sandbox alone.** Not chosen: with `autoAllowBashIfSandboxed`
  it runs any command, and it does not cover the file tools. It is used beside
  the lists.

## Decision

1. Each agent gets a list, and everything else is refused. It is started with
   `--tools`, which takes away every tool but the ones named, and with
   `--allowedTools` and `--disallowedTools`, in `--permission-mode dontAsk`:

   | Agent | Tools | May run |
   | -- | -- | -- |
   | Merge agent | Bash, Read, Edit, Write, Glob, Grep | The file tools in its own folder; `git log`, `git show` and `git status`; `git rm`, `git mv` and `git clean`; the commands Landfall writes for it |
   | Supervising agent | The same, and Agent | The same; `git add`, and `git commit -m`; the file it shares with its helpers |
   | Setup agent | Bash, Read, Glob, Grep | Reading in its own folder; `git log`, `git show` and `git status`; `ls`, `which` and `command -v` |

   `git push` is always refused, and so is git with `--output`,
   `--no-index` or `--pathspec-from-file`, which write a file anywhere, read
   one, or print its lines in an error. Git takes any unique start of a long
   option, so the last is refused as `--pathspec`. Claude Code refuses an
   option written in quotes, such as `--"output"`, as it refuses the bare
   one. `git diff` and `git blame` are not on
   the lists: `git diff` reads a file outside the folder as if `--no-index`
   were given, and `git blame --contents` reads any file. `git log -p` and
   `git show` do their work. A commit's message is given with `-m` only,
   since git refuses `-F`, which reads a message from any file, beside it.
   `git rm`, `git mv` and `git clean` refuse a path outside the folder, and
   the agents need them to take a file away or give it another name.
2. The commands. Before a merge or supervising agent starts, Landfall writes
   its commands into a folder of the server's own beside the store,
   `merge.commands/<the agent's folder's name>`, which only the server's user
   can reach, and which neither the file tools nor a sandboxed command can
   change. It holds `list` and `run` when the shared branch's `landfall.toml`
   names them, and `check-1` and on for each check. Each holds that command
   as written, run with `sh`, so `run NAME...` runs the named tests as a
   runner does, and `list <commit>` names those in doubt since that commit.
   The prompt names each one. They are taken away when the agent ends. Only
   the shared branch's settings are read, so a hand-in cannot add a command
   to the list. A repository with no `landfall.toml` gets no test command,
   and its clashes are still combined. The setup line is on no agent's list
   (see 5).
3. The agent starts in its folder as the system names it, past any link,
   since Claude Code matches `Edit(./**)` against that name. On a Mac, the
   temporary folder is reached through a link.
4. The setup agent no longer builds or tries its line. It reads, and Landfall
   runs the line, as it does in every folder. A line that fails is handled as
   before (ADR-0039, ADR-0058). It learned a working line for Landfall and for
   Korium this way.
5. The sandbox. Each agent's `--settings` turns on Claude Code's sandbox, with
   `allowUnsandboxedCommands` and `autoAllowBashIfSandboxed` off, so a command
   still needs its rule and is never run again outside the sandbox. It keeps
   writes in the folder, the worktree's own git folder and the temporary
   folder, blocks the network, and hides the places programs keep keys and
   sign-ins, which Landfall names: `~/.ssh`, `~/.gnupg`, `~/.aws`, `~/.azure`,
   `~/.kube`, `~/.docker`, `~/.config/gh`, `~/.config/gcloud`,
   `~/.git-credentials`, `~/.netrc`, `~/.npmrc` and
   `~/.cargo/credentials.toml`. Local servers are allowed
   (`allowLocalBinding`), since tests start them. It cannot write git's
   shared settings or hooks. The setup line is not offered to the merge or
   supervising agent: it must fetch what the build needs, so it would have to
   run outside the sandbox, and an agent could change a build file and then
   start it. Landfall makes the folder ready before the agent starts, as it
   did. An agent whose combination needs a new dependency sees its tests
   fail and says so, and Landfall's own run after the landing decides. The
   foreman ruled this from Robert's words: the folder is already made ready,
   so they do not need it.
6. A machine that cannot sandbox still merges. Claude Code then runs the
   commands without it and says so only on its error output, which Landfall
   does not read. So when the merge part starts, Landfall checks for itself:
   on Linux the sandbox needs `socat`, and a `bwrap` that can start with a
   network of its own, which AppArmor on Ubuntu 24.04 refuses by default. When
   it cannot, the merge and supervising agents get no `list`, `run` or
   check by default, so their lists hold: they combine and fix by reading, and
   the runners run the tests after the landing as always. The prompt says
   why. The owner can give the tests and checks back with `landfall-server
   start --agents-run-tests-without-sandbox`, which `--stay-up` keeps, and
   which changes nothing where the sandbox runs. It is a flag on the server's
   machine and not a setting in `landfall.toml`, since a hand-in can change
   that file and would then lift its own limit. At start the server says once
   why there is no sandbox, what is off, how to get the sandbox, and the
   flag. Robert, December 28, 2026: "I think by default it's no they
   shouldn't. There should be a setting a user can configure to allow them to
   let the agent run it as they wish. It must be clearly documented about
   what the default is, and how to change the default easily."
7. Landfall's own git in an agent's folder takes its settings and hooks from
   the store, with `GIT_COMMON_DIR`, never from where the folder's `.git` file
   points. A sandboxed command can rewrite that file and the worktree's
   `commondir`, and git would otherwise read settings such as
   `core.fsmonitor` from a repository the command made, and run what they
   name outside the sandbox. After the agent, Landfall writes the index back
   to a new file and renames it into place, so it writes through no link a
   command left there, even one a process that outlived the agent puts back.
8. A folder a merge or supervising agent used is taken away when the agent
   ends, and is never used again. A kept copy keeps every file git ignores,
   and a runner later runs the setup line and the tests in it outside the
   sandbox, so a file an agent's command left there, such as a
   `sitecustomize.py` in a virtual environment, would run with the network
   and the owner's keys. Taking away only what the agent added is not sound,
   since it can change ignored files that were there already, such as build
   output. An agent still starts in a copy that is already built, as ADR-0057
   says. What goes is the copy's reuse afterward, at the cost of one build
   after a clash or a fix, which are rare beside runs. The foreman ruled
   this, December 28, 2026. (Since LAND-165, the build after a fix starts
   when the fixing try takes its folder, so the next run seldom waits for it:
   ADR-0040 Decision 6.)

## Rationale

The lists are what stop a planted instruction: a command that is not on the
list is refused before it runs, whatever the prompt says. The sandbox limits
what an allowed command can reach, which matters because a test is code that
an agent can change before it runs it. Inside the sandbox such a test can
still read files outside the places named in 5, and what an agent writes in
its folder lands with its work, so the sandbox narrows that path and does not
close it. Neither limits the tests the runners run after a landing, which are
the repository's own code. So trust in everyone who can push stays the
condition for using Landfall, as ADR-0024 and ADR-0032 said.

## Architecture Alignment

- **Points**: conforms. `MergeStep` and `LandingCheck` are still filled by
  `crates/merge`, and no point changes. `allowed.rs` in that part holds the
  lists and writes the commands, and the three agents take their arguments
  from it.
- **Simplest thing**: conforms. Claude Code refuses and sandboxes. Landfall
  adds one folder of commands per agent, one check at start, and one
  variable on its own git calls in a folder, and keeps no agent's copy.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: a command not on the merge agent's list, such as reading a file
  outside its folder or sending one over the network, is refused, and so are
  `git diff` and `git commit -F` with a file outside the folder.
- AC-2: an ordinary clash is combined, and the agent runs the tests through
  `run`.
- AC-3: the supervising agent sees a break fail, fixes it, sees it pass and
  commits.
- AC-4: a clash in a repository with no `landfall.toml` is combined.
- AC-5: the setup agent learns a working line for Landfall and Korium.
- AC-6: on a machine whose bubblewrap cannot start, the server's log says so
  once with the flag, the merge agent gets no test command, and clashes are
  still combined. With the flag, it gets them.

## You Are Done When

- `cargo test --workspace --locked` passes.
- AC-1, AC-2, AC-3 and AC-5 were seen with a real `claude` on a Mac, and AC-1
  and the sandbox on Ubuntu 24.04.

## Falsifiability

This is wrong if a merge agent with these lists cannot combine ordinary
clashes or run the tests around them, or if a command that is not on its list
runs.
