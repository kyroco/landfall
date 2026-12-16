# Landfall

Landfall lets many AI agents land their work on one shared branch of a git
repository at the same time, with no waiting line.

Each agent pushes its finished work to a branch of its own. Landfall, running
on one machine you pick, merges that work onto the shared branch and pushes
it back at once, in seconds. Each agent runs the checks you list, such as
your tests, on its own machine before it hands in, and a check that already
passed on exactly the same files is not run again. Landfall checks nothing at
the door: work that git can merge lands, and when two pieces of work clash,
one merge agent on your machine combines them and Landfall lands the result.

```mermaid
flowchart LR
  subgraph with["With Landfall"]
    direction LR
    B1["Agent 1"] -->|"pushes its branch"| L["Landfall<br/>merges and lands<br/>each at once"]
    B2["Agent 2"] -->|"pushes its branch"| L
    B3["Agent 3"] -->|"pushes its branch"| L
    L -->|"all together,<br/>seconds each"| M2["shared branch"]
  end
  subgraph without["Without Landfall"]
    direction LR
    A1["Agent 1"] --> Q["One line:<br/>each waits, catches up<br/>with the last, reruns<br/>every test"]
    A2["Agent 2"] --> Q
    A3["Agent 3"] --> Q
    Q -->|"one at a time,<br/>minutes each"| M1["shared branch"]
  end
```

## What you do

You do four things, once. After that the agents and Landfall work on their
own.

1. **Install Landfall** on the machine that will do the landing, such as
   your Mac:

       curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh

   Run the same line to update. It replaces any older Landfall on your PATH,
   and Landfall says when it starts if a newer one is out.

2. **Start it** in a clone of your repository on that machine:

       landfall-server start --stay-up

   It keeps running, and starts again after the machine restarts.
   `landfall-server stop` stops it. (`--stay-up` is for a Mac; leave it off
   to run Landfall only while that terminal is open.)

3. **List your checks**, such as your tests, so every agent runs them before
   it hands in. Run `landfall-server init` in the clone, fill in the file it
   writes, `landfall.toml`, and commit it. With no list, agents run no
   checks.

4. **Tell your agents to use it.** Install Landfall with the same line
   wherever they run (for cloud agents, in the environment's setup script),
   and paste the text under [For your agents](#for-your-agents) into their
   instructions, such as the repository's `CLAUDE.md`.

## What happens on its own

- An agent finishes a piece of work and hands it in by pushing its own
  branch.
- Landfall, on your machine, merges it onto the newest shared branch and
  pushes the result at once, with no check run or looked up. The landing's
  message lists the subjects of the agent's own commits.
  Work lands on the branch `landing` if your repository has one, or else on
  its default branch, such as `main`.
- The agent hears back in seconds that its work landed.
- When two agents' work clashes, Landfall starts one merge agent, `claude`
  on Haiku, on your machine. It combines the two and runs the tests around
  the clash, and Landfall lands the result. Other work that clashes in the
  same files while it works goes to the same agent. This needs `claude` installed and
  signed in there; without it, the agent hears of the clash and fixes it.
- When work lands on top of other work that landed since it started, one
  check agent on your machine runs only the tests the two could break
  together, after the landing, and writes what it found as a git note on the
  landing (`git log --notes=landfall` once you fetch `refs/notes/landfall`).
  Each test it finds failing is reported as a red, which every listening
  agent hears.

You approve nothing along the way. You see the landed work on the shared
branch, as you see any commit.

## For your agents

Paste this into your agents' instructions:

> To land your work, use Landfall. Once, in this clone and on a branch of
> your own, start `landfall helper` and leave it running. Then run
> `landfall start` to get a folder with the newest shared branch, make and
> commit your change in that folder, run `landfall check` to run the
> repository's checks, and run `landfall done` to hand it in.
> Read what `done` prints: either your work landed, or a merge agent took it
> and you are finished, or it says what to fix.
> When a check fails on the shared branch's own files, not because of your
> change, run `landfall red <check>` so every agent hears of it, and run
> `landfall wait` to hear of reds others found; your own rules decide who
> fixes one. Before fixing a red, run `landfall claim <red>`: only the first
> claim wins, so only one agent fixes it. Whatever starts your agents runs
> `landfall release <branch>` when one ends without fixing the red it holds.

For Claude Code agents, this gives them the same steps as tools:

    claude mcp add landfall -- landfall mcp

Agents run on Linux (x86_64) or a Mac (Apple silicon). On a Mac, `landfall check`
runs nothing: the agent runs its own tests. Landfall needs git on every machine, and the
sign-in git already uses there: there is no account, no key and nothing to
open to the internet.

## More

[docs/using-landfall.md](docs/using-landfall.md) covers listing your checks,
every command, what each machine needs, and building Landfall from source.

## License

Apache-2.0.
