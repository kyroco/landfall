# Install

Landfall is two programs. One line installs both.

```sh
curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh
```

| Program | Where it runs | What it does |
|---|---|---|
| `landfall-server` | One computer that stays on | Lands the work |
| `landfall` | Wherever your agents run | Hands the work in |

## Pick your computer

Each of these pages takes you through the whole setup, one step at a time:

- **[Run it on Linux](linux.md)**
- **[Run it on a Mac](mac.md)**

## What each computer needs

| | Linux | Mac |
|---|---|---|
| **Processor** | x86_64 | Apple silicon |
| **System** | glibc 2.35 or newer: Ubuntu 22.04, Debian 12, or later | macOS |
| **To run the server** | git, and Claude Code for clashes and tests | git, and Claude Code for clashes and tests |
| **For the agents' sandbox** | `bubblewrap` and `socat` | Nothing, it's built in |
| **To run agents** | git and FUSE, and `fusermount3` if the agent isn't root | git |

The install line needs `curl` and the tools every Linux or Mac already has. It
checks each download against the release's checksums, and installs nothing
that doesn't match or that can't run on your computer.

## Where the programs go

1. The folder on your `PATH` that already holds Landfall, if you can write to it.
2. If not, the first of these that is on your `PATH` and that you can write to:
   `/usr/local/bin`, `/opt/homebrew/bin`, `~/.local/bin`, `~/bin`.
3. If none is, `~/.local/bin`, which it then adds to your `PATH` in your shell's
   startup files.

To choose the folder yourself, set `LANDFALL_INSTALL_DIR`.

> **It keeps one copy.** The installer deletes any other copy of the two
> programs on your `PATH`, and names each one it deleted. If it can't delete
> one, it tells you where it is.

## Update

Run the same line again. Anything already running keeps the old version until
you restart it:

| What | How to restart it |
|---|---|
| The server on Linux | [Update Landfall](linux.md#update-landfall) |
| The server on a Mac | [Update Landfall](mac.md#update-landfall) |
| An agent's helper | `landfall stop`, then `landfall helper` |
