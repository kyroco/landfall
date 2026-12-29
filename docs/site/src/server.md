# The server

The server is the program that lands your agents' work. You run one for each
repository, inside a clone of it. To set it up the first time, read
[Run it on Linux](linux.md) or [Run it on a Mac](mac.md).

## Commands

| Command | What it does |
|---|---|
| `landfall-server start` | Runs the server in this terminal |
| `landfall-server start --stay-up` | Runs it in the background, starts it again each time you log in, and brings it back if it stops. Mac only |
| `landfall-server stop` | Stops the server that `--stay-up` started |
| `landfall-server watch` | [Shows what the server is doing](monitoring.md), live |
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
| `--agent-limit <time>` | How long a merge agent or a test command may run before Landfall stops it, such as `20m`. The default is 10 minutes |
| `--stay-up` | Keeps the server running in the background. Mac only |
| `--agents-run-tests-without-sandbox` | Lets Landfall's agents run your tests even where there is no sandbox |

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

**On a Mac,** a server started with `--stay-up` finds out the next time it starts,
such as after a restart. It then removes its own setup, shows you one notice,
and stops. Run `landfall-server start --stay-up` again in the new
place.

**On Linux,** change the folder in the service file, then run:

```sh
systemctl --user daemon-reload
systemctl --user restart landfall-myrepo
```

## On Linux

Run the server [as a service](linux.md). Three things differ from a Mac:

- **To stop it,** use `systemctl --user stop`. `landfall-server stop` doesn't
  stop a service.
- **To read what it says,** use `journalctl`. There is no `server.log`.
- **To sign in,** use a key with no passphrase, best given with `--ssh-key`.

## When there is no sandbox

Landfall's agents run your tests only inside Claude Code's sandbox. Where the
sandbox can't run, the agents skip your tests, and Landfall still runs them
after each landing. The server tells you when it starts.

This can happen on Ubuntu 24.04, for example, until you add the AppArmor profile
for `bubblewrap`. [Security](security.md) explains the choice and the option
that changes it.

## Good to know

- Landfall doesn't start a database, or anything else your tests need.
- It works with both of git's formats, SHA-1 and SHA-256.
- Anyone who can push a branch to your repository can hand in work, and Landfall
  trusts the check results an agent reports.
