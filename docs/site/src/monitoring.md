# See what the server is doing

One command shows the server at work: what is landing, which agents are running,
what they're doing, and what got done lately. It's a screen in your terminal, and
it updates every second.

## Open the screen

On the computer the server runs on, in any clone of the repository, run:

```sh
landfall-server watch
```

Press Ctrl-C to close it. Closing it doesn't affect the server.

```text
acme/shop   main red   up 3 h 12 min   looked at GitHub 1 s ago

NOW
  Landing        0
  Merge agents   1
    cart + prices + main  CHANGELOG.md, 1 min 40 s, running tests: totals
  Test runners   1  4 of 10 done, for 2 landings
    runner 1        checkout, 48 s
  Fixing agent   1  red 7, 3 min 05 s, waiting for its helpers
    helper 1        reading prices.rs
  Waiting        1  landing not tested yet
  Reds           1  red 7, totals, held by the fixing agent

LAST 30 MINUTES
    1:31 PM  search  landed in 3 s
    1:21 PM  red 7   totals failed on banner
```

## The top line

It names the repository, then tells you how the shared branch is, how long the
server has been running, and when it last looked for new work.

| It says | What it means |
|---|---|
| `main green` | No broken test is open, and none failed in the last run |
| `main red` | At least one broken test is open. The **Reds** row lists them |
| `main has 2 failing tests` | Tests failed that no landing broke, such as those that already failed when Landfall first ran them |
| `last reached GitHub 2 min 10 s ago`, in yellow | The server hasn't reached your git host for a while, so new work isn't being picked up |
| `not answering` | [No server answered](#if-it-says-not-answering) |

## What's happening now

Each row starts with a count. A count of 0 is green.

| Row | What it counts |
|---|---|
| **Landing** | Work being merged into the shared branch right now |
| **Merge agents** | Claude agents [combining work that clashed](landing.md), with the files that clashed |
| **Test runners** | Runners [testing what landed](tests.md), and the test each is on |
| **Fixing agent** | The Claude agent [fixing broken tests](breaks.md#let-landfall-fix-it) nobody took on, and its helpers |
| **Waiting** | Landings that no test run has started on yet |
| **Reds** | [Broken tests](breaks.md), and who is on each |

For an agent, you see its latest step, such as the file it's reading. You never
see what's in a file, what a test printed, or what an agent wrote.

An agent working on another computer shows up once it hands its work in.

## What got done

The list at the bottom has the newest first: work that landed or was turned away,
test runs, tests that broke or were fixed, and what the fixing agent did. It goes
back 30 minutes. To see more, say how far:

```sh
landfall-server watch --last 2h
```

The server keeps this list only while it runs, so it starts empty after a restart.

## From another computer

Go through SSH. The `-t` is what makes the screen live:

```sh
ssh -t my-server 'cd src/myrepo && landfall-server watch'
```

If it says `command not found`, write out where the program is, such as
`~/.local/bin/landfall-server`.

Times are in the server computer's time zone. To see yours, put it in front of the
command:

```sh
ssh -t my-server 'cd src/myrepo && TZ=America/New_York landfall-server watch'
```

## Options

| Option | What it does |
|---|---|
| `--last <time>` | How far back the list goes, such as `2h`. The default is 30 minutes |
| `--remote <name>` | Uses this git remote instead of `origin` |
| `--repo <clone>` | Uses the clone in this folder instead of the one you're in |

To turn color off, set `NO_COLOR=1`. Sent to a file or another program, the
screen prints once, with no color, and ends.

## If it says not answering

Check these in order:

1. **Is the server running?** The screen shows the command that starts it. If it
   runs as a service on Linux, use
   [the service's own commands](linux.md#at-a-glance) instead.
2. **Are you on the right computer?** The command finds only a server on the
   computer you run it on.
3. **Are you the same user?** Only the user who runs the server can see the
   screen. It opens no port.
4. **Did you just update Landfall?** A server that started before the update
   can't answer until you stop it and start it again.
