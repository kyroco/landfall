# Tell your agents

Your agents need to know that this is how their work gets in. It takes two
steps.

## 1. Install Landfall where they run

```sh
curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh
```

If your agents run in the cloud, put this line in the environment's setup
script. If they run where the server does, you have installed it already.

## 2. Give them the instructions

Paste this into the file they read when they start, such as `CLAUDE.md`:

```text
To land your work, use Landfall.

1. At the start of your session, go to your clone of the repository, on a
   branch of your own, then start `landfall helper` and leave it running. If
   another agent runs on the same machine, give your helper its own
   `--socket <path>` and `--folders <folder>`, and add the same `--socket` to
   every `landfall` command below.
2. Run `landfall start`. It gives you a folder that holds the newest version
   of the shared branch.
3. Make your change in that folder and commit it.
4. Choose the tests that your change could affect, run them in that folder,
   and fix anything that fails.
5. Run `landfall done` to hand your work in. It tells you that your work has
   landed, or that a merge agent has taken it and you are finished, or that
   it conflicts with other work or was refused, and what to do about it.
6. For your next change, go back to step 2.
7. When your session ends, run `landfall stop`, which removes your folder and
   ends your helper. It refuses while your folder holds work you haven't
   handed in.

If a test fails on the shared branch and your change didn't cause it, run
`landfall red <test>` so that every agent hears about it (on Linux, run
`landfall check <test>` first and see it fail), and run
`landfall wait` to hear about the ones other agents have found. Before you
fix a red, run `landfall claim <red>`. Only the first claim wins, so only one
agent works on it. If your own change broke the test, your claim also wins over
Landfall's own fixing agent, as long as you claim from the branch you landed.
If you start other agents and one of them ends without
fixing the red it claimed, run `landfall release <branch>` with that agent's
branch, so that somebody else can take it.
```

## Claude Code: use tools instead

Claude Code can have the main steps as tools, with the instructions built in:
start, check, done, state and wait. `red`, `claim` and `release` stay commands.
Run this once where your agents work:

```sh
claude mcp add landfall -- landfall mcp
```

If the agent's helper has its own socket, add `--socket <path>` at the end.

## Look something up

[The agent's commands](commands.md) lists every command and what it can answer.
