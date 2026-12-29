# ADR-0071: Each agent runs only what it needs, in Claude Code's sandbox where the machine has one

## Status

Accepted, December 28, 2026 (LAND-148). Revises ADR-0032 Decision 4, and
ADR-0039, where the setup agent tried its line itself.

## Principle Alignment

- **R1 (the core names no part)**: conforms. Only the merge part changes.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point changes, and the stand-in merge step is untouched.
- **R3 (one way in and out of each body of data)**: conforms. The merge part still reads `landfall.toml` through the git part, from the shared branch.
- **R4 (the simplest thing that meets the results)**: conforms. Claude Code's own permission rules and sandbox do the refusing. Landfall writes the commands an agent may run beside its folder, and names them in the rules.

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
- **Write each command into a file beside the folder, and allow only those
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
   | Merge agent | Bash, Read, Edit, Write, Glob, Grep | The file tools in its own folder; `git log`, `git show`, `git diff`, `git status` and `git blame`; the commands beside its folder |
   | Supervising agent | The same, and Agent | The same, and `git add` and `git commit` |
   | Setup agent | Bash, Read, Glob, Grep | Reading in its own folder; `git log`, `git show` and `git status`; `ls`, `which` and `command -v` |

   `git push` is always refused, and so is git with `--output` or
   `--no-index`, which write or read a file anywhere.
2. The commands beside the folder. Before a merge or supervising agent
   starts, Landfall writes a folder named for the agent's folder with
   `.commands` after it, outside git, where the file tools cannot change it.
   It holds `list` and `run` when the shared branch's `landfall.toml` names
   them, `check-1` and on for each check, and `setup` for the setup line. Each
   holds that command as written, run with `sh`, so `run NAME...` runs the
   named tests as a runner does, and `list <commit>` names those in doubt
   since that commit. The prompt names each one. The folder is taken away
   when the agent ends. Only the shared branch's settings are read, so a
   hand-in cannot add a command to the list. A repository with no
   `landfall.toml` gets no test command, and its clashes are still combined.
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
   writes in the folder and the temporary folder, blocks the network, and
   hides folders that commonly hold keys, such as `~/.ssh`. Local servers are
   allowed (`allowLocalBinding`), since tests start them. The `setup` command
   is left out of the sandbox, since it fetches what the build needs, as it
   does when Landfall runs it.
6. A machine that cannot sandbox still merges. Claude Code then runs the
   commands without it and says so only on its error output, which Landfall
   does not read. So when the merge part starts, Landfall checks for itself:
   on Linux the sandbox needs `socat`, and a `bwrap` that can start with a
   network of its own, which AppArmor on Ubuntu 24.04 refuses by default. When
   it cannot, the server's log says that the agents run without the sandbox,
   and the lists still hold.

## Rationale

The lists are what stop a planted instruction: a command that is not on the
list is refused before it runs, whatever the prompt says. The sandbox limits
what an allowed command can reach, which matters because a test is code.
Neither limits the tests the runners run after a landing, which are the
repository's own code. So trust in everyone who can push stays the condition
for using Landfall, as ADR-0024 and ADR-0032 said.

## Architecture Alignment

- **Points**: conforms. `MergeStep` and `LandingCheck` are still filled by
  `crates/merge`, and no point changes. `allowed.rs` in that part holds the
  lists and writes the commands, and the three agents take their arguments
  from it.
- **Simplest thing**: conforms. Claude Code refuses and sandboxes. Landfall
  adds one folder of commands per agent, and one check at start.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: a command not on the merge agent's list, such as reading a file
  outside its folder or sending one over the network, is refused.
- AC-2: an ordinary clash is combined, and the agent runs the tests through
  `run`.
- AC-3: the supervising agent sees a break fail, fixes it, sees it pass and
  commits.
- AC-4: a clash in a repository with no `landfall.toml` is combined.
- AC-5: the setup agent learns a working line for Landfall and Korium.
- AC-6: on a machine whose bubblewrap cannot start, the server's log says so,
  and clashes are still combined.

## You Are Done When

- `cargo test --workspace --locked` passes.
- AC-1, AC-2, AC-3 and AC-5 were seen with a real `claude` on a Mac, and AC-1
  and the sandbox on Ubuntu 24.04.

## Falsifiability

This is wrong if a merge agent with these lists cannot combine ordinary
clashes or run the tests around them, or if a command that is not on its list
runs.
