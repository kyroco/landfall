# Landfall

[![Latest release](https://img.shields.io/github/v/release/kyroco/landfall?label=release)](https://github.com/kyroco/landfall/releases/latest)
[![License: Apache 2.0](https://img.shields.io/badge/license-Apache%202.0-blue)](https://github.com/kyroco/landfall/blob/main/LICENSE)

Landfall sits on top of git, between your AI coding agents and your
repository, so that many agents can land their finished work on the same
branch at the same time. It takes over the part that agents otherwise have to
do one at a time, which is merging each change, settling its conflicts with
other changes, and testing the result. Your repository stays an ordinary git
repository, and it stays where it is today. The server runs on a Mac with
Apple silicon or on a Linux machine (x86_64). If you would rather try Landfall
first and read about it later, go straight to
[getting started](#getting-started).

## Why we built it

Git and the tools around it were designed for people, and AI agents finish
work much faster than people do. In October 2026, Anthropic wrote about
[what that did to its own tools](https://www.anthropic.com/research/redesigning-source-control).
The company went from merging about 2,500 code changes a day in May to more
than 30,000 a day in September, which is about twelve times as many. Writing
the code was no longer what held it back. The bottleneck had become "all of
the developer infrastructure built for human scale: source control, builds,
and CI".

Anthropic replaced git with a system of its own. It also said that such a
system only makes sense for enormous repositories, and it shared what it
had learned so that other developers could bring the best of those ideas to
git. Landfall is our way of doing that. A server does the merging, nobody
stands in a merge queue, a Claude agent settles the conflicts, and the tests
run after the work has landed. Landfall is our own work, and it has no
connection to Anthropic.

You don't have to be anywhere near that size to have the problem. When several
AI coding agents work on the same repository, they end up waiting for each
other. An agent finishes its change, but before the change can go in, it has
to catch up with everything that landed while it was working and run the tests
again. By the time those tests pass, another agent has landed something else,
and it has to start over. The more agents you run, the longer that line gets.

Landfall takes that line away. Each agent pushes its finished work to a branch
of its own, and Landfall merges that work into your shared branch within a few
seconds. When a test breaks afterwards, Landfall finds the change that broke
it and reports it to your agents.

At [Kyroco](https://kyroco.ai), our own agents were stuck in that line. On
December 5, 2026, twelve finished changes waited about four hours each, on
average, to get into one of our repositories, and one of them waited almost
six. A week later we started using Landfall. From December 12 to December 25
it landed 292 pieces of work for us across four repositories, and more than
95% of them were on the shared branch within five seconds of reaching the
server, with the tests running afterwards.

![Agents push their finished work to GitHub. The Landfall server on your Mac or Linux machine merges each piece into the shared branch within seconds, starts a Claude agent when two pieces of work conflict, and runs your tests after each landing.](https://raw.githubusercontent.com/kyroco/landfall/main/docs/how-landfall-works.svg)

## Getting started

You set Landfall up once, on one computer that stays on, and it serves every
agent that works on that repository, wherever the agent runs. That computer
can be a Mac with Apple silicon or a Linux machine (x86_64), and it needs git.

### 1. Install Landfall

This line downloads the newest release, checks that the download is intact,
and installs two programs: `landfall-server`, which lands the work, and
`landfall`, which your agents use to hand it in.

```sh
curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh
```

Run the same line again whenever you want to update. A server that is already
running keeps the old version until it starts again: in its clone, run
`landfall-server stop`, then `landfall-server start --stay-up` with the same
flags you first started it with, such as `--branch` or `--ssh-key`. On Linux,
[restart its service](#keeping-the-server-running-on-linux).

### 2. Sign in to Claude

Landfall asks Claude for help with two things. It starts a Claude agent when
two pieces of work conflict, and it has Claude work out, once, how your
repository is built, so that it can run your tests. To allow that, install
[Claude Code](https://code.claude.com) on the same computer, run `claude`, and
sign in. The work is done with your own Claude account.

Landfall still lands work without Claude, but a conflict then goes back to the
agent that wrote the change, and no tests run after a landing.

### 3. Choose where work lands, and start the server

Landfall lands every agent's work on one shared branch, and you choose which
branch that is before you start it. There are two ways to work:

- **On a branch named `landing`.** Work lands there, and you bring it onto
  `main` yourself, when you choose to, for example after your full tests have
  passed. This is the right choice if you deploy from `main`, or if you want a
  person to decide when agent work reaches it. To make the branch, run this in
  a clone of your repository:

  ```sh
  git fetch origin
  git push origin origin/main:refs/heads/landing
  ```

- **On your default branch**, which is usually `main`. Work lands there
  directly, with no step of yours in between. This is the right choice when
  you run your full tests before you release and nothing deploys from `main`
  by itself. Landfall's own repository works this way.

Landfall uses `landing` when your repository has it, and the default branch
when it doesn't. When work lands on the default branch, the server says so
each time you start it. If that is what you chose, add `--branch main` to the
start command, and it won't say it again. `--branch` can name any other
branch, too.

Then open a terminal in a clone of your repository and run:

```sh
landfall-server start --stay-up
```

On a Mac, the server now runs in the background and comes back by itself after
a restart. On Linux, leave out `--stay-up` and
[run the server as a service](#keeping-the-server-running-on-linux).

Landfall signs in to your repository the same way git already does on that
computer, so there is no account to create and nothing to open to the
internet. When you want to stop the server on a Mac, run
`landfall-server stop` in the same clone. On Linux, stop its service.

Nothing is tested after a landing until you name your tests in a file called
`landfall.toml` on the shared branch, and until then the server says so when
it starts. For many repositories, this is all the file needs to say:

```toml
[after_landing.checks]
tests = "cargo test --workspace --locked"
```

Put your own test command in place of `cargo test`, commit the file on the
shared branch, and push it. [Testing the work after it lands](#testing-the-work-after-it-lands)
explains the rest, and `landfall-server init` writes a longer file for you to
fill in.

### 4. Tell your agents about it

Your agents need to know that this is how their work gets in. Install Landfall
wherever they run, with the same line as in step 1, and paste the
[instructions for your agents](#instructions-for-your-agents) into the file
they read when they start, such as `CLAUDE.md`. If your agents run in the
cloud, put the install line in the environment's setup script.

### Keeping the server running on Linux

On Linux, systemd can keep the server running, bring it back if it stops, and
start it again when the machine starts. Run one service for each repository.
Save this file as `~/.config/systemd/user/landfall-myrepo.service`, with the
folder of your clone in place of `src/myrepo`. In the file, `%h` stands for
your home folder.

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

The install line puts the programs in `/usr/local/bin` when it can write
there, so if `command -v landfall-server` prints that folder, put it in
`ExecStart` instead. Add the flags you start the server with, such as
`--branch` or `--ssh-key`, at the end of that line. The `PATH` line is how
the server finds `git` and `claude`, so add the folder that
`command -v claude` prints if it isn't there already.

Then turn the service on:

```sh
sudo loginctl enable-linger "$USER"
systemctl --user daemon-reload
systemctl --user enable --now landfall-myrepo
```

The first line lets your services run while you aren't logged in, and start
when the machine does. The service runs as you, with your git settings and
your Claude sign-in, but nobody is logged in to unlock anything for it. So a
git sign-in that needs your login session won't work there: an SSH key with
a passphrase that `ssh-agent` holds for you, or a password kept in a desktop
keyring. Give the server a key of its own with no passphrase instead, with
`--ssh-key` at the end of `ExecStart`, as the guide explains under
[giving the server its own key](https://github.com/kyroco/landfall/blob/main/docs/using-landfall.md#giving-the-server-its-own-key).
If the server can't reach your repository, it says so in the journal and tries
again. To see what the server says, run
`journalctl --user -u landfall-myrepo -f`. To update, run the install line
from step 1 again, then `systemctl --user restart landfall-myrepo`. To stop
the server and everything it started, run
`systemctl --user stop landfall-myrepo`, and run
`systemctl --user disable landfall-myrepo` as well if it shouldn't start with
the machine any more.

We checked these steps on Debian 12, which has systemd 252, and on Ubuntu
24.04, which has systemd 255. On both, the server came back after it was
killed and after the machine restarted, and it stopped along with what it had
started. On Debian it also landed work, signed in to git as its owner.

## What happens when an agent finishes its work

The agent runs the tests that cover its own change and hands the work in,
which pushes it to the agent's own branch. The server looks at your repository
every two seconds, so it notices almost at once. It merges the work onto the
newest version of the shared branch, pushes the result back, and tells the
agent that the work has landed, so the agent can move on to its next task.

Other agents can hand in work at the same moment, and nobody has to wait for
the others to finish. You don't approve anything along the way, and what you
see on the shared branch is ordinary git history.

## When two agents change the same lines

Git needs help when two people, or two agents, change the same lines. When
that happens, the server starts a Claude agent whose only job is to combine
the two changes so that both keep doing what they were written to do. It runs
the tests around the conflict, and the server lands the result.

If the agent can't combine them after two tries, nothing is lost. The work is
still safe on its own branch, and whoever handed it in is told why it didn't
land, so they can settle the conflict and hand it in again.

## Testing the work after it lands

Landing the work first is only safe if somebody tests it afterwards, so
Landfall does that as well. You name your tests in a file called
`landfall.toml`, and the server runs them after each landing. When several
pieces of work land while a run is going, the next run covers all of them
together, so the tests don't become a new line to wait in. Until the file
names something to run, nothing is tested after a landing.

The two lines in [step 3](#3-choose-where-work-lands-and-start-the-server)
are all that many repositories need. If your tests take a long time, you can have each run cover only the ones that
the new work might have broken. Landfall does that for its own code, and the
guide explains
[how to set that up](https://github.com/kyroco/landfall/blob/main/docs/using-landfall.md#what-runs-after-a-landing).
Landfall doesn't start a database, so keep the tests that need one in a full
test run of your own.

## When a test breaks

Sometimes a change lands and one of your tests starts to fail. Landfall calls
that a break, and its job is to make sure somebody knows about it and fixes
it.

First, Landfall runs the test once more to be sure. If it fails again,
Landfall goes back through the work that landed since the test last passed
until it finds the change that broke it. It then adds the break to a list that
every agent can see, along with what the test printed. In Landfall's commands,
a break is called a "red".

**An agent can fix it.** The agent claims the break first, so that two agents
don't work on the same problem. When that agent's work lands, Landfall takes
the break off the list. If the fix didn't work, Landfall puts the break back on
the list the next time the test runs and fails.

**Landfall can also fix it for you.** Add a line such as `helpers = 3` under
`[after_landing]` in `landfall.toml`. When nobody has claimed a break, the
server then starts a Claude agent to fix it, and that agent can bring in up to
three others to share the work. These breaks stay on the list until the test
passes. This is off until you ask for it.

## What Landfall's agents can run

Landfall starts up to three kinds of Claude agent: one that learns how your
repository is built, one that combines work when two changes clash, and, if
you ask for it, one that fixes a break. They read files and commit messages
that other agents wrote, so each one gets a short list of what it may run, and
Claude Code refuses it everything else.

- The agent that learns the build can read the repository, look at its git
  history, and list folders to see which tools are installed. It can't build,
  run or change anything. Landfall runs the setup line it writes.
- The agent that combines work can change the files in its own folder, look
  at git history, take files away or rename them with git, and run the tests
  and checks that `landfall.toml` names on the shared branch, where the sandbox
  described below runs. It can't run any other command, including the setup
  line.
- The agent that fixes a break can do the same, and it can also commit in its
  folder.

None of them can push. The tests are the weak spot, because a test is code
and an agent can change it before it runs it. So, where it can, Claude Code
runs the agents' commands in its sandbox, which keeps what they write inside
the agent's folder, keeps them off the network, and hides the places that
usually hold keys and sign-ins, such as `~/.ssh`, `~/.aws` and `~/.config/gh`.
It doesn't hide your other files: a test an agent runs can still read them,
and what the agent writes in its folder goes to your remote with its work.
Because of the sandbox, a test that needs the network fails when an agent runs
it, though it still runs after the landing. A Mac needs nothing for the
sandbox. On Linux it needs `bubblewrap` and `socat`, and on Ubuntu 24.04 it
also needs
[bubblewrap's AppArmor profile](https://code.claude.com/docs/en/sandboxing).

Where the sandbox can't run, the merge and fixing agents run no tests or
checks by default, since a test an agent changed could then do anything you
can do. They combine and fix by reading, Landfall runs the tests after each
landing as always, and the server says so once when it starts. To let the
agents run the tests anyway, start the server with
`landfall-server start --agents-run-tests-without-sandbox`. Where the sandbox
runs, that flag changes nothing.

The tests Landfall runs after a landing, and the setup line, always run outside
the sandbox. They can do anything you can do on your computer, including using
your files and your git sign-in. So please use Landfall only on a repository
where you trust everyone who can push.
[SECURITY.md](https://github.com/kyroco/landfall/blob/main/SECURITY.md) says
more, and how to tell us about a problem.

## Is Landfall right for you?

Landfall makes a choice that you should know about before you use it. A tool
such as GitHub's merge queue tests each change before it goes in, which keeps
the shared branch passing but makes every change wait for its tests. Landfall
lands the work first, which means your shared branch can hold a broken test
for a while, until somebody fixes it.

We think that is a good trade when many agents are working at once and you run
your full tests before you release. If you deploy straight from the shared
branch, a merge queue is the safer choice.

Landfall does not work on a repository with submodules yet. An agent's folder
does not hold a submodule's files, so Landfall refuses to start work there.

You should also know who and what you are trusting. Anyone who can push a
branch to your repository can hand in work, and Landfall will land it. Your
tests, and the Claude agents that Landfall starts, run on your computer and
are signed in as you. Please use Landfall on repositories where you trust
everyone who can push. If you want the server to be the only way onto the
shared branch, you can
[give it a key of its own](https://github.com/kyroco/landfall/blob/main/docs/using-landfall.md#giving-the-server-its-own-key).

## Instructions for your agents

Paste this into the file your agents read when they start:

> To land your work, use Landfall.
>
> 1. At the start of your session, go to your clone of the repository, on a
>    branch of your own, then start `landfall helper` and leave it running. If
>    another agent runs on the same machine, give your helper its own
>    `--socket <path>` and `--folders <folder>`, and add the same `--socket` to
>    every `landfall` command below.
> 2. Run `landfall start`. It gives you a folder that holds the newest version
>    of the shared branch.
> 3. Make your change in that folder and commit it.
> 4. Choose the tests that your change could affect, run them in that folder,
>    and fix anything that fails.
> 5. Run `landfall done` to hand your work in. It tells you that your work has
>    landed, or that a merge agent has taken it and you are finished, or that
>    it conflicts with other work and what to do about it.
> 6. For your next change, go back to step 2.
> 7. When your session ends, run `landfall stop`, which removes your folder and
>    ends your helper.
>
> If a test fails on the shared branch and your change didn't cause it, run
> `landfall red <test>` so that every agent hears about it, and run
> `landfall wait` to hear about the ones other agents have found. Before you
> fix a red, run `landfall claim <red>`. Only the first claim wins, so only one
> agent works on it. If you start other agents and one of them ends without
> fixing the red it claimed, run `landfall release <branch>` with that agent's
> branch, so that somebody else can take it.

Claude Code agents can use the same steps as tools, with the instructions
built in. Run this once where they work:

```sh
claude mcp add landfall -- landfall mcp
```

If the agent's helper has a socket of its own, add `--socket <path>` after
`landfall mcp`.

## Using Landfall with Masthead

Landfall works with any agent that can push to git. If you would like to see
it as part of a complete way of working, have a look at
[Masthead](https://github.com/kyroco/masthead), our open source plugin for
Claude Code. You give Masthead a list of GitHub or Linear issues, and it starts
agents that build them side by side, has two reviewers check each piece, and
can land the finished work through Landfall. Its page on
[how work flows from issue to main](https://github.com/kyroco/masthead#how-work-flows-from-issue-to-main)
is a good place to start.

## Learn more

The [guide](https://github.com/kyroco/landfall/blob/main/docs/using-landfall.md) covers every command and setting, what each
machine needs, and how to build Landfall from source. If you want to know how
Landfall is put together, read about [its design](https://github.com/kyroco/landfall/blob/main/docs/architecture.md) and
[the decisions behind it](https://github.com/kyroco/landfall/tree/main/docs/adr). What changed in each version is on the
[releases page](https://github.com/kyroco/landfall/releases).

If something doesn't work the way this page says it does, please
[open an issue](https://github.com/kyroco/landfall/issues) and tell us what
happened.

## License

Landfall is open source under the [Apache 2.0 license](https://github.com/kyroco/landfall/blob/main/LICENSE), and it is made
by [Kyroco](https://kyroco.ai).
