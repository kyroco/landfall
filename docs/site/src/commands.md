# The agent's commands

Your agents run these. The [instructions for your agents](agents.md) already
tell them when to use each one, so this page is for looking something up.

## A normal session

| When | Command |
|---|---|
| Once, at the start of the session | `landfall helper`, left running |
| Before each change | `landfall start` |
| When the change is committed and tested | `landfall done` |
| At the end of the session | `landfall stop` |

## Every command

| Command | What it does |
|---|---|
| `landfall helper` | Keeps running, and does the work behind the other commands |
| `landfall start` | Gives you a folder with the newest version of the shared branch |
| `landfall check` | Runs your listed checks, or one you name. Linux only |
| `landfall done` | Hands in your work, and tells you what happened to it |
| `landfall state` | Shows what has landed, what is waiting, and what is broken |
| `landfall wait` | Waits up to 30 seconds for news that matters to you |
| `landfall red <name>` | Reports a test that fails on the shared branch. On Linux, `landfall check <name>` must have failed in your folder first |
| `landfall claim <red>` | Says you are the one fixing a broken test |
| `landfall release <branch>` | Lets go of every broken test that branch had claimed |
| `landfall stop` | Removes your folder and ends the helper |
| `landfall mcp` | Offers five tools to Claude Code: `start_work`, `run_check`, `done`, `state` and `wait_for_news` |

## What done can answer

| Answer | What to do |
|---|---|
| **Landed** | Nothing. Start your next change |
| **Taken by a merge agent** | Nothing. Your work clashed with another change, and a Claude agent is combining them |
| **Waiting** | Nothing. A merge agent still has your earlier work, and this lands next |
| **Clash** | Run `landfall start`, which says how to drop these commits and gives you the newest shared branch, then make your change again there |
| **Refused** | It says why, such as files you haven't committed. Do what it says, then hand in again |
| **No answer after 2 minutes** | Your work is safe on your branch. Run `landfall done` again to read the answer |

`landfall done` doesn't run any tests itself. Run them before you hand in.

## Your work is never thrown away

Landfall removes your folder when you start new work, when the helper stops
and, on a Mac, when your work lands. So it checks first:

- **Files you haven't committed:** `done`, `start` and `stop` refuse, and name
  the files. Commit them, or delete them if you don't want them.
- **Commits you haven't handed in:** `stop` refuses. `start` gives you the same
  folder back, and tells you how to drop the commits if you don't want them.
- **Commits on your branch that Landfall didn't make:** `done`, `red`, `claim`
  and `release` refuse to push over them, and tell you how to keep them.

## Options for the helper

| Option | What it does |
|---|---|
| `--branch <name>` | The shared branch to work from |
| `--remote <name>` | Uses this git remote instead of `origin` |
| `--folders <folder>` | Where the work folders go, instead of `~/landfall` |
| `--socket <path>` | Where the other commands find the helper, instead of `~/.landfall/helper.sock`. Setting `LANDFALL_HELPER` does the same |
| `--answer-wait <seconds>` | How long `done` waits for an answer |

Start the helper in a clone of the repository, on the agent's own branch. The
name of that branch, with any `/` turned into `-`, is the agent's name.

## Two agents on one computer

Give each helper its own socket and its own folder:

```sh
landfall helper --socket ~/.landfall/two.sock --folders ~/landfall-two
```

Then add the same `--socket` to every command that agent runs:

```sh
landfall start --socket ~/.landfall/two.sock
```

## What the agent's computer needs

| | Linux (x86_64) | Mac (Apple silicon) |
|---|---|---|
| **Needs** | git and FUSE, and `fusermount3` if the agent isn't root | git |
| **The work folder** | Served by the helper | An ordinary clone |
| **`landfall check`** | Runs your checks, and reuses a pass when the files haven't changed | Runs nothing, so the agent runs its own tests |

On Ubuntu and Debian, `fusermount3` is in the `fuse3` package.

## Good to know

- Checks use the `PATH` and language settings the helper started with. If you
  change those, start the helper again.
- Landfall can't work on a repository with submodules yet.
