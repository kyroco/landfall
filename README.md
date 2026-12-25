# Landfall

Landfall lets many AI agents land their work on one shared branch of a git
repository at the same time, with no waiting line.

![How Landfall works: agents hand in through GitHub, the Landfall server on
your Mac lands each piece of work in about a second, starts a headless
Claude CLI agent only when work clashes, and runs your checks after](docs/how-landfall-works.svg)

## Why it matters

Without Landfall, agents take turns. Each one waits for the agent ahead of
it, catches up with the work that just landed, and runs every test again.
With ten agents, the last one waits for nine.

With Landfall, there is no line. Each agent's work lands in about a second,
as soon as git can merge it. Each agent runs only the tests its own change
can affect, so nobody reruns the whole test suite to land a small change.

## How it works

1. An agent finishes a change, runs the tests that change can affect, and
   hands it in by pushing its own branch to GitHub.
2. The Landfall server, on your Mac, sees the hand-in within about 2
   seconds.
3. The server merges the work onto the newest shared branch and pushes it
   back to GitHub. Many agents land side by side, each in about a second.
4. The agent reads the answer: landed.

Three things run beside the landings, on your Mac:

- A **merge agent**, when two changes edit the same lines. It is the Claude
  CLI with no window (`claude -p --model haiku`). It combines them, runs the
  tests around the clash, and the server lands the result.
- **Runners**, after every landing. They run what your repository names in
  `landfall.toml`: the tests the new landings put in doubt, and checks such as
  a type check. One run covers every landing that waits, so no line forms.
  When something fails, they find the landing that broke it and open a "red"
  that every agent hears about. They start no database, so tests that need
  one are left to your own full run.
- A **supervising agent**, only if you ask for it with `helpers` in
  `landfall.toml`. When something broke and nobody has claimed it, it fixes it
  with up to that many helpers, which divide the work among themselves. The
  runners check the fix like any other work.

You approve nothing along the way. You see the landed work on the shared
branch, as you see any commit.

## Set it up: four steps, once

1. **Install Landfall** on the Mac that will do the landing:

       curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh

   Run the same line again to update. From 1.0.0-rc3 or older, first run
   `landfall-server stop` in each clone, which takes down the test database
   those versions kept running.

2. **Sign in to Claude** on that Mac by running `claude` once, if you
   haven't. The server uses your sign-in to start its merge agents, and
   to learn once how your repository is built. Without it, work still lands, and an agent whose change clashes
   is told to fix the clash itself.

3. **Start the server** in a clone of your repository on that Mac:

       landfall-server start --stay-up

   It keeps running, and starts again after the Mac restarts.
   `landfall-server stop` stops it. Work lands on the branch `landing` if
   your repository has one, or else on its default branch, such as `main`.

   To make the hand-in the only way onto that branch, give the server a
   key of its own: make an SSH key, add it to the repository with write
   access (on GitHub, a deploy key), and start the server with
   `--ssh-key <file>`. Then set a rule at your host that only that key may
   push to the branch. On GitHub, that is a ruleset on the branch that
   restricts updates, with "Deploy keys" on its bypass list. GitHub lets
   every deploy key of the repository through that way, not one named key,
   so give no other deploy key write access.

4. **Tell your agents to use it.** Install Landfall with the same line
   wherever they run (for cloud agents, in the environment's setup script),
   and paste the steps under [For your agents](#for-your-agents) into their
   instructions, such as the repository's `CLAUDE.md`.

You can also list your test commands, so agents on Linux can run them
through Landfall: run `landfall-server init` in the clone, fill in the
`landfall.toml` it writes, and commit it. This is optional. Agents pick
their own tests either way.

## For your agents

Paste this into your agents' instructions:

> To land your work, use Landfall.
>
> 1. Once, in your clone of the repository, on a branch of your own, start
>    `landfall helper` and leave it running. If another agent runs on this
>    machine, give your helper its own `--socket <path>` and
>    `--folders <folder>`, and add the same `--socket` to every `landfall`
>    command below.
> 2. Run `landfall start`. It gives you a folder holding the newest shared
>    branch.
> 3. Make your change in that folder and commit it.
> 4. Pick the tests your change can affect, run them in the folder, and fix
>    what fails.
> 5. Run `landfall done` to hand your work in. It prints one of three
>    answers: your work landed; or a merge agent took it and you are
>    finished; or it clashed, and it says what to do.
> 6. For your next change, go back to step 2.
> 7. When your session ends, run `landfall stop`. It removes your folder
>    and ends your helper.
>
> If a test fails on the shared branch itself, not because of your change,
> run `landfall red <test>` so every agent hears of it. `landfall wait`
> tells you of reds others found. Before fixing a red, run
> `landfall claim <red>`: only the first claim wins, so only one agent fixes
> it. Whatever starts your agents runs `landfall release <branch>` when one
> ends without fixing the red it holds.

For Claude Code agents, this gives them the same steps as tools, with the
instructions built in:

    claude mcp add landfall -- landfall mcp

Add `--socket <path>` after `landfall mcp` when the agent's helper has its
own socket.

## See it in a real workflow

[Masthead](https://github.com/kyroco/masthead) is our open source plugin for
Claude Code, and it shows a full workflow that can ship through Landfall. You
give it a list of GitHub or Linear issues. It starts agents that build them
side by side, two reviewers check each piece, and Landfall lands the work on
a `landing` branch. When you say go, one test run checks everything together
and moves `main`. Masthead opens pull requests unless you turn Landfall on,
by setting `PROJECT_LANDFALL` to `on`.

Start with
[How work flows from issue to main](https://github.com/kyroco/masthead#how-work-flows-from-issue-to-main).
Landfall does not need Masthead: it works with any agents that can push to
git.

## What each machine needs

- The server runs on a Mac (Apple silicon) or Linux (x86_64).
- Agents run on a Mac (Apple silicon) or Linux (x86_64). On Linux,
  `landfall check` can also run the commands listed in `landfall.toml`, and
  a check that already passed on exactly the same files is not run again.
  On a Mac, `landfall check` runs nothing, and the agent runs its own tests.
- Every machine needs git and the sign-in git already uses there. There is
  no account, no key and nothing to open to the internet.

## More

[docs/using-landfall.md](docs/using-landfall.md) covers every command, what
each machine needs, and building Landfall from source.

## License

Apache-2.0.
