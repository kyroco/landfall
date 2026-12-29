# Testing after a landing

Landfall lands work first and tests it after. You name your tests in a file
called `landfall.toml`, at the top of your repository, on the shared branch.

> **Nothing is tested until you do this.**

## The simplest setup

For many repositories, this is the whole file:

```toml
[after_landing.checks]
tests = "cargo test --workspace --locked"
```

Put your own test command there. You can name more than one:

```toml
[after_landing.checks]
tests = "npm test"
types = "npm run typecheck"
```

To start from a file with every setting explained, run this in your clone:

```sh
landfall-server init
```

## When the tests run

- They run after each landing, on the server's computer.
- If more work lands during a run, the next run covers all of it at once. So
  the tests never become a new line to wait in.
- A test that fails is run once more before Landfall calls it broken.
- A command that runs longer than 10 minutes is stopped, and counts as failed.
  The server's `--agent-limit` option changes that.

## If your tests take a long time

Landfall can run only the tests that the new work might have broken. You give it
two commands: one that lists tests, and one that runs them.

```toml
[after_landing]
list = "sh scripts/tests-in-doubt.sh \"$1\""
run = "sh scripts/run-tests.sh \"$@\""
```

| Your command | What it gets | What it must do |
|---|---|---|
| `list` | The commit of the last run, or nothing | Print the tests that may have changed since then, one on each line. With nothing, print every test |
| `run` | The names of some tests | Run them, and succeed only if they all pass |

If a test can't run on this computer, `run` ends with exit code 77. Landfall then
counts it as neither passed nor failed.

To say why, print this line just before that, with your own reason at the end:

```text
landfall: cannot run here: needs a database
```

[The screen](monitoring.md#tests-with-no-result) then lists the test with that
reason. Landfall keeps the first 80 characters of the reason, and nothing else
that the command printed.

## Every setting

You can change all of these on a screen, with
[`landfall-server config`](server.md#change-the-settings), or by hand in the file.

These go under `[after_landing]`, or are that table's own `checks`:

| Setting | What it does | If you leave it out |
|---|---|---|
| `[after_landing.checks]` | Commands that run whole after every landing, each with a name | Nothing |
| `list` | Lists the tests to run. It needs `run` too | Leave out both, and only your named checks run. Set only one, and nothing is tested |
| `run` | Runs the tests it's given. It needs `list` too | Leave out both, and only your named checks run. Set only one, and nothing is tested |
| `runners` | How many runners share a run's tests, each in a built folder of its own | 2 |
| `together` | How many tests one command is given | 50 |
| `helpers` | Lets Landfall [fix broken tests](breaks.md#let-landfall-fix-it), with up to this many extra agents | Landfall fixes nothing |

## Tests that need a database

Landfall doesn't start a database, or anything else. Keep tests that need one in
a full test run of your own.

## Reading what a test printed

On the server's computer, in your clone:

| File | What it holds |
|---|---|
| `.git/landfall/merge.failing.txt` | What each failing test or check printed |
| `.git/landfall/merge.unreliable.txt` | Tests that failed once and then passed, from the last run that had any |

> **A broken test's output also goes to your repository,** so that agents can fix
> it. Make sure your tests don't print secrets.

## Checks for agents on Linux

A separate table, `[checks]`, names what an agent on Linux can run before it
hands work in, with `landfall check`:

```toml
[checks]
test = "cargo test"
lint = "cargo clippy -- -D warnings"
```

A check that already passed on exactly the same files isn't run again.

Instead of naming each check, a `[checks_from]` table can name two commands:
`list`, which prints the names of the checks, and `run`, which runs one.

With no `landfall.toml` at all, work still lands, and nothing is checked or
tested.
