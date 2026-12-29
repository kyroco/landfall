# Landfall

[![Latest release](https://img.shields.io/github/v/release/kyroco/landfall?label=release)](https://github.com/kyroco/landfall/releases/latest)
[![License: Apache 2.0](https://img.shields.io/badge/license-Apache%202.0-blue)](https://github.com/kyroco/landfall/blob/main/LICENSE)

Landfall sits on top of git, between your AI coding agents and your
repository, so that many agents can land their finished work on the same
branch at the same time. It takes over the part that agents otherwise have to
do one at a time, which is merging each change, settling its conflicts with
other changes, and testing the result. Your repository stays an ordinary git
repository, and it stays where it is today. The server runs on a Linux machine
(x86_64) or on a Mac with Apple silicon.

The whole documentation is at **[kyroco.github.io/landfall](https://kyroco.github.io/landfall/)**.

To see what that looks like, [watch a replay of a real afternoon](https://kyroco.github.io/landfall/replay/)
of Landfall landing its own code: 30 changes from AI agents, the clashes a
Claude agent combined, and the one test that broke, each at the time it
happened.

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
agent that works on that repository, wherever the agent runs.

1. **Install it** on that computer:

   ```sh
   brew install kyroco/tap/landfall
   ```

   No Homebrew? [One other line](https://kyroco.github.io/landfall/install.html)
   does the same. To update later, run `brew upgrade landfall`: a running server
   goes on as the new version by itself.

2. **Sign in to Claude.** Install [Claude Code](https://code.claude.com), run
   `claude`, and sign in. Landfall uses it to combine work that clashes, and to
   work out how your repository is built so that it can test each landing.
   Without it, work still lands, but untested.

3. **Choose where work lands.** Make a branch named `landing` and move its work
   to `main` when you choose, or land straight on `main` with `--branch main`.
   [Choose where work lands](https://kyroco.github.io/landfall/start.html) helps you decide.

4. **Start the server** in a clone of your repository. On a Mac or on
   Linux, run `landfall-server start --stay-up`.

5. **Name your tests** in a file called `landfall.toml` on the shared branch:

   ```toml
   [after_landing.checks]
   tests = "cargo test --workspace --locked"
   ```

6. **Tell your agents.** Install Landfall where they run too,
   and give them [the instructions](https://kyroco.github.io/landfall/agents.html).

Each step is explained in full in [Run it on Linux](https://kyroco.github.io/landfall/linux.html) and
[Run it on a Mac](https://kyroco.github.io/landfall/mac.html).

## What Landfall's agents can run

Landfall starts Claude agents to learn how your repository is built, to
combine work when two changes clash and, if you ask for it, to fix a break.
They read files and commit messages that other agents wrote, so each one may
run only the few commands its job needs. Claude Code refuses everything else,
and none of them can push.

A test is code, and an agent can change it before running it. So the agents'
commands also run in Claude Code's sandbox, which keeps what they write inside
their own folder, keeps them off the network, and hides the usual places for
keys, such as `~/.ssh`. A Mac has the sandbox built in. Linux needs
`bubblewrap` and `socat`.

**Without the sandbox, the agents don't run your tests.** They combine and fix
work by reading it, and Landfall still runs your tests after each landing.
That is the default. To let the agents run your tests anyway, start the server
with this flag:

    landfall-server start --agents-run-tests-without-sandbox

Landfall itself runs your setup command and your tests outside the sandbox,
where they can do anything you can do on that computer. So please use Landfall
only on a repository where you trust everyone who can push.
[SECURITY.md](https://github.com/kyroco/landfall/blob/main/SECURITY.md) lists
what each agent may run and what the sandbox doesn't cover.

## Learn more

| To learn | Read |
|---|---|
| How a landing works, and what happens when two agents clash | [A landing, step by step](https://kyroco.github.io/landfall/landing.html) |
| How to name your tests, and run only the ones in doubt | [Testing after a landing](https://kyroco.github.io/landfall/tests.html) |
| What happens when a test breaks, and who fixes it | [When a test breaks](https://kyroco.github.io/landfall/breaks.html) |
| Every command your agents run | [The agent's commands](https://kyroco.github.io/landfall/commands.html) |
| Every option of the server | [The server](https://kyroco.github.io/landfall/server.html) |
| Whether Landfall suits your repository | [Is it right for you?](https://kyroco.github.io/landfall/why.html#is-it-right-for-you) |
| How Landfall is put together, and why | [Its design](https://github.com/kyroco/landfall/blob/main/docs/architecture.md) and [the decisions behind it](https://github.com/kyroco/landfall/tree/main/docs/adr) |
| What changed in each version | [The releases page](https://github.com/kyroco/landfall/releases) |

If something doesn't work the way the documentation says it does, please
[open an issue](https://github.com/kyroco/landfall/issues) and tell us what
happened.

## License

Landfall is open source under the [Apache 2.0 license](https://github.com/kyroco/landfall/blob/main/LICENSE), and it is made
by [Kyroco](https://kyroco.ai).
