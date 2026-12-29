# Install

Landfall is two programs. With [Homebrew](https://brew.sh), on a Mac or on
Linux, one line installs both:

```sh
brew install kyroco/tap/landfall
```

Without Homebrew, this line does the same:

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

The line without Homebrew needs `curl` and the tools every Linux or Mac already has. It
checks each download against the release's checksums, and installs nothing
that doesn't match or that can't run on your computer.

## Where the programs go

Homebrew puts them in its own folder. The line without Homebrew picks:

1. The folder on your `PATH` that already holds Landfall, if you can write to it.
2. If not, the first of these that is on your `PATH` and that you can write to:
   `/usr/local/bin`, `/opt/homebrew/bin`, `~/.local/bin`, `~/bin`.
3. If none is, `~/.local/bin`, which it then adds to your `PATH` in your shell's
   startup files.

To choose the folder yourself, set `LANDFALL_INSTALL_DIR`.

> **It keeps one copy.** The line without Homebrew deletes any other copy of the two
> programs on your `PATH`, and names each one it deleted. If it can't delete
> one, it tells you where it is. It leaves a copy that Homebrew installed alone.

## Update

```sh
brew upgrade landfall
```

Or, without Homebrew, run the install line again. That's all, however many
servers you run:

| What | What happens |
|---|---|
| A server that is running | It finishes the work it has in hand, for 10 minutes at most, then goes on as the new version, with the options you started it with |
| An agent's helper | It keeps its version until the agent's session ends |

> **Moving to Homebrew from the other line?** If Homebrew tells you an older copy
> comes first, delete that copy with the line it shows you. Then restart each
> server you had started from it, as below.

> **Coming from 1.2.0 or older?** Those servers can't switch by themselves, so
> restart each one once. In its clone, run `landfall-server stop`, then
> `landfall-server start --stay-up` with the options you use. For a service you
> wrote yourself, run `systemctl --user restart` and its name.
