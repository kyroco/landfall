# Run it on a Mac

A Mac that stays on makes a good home for the server. This page takes you from
nothing to a server that runs in the background and comes back after a
restart.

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
| **A Mac with Apple silicon** | An M1 or anything newer |
| **git** | The server does its work with git |
| **[Claude Code](https://code.claude.com)**, signed in | It combines changes that clash, and works out how to build your repository, so that the server can test each landing. Without it, work still lands, but untested, and clashes go back to your agents |

There is nothing to install for the sandbox. A Mac has it built in.

## 1. Install Landfall

```sh
curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh
```

This installs two programs: `landfall-server`, which lands the work, and
`landfall`, which your agents use to hand it in.

## 2. Sign in to Claude

Run this, and sign in when it asks:

```sh
claude
```

Landfall still lands work without Claude. But changes that clash then go back to
the agent that wrote them, and no tests run after a landing.

## 3. Choose where work lands

| | Good when |
|---|---|
| **A branch named `landing`** | You deploy from `main`, or you want a person to decide when work reaches it |
| **Your default branch**, usually `main` | You run your full tests before a release, and nothing deploys from `main` by itself |

For a `landing` branch, make it once, in your clone:

```sh
git fetch origin
git push origin origin/main:refs/heads/landing
```

Landfall uses `landing` when your repository has it. To land on `main`, you
don't need to make anything.

## 4. Start the server

In your clone, if you made a `landing` branch:

```sh
landfall-server start --stay-up
```

Or, to land on `main`:

```sh
landfall-server start --stay-up --branch main
```

It tells you when it has reached your repository, or why it couldn't. After that,
it runs in the background, and comes back by itself if it stops.

> **After a restart, the server starts when you log in,** not before. On a Mac
> nobody sits at, remember to log in again.

## 5. Check that it's running

```sh
tail -f .git/landfall/server.log
```

You see what the server says as it says it. Press Ctrl-C to stop watching. The
server keeps running.

To see what it's working on, run `landfall-server watch` in the clone.
[Watch what it's doing](server.md#watch-what-its-doing) explains the screen.

## 6. Name your tests

Nothing is tested until you say what to run. Put a file called `landfall.toml`
on the branch work lands on:

```toml
[after_landing.checks]
tests = "cargo test --workspace --locked"
```

Use your own test command. [Testing after a landing](tests.md) has the rest.

**That's the server done.** Next, [tell your agents about it](agents.md).

## Keep the Mac awake

A Mac that is asleep can't land anything. Work handed in meanwhile stays safe on
its branch, and the server picks it up when the Mac wakes.

In **System Settings**, look under **Energy** on a desktop Mac, or **Battery** on a
laptop, for the setting that stops it from sleeping by itself.

## Signing in to your repository

The server signs in the way git already does on your Mac, so there is no account
to make. If `git push` works in your clone without asking you anything, the
server can use the same sign-in.

To keep the server's sign-in apart from yours,
[give it its own key](key.md).

## More than one repository

Run `landfall-server start --stay-up` once in a clone of each. They run side by
side, and each has its own log.

## Update Landfall

Run the install line from step 1 again. The server keeps running the old
version until you restart it, so in each clone, run:

```sh
landfall-server stop
landfall-server start --stay-up
```

> **Add the same options you started it with,** such as `--branch main`.
> `landfall-server stop` forgets them.

## Move or remove it

**If you move or delete the clone,** the server finds out the next time it
starts, such as after a restart. It then removes its own setup, shows you one
notice, and stops. Start it again in the new place.

**To stop it for good,** run `landfall-server stop` in the clone. It stays
stopped after a restart.

**To free the space it used,** delete the folder in `~/.landfall/copies` whose
name starts with your clone's folder name.

## If something is wrong

| What you see | What to do |
|---|---|
| It can't reach your repository | Try `git push` in the clone. If git asks you for something, the server can't answer it, so [give it its own key](key.md) |
| It says merge agents cannot start | The server can't use Claude, so clashes go back to your agents and no tests run. Run `claude` and check that you're signed in |
| It says nothing is tested | Add `landfall.toml`, as in step 6 |
| It says a server is already running for this repository | Stop the first one the way it tells you |
| Work stopped landing overnight | The Mac was probably asleep. See [Keep the Mac awake](#keep-the-mac-awake) |
| Nothing lands after a restart | Log in to the Mac. The server starts then |

## If your agents run on this Mac too

They use the same `landfall` program, already installed in step 1. If two agents
run at the same time, [give each one its own helper](commands.md#two-agents-on-one-computer).
