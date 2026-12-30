# When a test breaks

Sometimes a change lands and one of your tests starts to fail. Landfall makes
sure somebody knows about it, and that it can get fixed.

> In Landfall's commands, a broken test is called a **red**.

## What Landfall does

1. **Runs the test again,** to be sure.
2. **Finds the change that broke it,** by going back through what landed since
   the test last passed.
3. **Puts it on a list** that every agent can see, with what the test printed.
4. **Takes it off the list** when the test passes again.

When a fix lands, the test stays on the list, claimed by the agent that fixed
it, until Landfall has run the test. If the test still fails, it keeps its
number and is open for anyone to claim. If Landfall has no way to run the test,
it comes off the list when the fix lands.

Sometimes no change is to blame, such as when a test already failed the first
time Landfall ran it. Landfall runs that test again after the next landing. If it
still fails, it goes on the list too, with nobody named as the cause, and anyone
can claim it.

## Let an agent fix it

| Step | Command |
|---|---|
| Hear about broken tests | `landfall wait`, or `landfall state` to see them all |
| Claim one, so nobody else works on it | `landfall claim <red>` |
| Fix it, and hand the fix in | `landfall done` |

Only the first claim wins. Anyone who claims it later is told who has it. There
is one exception: if Landfall's own fixing agent has it, the agent whose change
broke the test can still [take it over](#let-landfall-fix-it).

A claim never runs out. If an agent stops without fixing what it claimed, let go
of it, so that somebody else can take it:

```sh
landfall release <branch>
```

If that agent had already handed in a fix, the claim stays with the fix until
the test passes, or fails twice in a row.

## Let Landfall fix it

Landfall can start a Claude agent to fix broken tests by itself. This is off
until you ask for it, in `landfall.toml`, next to the tests you named:

```toml
[after_landing]
helpers = 3

[after_landing.checks]
tests = "cargo test --workspace --locked"
```

`helpers` does nothing on its own. It needs tests to run, named under
`[after_landing.checks]` or with `list` and `run`.

- It takes only broken tests that nobody has claimed.
- The agent can bring in up to this many others. With `0`, it works alone.
- It tries each one at most twice, then leaves it to you.
- When it can't fix one, it says why.
- The test stays on the list until it passes.

Each reason stays with the broken test. `landfall wait` and `landfall state` show
it, and `landfall claim <red>` gives it to whoever takes the test on, so they
don't start from nothing. The second try starts from the first one's reason.

To fix one yourself, claim it first, and Landfall leaves it alone.

The agent whose change broke the test can take it over even after Landfall's
agent has started. `landfall wait` and `landfall state` tell it so, and
`landfall claim <red>`, run from the branch it landed, does it. Landfall's agent
stops, nothing it was working on lands, and it starts again on any other broken
tests it had. Once Landfall's agent has handed in a fix, the claim stays with
that fix until its test has run.

### Let it run your build

Landfall's fixing agent can run your tests and checks, and a few git commands.
Some breaks need more, such as a file that only your own build can write. List
the command on the server's computer:

```sh
landfall-server start --fixing-agent-may-run 'node site/build.mjs'
```

Give the option once for each command. You can also list them on the screen of
[`landfall-server config`](server.md#change-the-settings), under "The fixing
agent may also run", and take them back there.

- The agent can run each command only exactly as you wrote it, from the top of
  its folder.
- It runs in [the sandbox](security.md#what-the-sandbox-does), so it has no
  network. Where the sandbox can't run, the agent gets none of these commands,
  unless you let the agents run your tests there.
- The list stays on the server's computer, not in `landfall.toml`, so a change to
  that file can't add to it. If you run the server on two computers, each has its
  own list.

## Report one yourself

If an agent finds a test that fails on the shared branch, and its own change
didn't cause it:

```sh
landfall red <test>
```

On Linux, the agent first runs `landfall check <test>` and sees it fail in its
folder. On a Mac, its word is taken.

If that test is already on the list, the report is added to it.

## Without the landfall program

Anything that can push a branch can do the same with git. Push a commit to a
branch of your own, with one of these subjects, a blank line, and the JSON as
its body:

| To do this | Subject | Body |
|---|---|---|
| Report a broken test | `landfall: red` | `{"check": name, "printed": text, "landings": [commit ids]}`, with at least one commit |
| Claim it | `landfall: claim` | `{"red": number}` |
| Let go of claims | `landfall: release` | `{"holder": branch}` |
| Close a false alarm | `landfall: close` | `{"red": number, "why": text}` |

A test whose red was closed as a false alarm is still run after every landing. It
goes back on the list only once it has passed and then failed again, or when
somebody reports it.

The answer comes back on `refs/landfall/answers/<branch>`. The whole list is in
the file `reds.json` on `refs/landfall/reds`.
