# Run it on Linux

A Linux machine that is always on is a good home for the server. This page takes
you from an empty machine to a server that starts by itself and comes back if
it stops.

## At a glance

| To do this | Run this |
|---|---|
| Start it | `systemctl --user start landfall-myrepo` |
| Stop it | `systemctl --user stop landfall-myrepo` |
| Restart it | `systemctl --user restart landfall-myrepo` |
| See if it's running | `systemctl --user status landfall-myrepo` |
| See what it's doing | `landfall-server watch`, in the clone |
| Read what it says | `journalctl --user -u landfall-myrepo -f` |

These work once you've done the five steps below.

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
curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh
```

Then see where the programs went. You need both answers in step 3:

```sh
command -v landfall-server
command -v claude
```

## 2. Try it in a terminal

Before you make it a service, check that it can sign in to your repository. In
your clone, run:

```sh
landfall-server start
```

If it can't reach your repository, it tells you why. When it's working, press
Ctrl-C to stop it.

## 3. Write the service file

Save this as `~/.config/systemd/user/landfall-myrepo.service`:

```ini
[Unit]
Description=Landfall server for myrepo

[Service]
WorkingDirectory=%h/src/myrepo
ExecStart=%h/.local/bin/landfall-server start
Environment=PATH=%h/.local/bin:/usr/local/bin:/usr/bin:/bin
Restart=always
RestartSec=10

[Install]
WantedBy=default.target
```

Then change these to match your machine. `%h` means your home folder.

| Line | What to put there |
|---|---|
| `WorkingDirectory` | The folder of your clone |
| `ExecStart` | Where `landfall-server` is, from step 1, then `start` and any options you use |
| `Environment=PATH` | Add the folder `claude` is in, from step 1, if it isn't there |

## 4. Turn it on

```sh
sudo loginctl enable-linger "$USER"
systemctl --user daemon-reload
systemctl --user enable --now landfall-myrepo
```

The first line lets the server start with the machine, and keep running when
you aren't logged in.

## 5. Check that it's running

```sh
journalctl --user -u landfall-myrepo -f
```

You see what the server says as it says it. Press Ctrl-C to stop watching. The
server keeps running.

To see what it's working on, run `landfall-server watch` in the clone.
[Watch what it's doing](server.md#watch-what-its-doing) explains the screen, and
how to see it from another computer.

## Signing in with nobody there

The service runs as you, with your git settings and your Claude sign-in. But
nobody is logged in to unlock anything for it.

| How git signs in | Does it work? |
|---|---|
| An SSH key with no passphrase | Yes |
| An SSH key with a passphrase, held by `ssh-agent` | No |
| A password in your desktop's keyring | No |

If yours doesn't work, [give the server its own key](key.md) and add
`--ssh-key <file>` to the end of `ExecStart`.

## More than one repository

Write one service file for each, with its own name and its own
`WorkingDirectory`:

```text
~/.config/systemd/user/landfall-website.service
~/.config/systemd/user/landfall-api.service
```

## Update Landfall

Run the install line from step 1 again, then restart each service:

```sh
systemctl --user restart landfall-myrepo
```

## Change or remove it

**If you edit the service file or move the clone,** update the file, then run:

```sh
systemctl --user daemon-reload
systemctl --user restart landfall-myrepo
```

**To stop it for good:**

```sh
systemctl --user disable --now landfall-myrepo
```

> `landfall-server stop` doesn't stop a service. Use `systemctl`, which also
> stops everything the server started.

## If something is wrong

| What you see | What to do |
|---|---|
| It says it could not reach the remote, and stops | See [Signing in with nobody there](#signing-in-with-nobody-there). systemd starts it again 10 seconds later |
| It says merge agents cannot start | The server can't use Claude, so clashes go back to your agents and no tests run. Check that you're signed in, and that `claude` is in the `PATH` line |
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
