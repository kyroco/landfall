# The server

The server is the program that lands your agents' work. You run one for each
repository, inside a clone of it. To set it up the first time, read
[Run it on Linux](linux.md) or [Run it on a Mac](mac.md).

## Commands

| Command | What it does |
|---|---|
| `landfall-server start` | Runs the server in this terminal |
| `landfall-server start --stay-up` | Runs it in the background, starts it again after each restart of the computer, and brings it back if it stops |
| `landfall-server stop` | Stops the server that `--stay-up` started |
| `landfall-server watch` | [Shows what the server is doing](monitoring.md), live |
| `landfall-server config` | [Shows every setting on a screen](#change-the-settings), where you can change them |
| `landfall-server init` | Writes a `landfall.toml` for you to fill in |
| `landfall-server --version` | Shows which version you have |

## Options for start

| Option | What it does |
|---|---|
| `--branch <name>` | Lands work on this branch |
| `--remote <name>` | Uses this git remote instead of `origin` |
| `--repo <clone>` | Uses the clone in this folder instead of the one you're in |
| `--data <folder>` | Keeps the server's copy and data in this folder instead of `.git/landfall` |
| `--ssh-key <file>` | Signs in with this SSH key and no other. The remote must be an SSH address |
| `--check-github-every <time>` | How long the server waits between two checks of your git host for new work, from `2s` to `1m`. The default is 10 seconds. A longer time means fewer checks, and agents wait longer for their answer |
| `--agent-limit <time>` | How long a merge agent or a test command may run before Landfall stops it, such as `20m`. The default is 10 minutes |
| `--stay-up` | Keeps the server running in the background |
| `--agents-run-tests-without-sandbox` | Lets Landfall's agents run your tests even where there is no sandbox |
| `--fixing-agent-may-run '<command>'` | Lets Landfall's fixing agent [run this command too](breaks.md#let-it-run-your-build), exactly as you write it. Give it once for each command |

The server remembers these options in your clone. After a stop, a plain
`landfall-server start` comes back the same. To change one, give it again with
a new value, or use the screen below. The commands you give with
`--fixing-agent-may-run` take the place of all the ones it remembered.

## Change the settings

Run this in the server's clone:

```sh
landfall-server config
```

It shows the server's options, and the [settings in `landfall.toml`](tests.md#every-setting)
that everyone shares. Move with the arrow keys, press Space to tick a box and
Enter to change a value. Press S to save.

| What you change | When it counts |
|---|---|
| **This server** | A running server uses it once it's idle, within 10 minutes. One that isn't running uses it when it starts |
| **This repository** | At once. Landfall commits the change to `landfall.toml` and pushes it to the shared branch. Your comments stay, and so does anything someone else changed in the meantime |

If you leave with Esc and don't save, nothing changes. A command of several
lines opens in the editor git uses.

If you change the data folder, the server starts with a new copy there. What it
kept in the old folder isn't moved, so delete that folder when you no longer
need it, unless it's `.git/landfall`, which also holds your settings.

If you change the Git remote to another repository, the server keeps the new
one's landings, red tests and results apart from the old one's, so nothing goes
from one to the other. When you change back, it finds what it kept before.

The screen also works over SSH:

```sh
ssh -t my-server 'cd src/myrepo && landfall-server config'
```

## Which branch work lands on

1. The branch you name with `--branch`.
2. If you name none, `landing`, when your repository has it.
3. If it doesn't, your default branch, which is usually `main`.

When you start the server in a terminal, it tells you if work lands on the
default branch without you having asked for that, and if nothing is set up to
test the work.

## How it signs in

The server uses the sign-in git already has on that computer. That sign-in
must be allowed to push to the shared branch.

You can also give the server [a key of its own](key.md), and then have your git
host block every other push to the branch.

If your repository refuses the server's push, nothing lands, and both the agent
and the log say so.

## One server for each repository

Only one server can run for a repository on a computer, however many clones you
have. If you start a second one, it stops at once and shows you the command
that stops the first.

## Where things are kept

Landfall never moves your own branches or files.

| On your computer | What it holds |
|---|---|
| `.git/landfall`, in your clone | The server's own copy of the repository, and its data |
| `.git/landfall/server.json` | The options you gave the server. It holds where your SSH key is, never the key |
| `.git/landfall/server.log` | What the server says, when `--stay-up` started it |
| `~/.landfall/servers` | Where `landfall-server watch` reaches the server |
| `~/.landfall/copies` | The built folders its agents and tests work in. These can take gigabytes |

> **If you delete the clone,** delete its folder in `~/.landfall/copies` too.

On your git host, the server writes to the shared branch and to four places of
its own. Writing to its own places doesn't start any GitHub workflow.

| In your repository | What it holds |
|---|---|
| `refs/landfall/answers/<branch>` | The answer to each piece of work |
| `refs/landfall/results` | Check results it can use again |
| `refs/landfall/reds` | The list of broken tests |
| `refs/notes/landfall` | The note on each landing |

## If you move or delete the clone

A server started with `--stay-up` stops for good the next time it would start,
such as after a restart. A Mac shows you one notice. Run `landfall-server start --stay-up` again in the new
place.

## On Linux

`--stay-up` makes [a service](linux.md) that systemd runs for you. Nobody is there
to unlock a sign-in for it, so use a key with no passphrase, best given with
`--ssh-key`.

## When there is no sandbox

Landfall's agents run your tests only inside Claude Code's sandbox. Where the
sandbox can't run, the agents skip your tests and the commands you listed for the
fixing agent, and Landfall still runs your tests after each landing. The server tells you when it starts.

This can happen on Ubuntu 24.04, for example, until you add the AppArmor profile
for `bubblewrap`. [Security](security.md) explains the choice and the option
that changes it.

## Good to know

- Landfall doesn't start a database, or anything else your tests need.
- It works with both of git's formats, SHA-1 and SHA-256.
- Anyone who can push a branch to your repository can hand in work, and Landfall
  trusts the check results an agent reports.
