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

<pre class="screen"><span class="b">acme/shop</span>   <span class="red">main red</span>   up 3 h 12 min   looked at GitHub 1 s ago

<span class="b">NOW</span>
  Landing       <span class="blue">  1</span>  gift-cards, 1 s
  Merge agents  <span class="yellow">  1</span>
<span class="dim">    cart + main   </span>  CHANGELOG.md, 1 min 40 s, running tests: totals
  Test runners  <span class="blue">  2</span>  4 of 10 done, for 2 landings
<span class="dim">    runner 1      </span>  checkout, 48 s
<span class="dim">    runner 2      </span>  search, 1 min 05 s
  Fixing agent  <span class="purple">  1</span>  red 7, 3 min 05 s, waiting for its helpers
<span class="dim">    helper 1      </span>  reading prices.rs
<span class="dim">    helper 2      </span>  searching the files
  Waiting       <span class="blue">  1</span>  landing not tested yet
  Failing tests <span class="red">  2</span>
<span class="red">    totals        </span>  red 7, held by the fixing agent
<span class="yellow">    old-import    </span>  no open red
  No result     <span class="yellow">  1</span>
<span class="yellow">    refunds       </span>  failed, and the landing that broke it is looked for next time
<span class="dim">  Can't run here  2</span>
<span class="dim">    orders-db     </span><span class="dim">  needs a database</span>
<span class="dim">    pool-db       </span><span class="dim">  needs a database</span>

<span class="b">LAST 30 MINUTES</span>
<span class="dim">    1:31 PM</span>  search    <span class="green">landed in 3 s</span>
<span class="dim">    1:29 PM</span>  tests     <span class="green">passed on 2 landings, in 6 min 34 s</span>
<span class="dim">    1:22 PM</span>  prices    <span class="yellow">clashed, combined by a merge agent in 2 min 06 s, landed</span>
<span class="dim">    1:21 PM</span>  red 7     <span class="red">totals failed on banner</span>
<span class="dim">    1:14 PM</span>  banner    <span class="green">landed in 2 s</span></pre>

## The top line

It names the repository, then tells you how the shared branch is, how long the
server has been running, and when it last looked for new work.

| It says | What it means |
|---|---|
| `main green` | No broken test is open, and none failed in the last run |
| `main red` | At least one broken test is open. The **Failing tests** row names it |
| `main has 2 failing tests` | Tests failed that no landing broke, such as those that already failed when Landfall first ran them. The next run tries them again |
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
| **Failing tests** | Every test that fails, [each on its own line](#failing-tests) |
| **No result** | Tests that [Landfall can't tell you about yet](#tests-with-no-result). The row is there only when there are some |
| **Can't run here** | Tests that [your test command skipped](#tests-with-no-result) |

For an agent, you see its latest step, such as the file it's reading. You never
see what's in a file, what an agent wrote, or what a test printed, except the
reason your test command gives for skipping one.

An agent working on another computer shows up once it hands its work in.

## Failing tests

Each failing test has a line of its own, and its color tells you what kind it is:

| Color | What it means |
|---|---|
| **Red** | The test is on [the list of broken tests](breaks.md). The line gives its number there, and who is fixing it |
| **Yellow** | The test failed in the last run, and no landing broke it. Most often it already failed when Landfall first ran it. The next run tries it again, and puts it on the list if it still fails. A test whose entry was [closed as a false alarm](breaks.md#without-the-landfall-program) stays yellow until it passes |

What each failing test printed is in `.git/landfall/merge.failing.txt`, on the
server's computer.

When many tests fail, the screen lists the first ones and says how many more there
are. To list them all, run `landfall-server watch | cat`. The two lists below work
the same way. In a narrow window, a long test name loses its beginning.

## Tests with no result

A test can have no result for two different reasons, and each has its own list:

| List | What it means | What to do |
|---|---|---|
| **No result**, in yellow | The test failed, or ran with others that failed, and the run ended before Landfall knew which test or which landing was at fault. The line says which | Nothing. The next run takes it again |
| **Can't run here**, dimmed | Your own test command said the test can't run on this computer, such as one that needs a database. The line gives [the reason it printed](tests.md#if-your-tests-take-a-long-time) | Nothing, if you test it somewhere else |

A test that can't run here isn't counted in a test run. While a run goes on,
Landfall learns that about a new test only once your command says so, so the total
can get smaller. If it says `the test command
gave no reason`, your command ended with exit code 77 and printed no reason.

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

1. **Is the server running?** The screen shows the command that starts it.
2. **Are you on the right computer?** The command finds only a server on the
   computer you run it on.
3. **Are you the same user?** Only the user who runs the server can see the
   screen. It opens no port.
4. **Did you just update from 1.2.0 or older?** That server can't answer until you
   stop it and start it again. A newer one updates itself.
