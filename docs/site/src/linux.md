# Run it on Linux

A Linux machine that is always on is a good home for the server. This page takes
you from an empty machine to a server that starts by itself and comes back if
it stops.

## At a glance

Run each of these in your clone:

| To do this | Run this |
|---|---|
| Start it, and keep it running | `landfall-server start --stay-up` |
| Stop it for good | `landfall-server stop` |
| See what it's doing | `landfall-server watch` |
| Read what it says | `tail -f .git/landfall/server.log` |
| See which version you have | `landfall-server --version` |

## What you need

| | Why |
|---|---|
| **Linux on x86_64**, with glibc 2.35 or newer | Ubuntu 22.04, Debian 12, or anything newer |
| **git** | The server does its work with git |
| **[Claude Code](https://code.claude.com)**, signed in | It combines changes that clash, and works out how to build your repository, so that the server can test each landing. Without it, work still lands, but untested, and clashes go back to your agents |
| **`bubblewrap` and `socat`** | They make the sandbox Landfall's agents run your tests in |

On Ubuntu and Debian, this installs the last two, and git:

```sh
sudo apt install git bubblewrap socat
```

> **On Ubuntu 24.04,** the sandbox also needs
> [an AppArmor profile for bubblewrap](https://code.claude.com/docs/en/sandboxing).
> Without it, Landfall still works, but its agents don't run your tests.

## 1. Install Landfall

```sh
brew install kyroco/tap/landfall
```

No [Homebrew](https://brew.sh)? [One other line](install.md) does the same.

## 2. Start the server

[Choose where work lands](start.md) first. Then, in your clone:

```sh
landfall-server start --stay-up
```

It tells you when it has reached your repository, or why it couldn't. After that,
it runs in the background, and comes back by itself if it stops or the machine
restarts.

Some machines let only an administrator keep a program running after you log
out. If yours is one, it says so, and gives you the one line to run:

```sh
sudo loginctl enable-linger "$USER"
```

## 3. Check that it's running

```sh
tail -f .git/landfall/server.log
```

You see what the server says as it says it. Press Ctrl-C to stop watching. The
server keeps running.

To see what it's working on, run `landfall-server watch` in the clone.
[See what the server is doing](monitoring.md) explains the screen, and how to see
it from another computer.

## Signing in with nobody there

The service runs as you, with your git settings and your Claude sign-in. But
nobody is logged in to unlock anything for it.

| How git signs in | Does it work? |
|---|---|
| An SSH key with no passphrase | Yes |
| An SSH key with a passphrase, held by `ssh-agent` | No |
| A password in your desktop's keyring | No |

If yours doesn't work, [give the server its own key](key.md).

## More than one repository

Run `landfall-server start --stay-up` once in a clone of each. They run side by
side, and each has its own log.

## Update Landfall

```sh
brew upgrade landfall
```

Every server on this machine finishes the work it has in hand, then goes on as
the new version, with the options you started it with. A server on 1.2.0 or older
[needs one last restart](install.md#update).

## Move or remove it

**If you move or delete the clone,** the server finds out the next time it
starts, such as after a restart. It then removes its own setup and stops. Start it
again in the new place.

**To stop it for good,** run `landfall-server stop` in the clone. It stays
stopped after a restart.

## If you wrote a service file yourself

Before 1.3.0, this page had you write one. It still works, and that server updates
itself too. To let Landfall look after it instead, turn yours off, then start the
server in your clone:

```sh
systemctl --user disable --now landfall-myrepo
landfall-server start --stay-up
```

## With no systemd

`--stay-up` needs systemd running for your user. Where there is none, such as in a
container, run `landfall-server start` from whatever starts your other programs.

## If something is wrong

| What you see | What to do |
|---|---|
| It says it could not reach the remote | See [Signing in with nobody there](#signing-in-with-nobody-there). It keeps trying |
| It says merge agents cannot start | The server can't use Claude, so clashes go back to your agents and no tests run. Check that you're signed in, and that typing `claude` works where you ran `start --stay-up` |
| It says Claude Code's sandbox can't run here | Its agents run no tests. Install `bubblewrap` and `socat`, and on Ubuntu 24.04 add the AppArmor profile |
| It says a server is already running for this repository | Stop the first one the way it tells you |
| The installer says this machine cannot run the programs | Landfall needs glibc 2.35 or newer, and an install folder that lets programs run. Set `LANDFALL_INSTALL_DIR` to another folder, or [build from source](source.md) |

## If your agents run on Linux too

They need git and FUSE. An agent that isn't root also needs `fusermount3`:

```sh
sudo apt install fuse3
```

[The agent's commands](commands.md) has the rest.

## Where we checked this

| | systemd | What we saw |
|---|---|---|
| **Debian 12** | 252 | Came back after it was killed and after a restart, stopped cleanly, and landed work |
| **Ubuntu 24.04** | 255 | Came back after it was killed and after a restart, and stopped cleanly |
