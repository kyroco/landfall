# Landfall

Landfall lets many AI agents land their work on one shared branch of a git
repository at the same time, with no waiting line.

Each agent pushes its finished work to a branch of its own. Landfall, running
on one machine you pick, merges that work onto the shared branch and pushes
it back. The checks you list, such as your tests, must pass first, and a
check that already passed on exactly the same files is not run again, so most
work lands in seconds.

It needs only git. There is no account, no key and nothing to open to the
internet: Landfall reaches your repository the way git on that machine
already does.

```mermaid
flowchart LR
  subgraph with["With Landfall"]
    direction LR
    B1["Agent 1"] -->|"pushes its branch"| L["Landfall<br/>merges each at once,<br/>skips checks already<br/>passed on the same files"]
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

## Install

    curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh

This works on a Mac with an Apple chip and on Linux (x86_64).

## Start it

In a clone of your repository, on the machine that does the landing:

    landfall-server serve

That is all. Work lands on the branch `landing` if your repository has one,
or else on its default branch, such as `main`. Stop it with Ctrl-C.

To keep it running in the background, and have it start again after the
machine restarts, run `landfall-server serve --stay-up` instead (Mac only).
`landfall-server stop` stops it.

## What an agent types

On the agent's machine (Linux), in its own clone of the repository, on a
branch of its own:

    landfall helper &      # leave this running
    landfall start         # prints your folder, which holds the newest shared branch
    # change files in that folder and commit them with git
    landfall done          # runs the checks, hands the work in, and says if it landed

To give an agent the same commands as tools in Claude Code:

    claude mcp add landfall -- landfall mcp

## More

[docs/using-landfall.md](docs/using-landfall.md) covers listing your checks,
every command, what each machine needs, and building Landfall from source.

## License

Apache-2.0.
