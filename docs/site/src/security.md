# Security

**Use Landfall only on a repository where you trust everyone who can push.**
This page says why, and what Landfall does to limit the rest.

## At a glance

| Who | What they can do |
|---|---|
| Anyone who can push a branch | Hand in work, and Landfall lands it |
| Your tests and setup command | Anything you can do on the server's computer |
| The Claude agents Landfall starts | Only the few commands on their list |

Tests are code, and the work handed in can change them. That is why it matters
who can push.

## Before you start

| Do this | Why |
|---|---|
| Check who can push to the repository | They can all get code onto the server's computer |
| Make sure your tests don't print secrets | What a failing test prints goes to your repository |
| On Linux, [install the sandbox's two packages](linux.md#what-you-need) | Without them, the agents don't run your tests |
| If you want, [give the server its own key](key.md) | It can make Landfall the only way onto the shared branch |

## What Landfall's agents can run

Landfall starts Claude agents for three jobs. Claude Code refuses each one
anything that isn't on its list, and **none of them can push**.

| The agent that... | Can | Can't |
|---|---|---|
| **Learns how your repository is built** | Read it, look at its history, list folders and find programs | Change, build or run anything |
| **Combines work that clashes** | Edit files in its own folder, look at git's history, remove or rename files, and run the tests and checks you named | Commit, or run anything else, such as your setup command |
| **Fixes a broken test,** if you turned that on | The same, commit its work, start the helper agents you allowed, and run [the commands you listed for it](breaks.md#let-it-run-your-build) | Run anything else, such as your setup command |

## What the sandbox does

An agent can change a test before running it, or the code that a command you
listed runs. So the agents' commands also run in
Claude Code's sandbox.

| The sandbox | |
|---|---|
| Keeps what they write inside their own folder, its git folder and the temporary folder | **Yes** |
| Keeps them off the network | **Yes** |
| Hides the usual places for keys and sign-ins | **Yes** |
| Keeps them from changing the commits Landfall keeps for the agents | **Yes** |
| Hides your other files | **No** |
| Hides the server's environment variables | **No** |

A test or a listed command that an agent runs can still read your other files,
and the environment variables the server started with. So don't start the server with a token in
its environment that they shouldn't have. What the agent writes in its folder
reaches your repository.

Claude Code also lets the agents run its own read-only commands, such as `cat`
and `git blame`, on files in their own folder, even though those commands are
not on Landfall's lists.

Since the sandbox has no network, a test or a listed command that needs one fails
when an agent runs it. The test still runs normally after the landing.

## If the sandbox can't run

**The agents then don't run your tests.** That is the default. They combine and
fix work by reading it, and Landfall still runs your tests after each landing.
The fixing agent doesn't get the commands you listed for it either. The few
other commands on their lists, such as reading git's history, then run
without the sandbox.

The server tells you when it starts: "Claude Code's sandbox can't run here", and
why. On Ubuntu 24.04, the usual reason is the missing
[AppArmor profile](https://code.claude.com/docs/en/sandboxing).

To let the agents run your tests, and the fixing agent the commands you listed,
anyway:

```sh
landfall-server start --agents-run-tests-without-sandbox
```

> **Know the risk:** a test that an agent changed, or code it changed that a
> listed command runs, can then do anything you can do on that computer.

## What Landfall writes down

| Where | What can end up there |
|---|---|
| Your repository | What each test on [the list of broken tests](breaks.md) printed, so that agents can fix it, and why Landfall's fixing agent couldn't fix it, in the agent's own words |
| The server's computer, in `.git/landfall` | What every failing test printed, and the reason a skipped test gave |
| The server's log, on your computer | The last lines your setup command printed, if it failed |

> **MAKE SURE YOUR TESTS DON'T PRINT SECRETS.**

## Report a problem

If you find a way to misuse Landfall, please tell us privately first, so that we
can fix it before other people read about it.

1. Open [GitHub's private report form](https://github.com/kyroco/landfall/security/advisories/new).
2. Say which version you use, what somebody could do, and how to see it happen.
3. We answer you there, and name you in the release notes when the fix is out,
   unless you'd rather we didn't.

## The full detail

[SECURITY.md](https://github.com/kyroco/landfall/blob/main/SECURITY.md) has each
agent's exact list, every place the sandbox hides, and the kinds of problems we
want to hear about.
