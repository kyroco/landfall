# Why we built it

## Agents are faster than the tools

Git and the tools around it were designed for people, and AI agents finish
work much faster than people do. In October 2026, Anthropic wrote about
[what that did to its own tools](https://www.anthropic.com/research/redesigning-source-control).
The company went from merging about 2,500 code changes a day in May to more
than 30,000 a day in September, which is about twelve times as many. Writing
the code was no longer what held it back. The bottleneck had become "all of
the developer infrastructure built for human scale: source control, builds,
and CI".

## Bringing the idea to git

Anthropic replaced git with a system of its own. It also said that such a
system only makes sense for enormous repositories, and it shared what it
had learned so that other developers could bring the best of those ideas to
git. Landfall is our way of doing that. A server does the merging, nobody
stands in a merge queue, a Claude agent settles the conflicts, and the tests
run after the work has landed. Landfall is our own work, and it has no
connection to Anthropic.

## The line your agents wait in

You don't have to be anywhere near that size to have the problem. When several
AI coding agents work on the same repository, they end up waiting for each
other. An agent finishes its change, but before the change can go in, it has
to catch up with everything that landed while it was working and run the tests
again. By the time those tests pass, another agent has landed something else,
and it has to start over. The more agents you run, the longer that line gets.

Landfall takes that line away. Each agent pushes its finished work to a branch
of its own, and Landfall merges that work into your shared branch within
seconds. When a test breaks afterwards, Landfall finds the change that broke
it and reports it to your agents.

## What it did for us

At [Kyroco](https://kyroco.ai), our own agents were stuck in that line, so we
started using Landfall a week later.

| | Before, on December 5, 2026 | With Landfall, December 12 to 25, 2026 |
|---|---|---|
| **Work** | 12 finished changes, in one repository | 292 pieces of work, in four repositories |
| **The wait** | About 4 hours each on average, and almost 6 for one | Within 5 seconds, for more than 95% of them |

## Is it right for you?

| | A merge queue, such as GitHub's | Landfall |
|---|---|---|
| **Tests run** | Before a change goes in | After it lands |
| **Agents wait** | For the tests, every time | About 10 seconds, for the answer |
| **The shared branch** | Keeps passing | Can hold a broken test for a while |
| **Best when** | You deploy straight from that branch | Many agents work at once, and you run full tests before a release |

Two more things to know first:

- **Trust:** anyone who can push a branch can hand in work, and your tests run on
  your computer. [Security](security.md) explains what that means.
- **Submodules:** Landfall can't work on a repository that uses them yet.
