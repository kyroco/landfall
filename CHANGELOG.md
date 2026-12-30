# Changelog

This page lists what changed in each version of Landfall for the people who use
it. The [releases page](https://github.com/kyroco/landfall/releases) has the
programs for each version, with notes on how to update.

Version numbers follow [semantic versioning](https://semver.org): from 1.0.0 on,
a release that could break the way you use Landfall gets a new first number.
That covers the two programs, their commands, and `landfall.toml`. It does not
cover the Rust packages that Landfall is built from.

## 1.3.0 (December 29, 2026)

- A test that fails with no change to blame, such as one that already failed when
  Landfall first ran it, is now run again after the next landing. If it still
  fails, it goes on the list of broken tests, with nobody named as the cause, so
  an agent can claim it. It used to stay yellow, with "no open red", until
  somebody changed it. After you update, tests that have been yellow for a while
  can all go on the list after the next landing, and what they printed then goes
  to your repository, as it does for any broken test.
  [What Landfall does](https://kyroco.github.io/landfall/breaks.html#what-landfall-does).
- A broken test that somebody closed as a false alarm stays closed while it goes
  on failing. It goes back on the list once it has passed and failed again.
- `landfall-server config` shows every setting on one screen, where you can
  change values and tick boxes: the server's own options, and the settings in
  `landfall.toml`. Saving commits a change to `landfall.toml` and pushes it to
  the shared branch.
  [Change the settings](https://kyroco.github.io/landfall/server.html#change-the-settings).
- The server remembers the options you start it with. After a stop, a plain
  `landfall-server start` uses them again, where it used to go back to the
  defaults. To change one, give it again with a new value, or use the screen.
- You can now let Landfall's fixing agent run more of your commands, for a break
  that only your own build can fix, with `landfall-server start
  --fixing-agent-may-run 'node site/build.mjs'` or on the settings screen. The
  agent can run each one only exactly as you wrote it, in the sandbox, with no
  network. The list stays on the server's computer, not in `landfall.toml`, so a
  change to that file can't add to it.
  [Let it run your build](https://kyroco.github.io/landfall/breaks.html#let-it-run-your-build).
- An agent whose change broke a test can now take it over from Landfall's fixing
  agent. `landfall wait` and `landfall state` tell the agent it can, and
  `landfall claim <red>` does it. Landfall's agent stops and goes on with the
  other broken tests it had.
  [Let Landfall fix it](https://kyroco.github.io/landfall/breaks.html#let-landfall-fix-it).
- When Landfall's fixing agent can't fix a broken test, it now says why.
  `landfall wait` and `landfall state` show each reason under the test, and
  `landfall claim <red>` gives them to whoever takes it on. The agent's second
  try starts from what the first one said.
  [Let Landfall fix it](https://kyroco.github.io/landfall/breaks.html#let-landfall-fix-it).
- A broken test now stays on the list, with its claim, after its fix lands, and
  comes off once Landfall has run it and it passes. It used to come off as soon
  as the fix landed, so everyone was told it was fixed even when it wasn't. If it
  still fails, it keeps its number and anyone can claim it. If Landfall can't run
  the test, it still comes off when the fix lands.
  [What Landfall does](https://kyroco.github.io/landfall/breaks.html#what-landfall-does).
- The test run after a fix no longer waits for a new folder to be built from the
  beginning. Landfall throws away each folder its fixing agent worked in, and it
  now starts building another as soon as the agent takes one. While the agent
  works, Landfall keeps one more folder on the disk than before.
- You can set how often the server checks GitHub for new work:
  `landfall-server start --check-github-every 30s`. It takes a time from 2
  seconds to 1 minute, and a server started with `--stay-up` keeps it.
  [Options for start](https://kyroco.github.io/landfall/server.html#options-for-start).
- A server that is given no time now checks every 10 seconds, where it used to
  check every 2, so an agent waits a few seconds longer for its answer. To keep
  the old time, start the server with `--check-github-every 2s`.
- The agent that fixes a break no longer loses its fix for want of `git add`.
  Landfall left it out of the commands it said the agent may run, so the agent
  often made a fix and could not commit it, and Landfall threw it away.
- `landfall-server watch` names the tests that have no result, and says why.
  Tests that can't run on the server's computer, such as those that need a
  database, have a quiet list of their own and no longer count in a test run.
  Tests that Landfall couldn't tell you about are listed in yellow and run again
  next time. To give the reason a test can't run, have your `run` command print
  `landfall: cannot run here: needs a database`, with your own reason, before it
  ends with exit code 77.
  [Tests with no result](https://kyroco.github.io/landfall/monitoring.html#tests-with-no-result).

## 1.2.1 (December 29, 2026)

- `landfall-server watch` names every test that fails, each on a line of its
  own: red when it is on the list of broken tests, with who is fixing it, and
  yellow when it isn't, such as one that failed before Landfall first ran it.
  The row that counts them is now called "Failing tests" in place of "Reds".
  [What the colors mean](https://kyroco.github.io/landfall/monitoring.html#failing-tests).
- Homebrew installs Landfall, on a Mac and on Linux:
  `brew install kyroco/tap/landfall`. If the curl line installed your copy,
  Homebrew takes its place, or shows the line that removes it. The curl line
  still works without Homebrew.
  [Install](https://kyroco.github.io/landfall/install.html).
- To update, run `brew upgrade landfall`, or the curl line again, and nothing
  else. Each running server sees the new version, finishes the work it has in
  hand, for 10 minutes at most, and goes on as the new version with its own
  options. Servers on 1.2.0 or older need one last restart by hand to get there.
- `landfall-server start --stay-up` works on Linux, as a systemd service of
  your own, and `landfall-server stop` ends it. There is no service file to
  write any more, and one you wrote keeps working.
  [Run it on Linux](https://kyroco.github.io/landfall/linux.html).

## 1.2.0 (December 29, 2026)

- An agent's tests can no longer change the commits, the setup command or the
  list of passed tests that Landfall keeps for the agents, and four more files
  that hold sign-ins are hidden from them, Claude Code's own among them. After
  you update, the server asks a setup agent once more, since the setup command
  is now kept in a new place.
  [What the sandbox does](https://kyroco.github.io/landfall/security.html#what-the-sandbox-does).
- `landfall-server watch` shows in the terminal what the server is doing, and
  updates every second: the work it is landing, the merge agents, the test
  runners, the fixing agent and its helpers, each with its latest step, the
  landings that wait for tests, the broken tests, and what was done in the
  last 30 minutes. `--last 2h` looks further back. It runs on the computer the
  server is on, over SSH too, and opens no port. Restart the server after you
  update, since an older one doesn't answer.
  [How to use it](https://kyroco.github.io/landfall/monitoring.html).

## 1.1.1 (December 28, 2026)

- The note on a checked landing now begins "Checked by Landfall after
  <branch> landed." in place of "Checked by Landfall's check agent after
  <branch> landed.", since no agent checks a landing any more. A tool that
  reads these notes must accept the new first line, and should still accept
  the old one, which older landings keep. Masthead 2.0.12 and older do not
  read the new line.
- Landfall's documentation is now a site, at
  [kyroco.github.io/landfall](https://kyroco.github.io/landfall/), with a menu
  and search, and a page for each step of the setup on Linux and on a Mac. The
  README is shorter and points to it, and the old guide, `docs/using-landfall.md`,
  now links to the page each of its sections moved to.
- On Linux, a file or folder an agent makes in its folder is always itself.
  Before, one could stand for a file that git had just replaced in the
  checkout: git then failed with "Not a directory", and a new file could read
  back, or write into, that other file.
- A landing commit's title is now the agent's branch and what its work did,
  such as `land-144: a check keeps a name as it saw it`, in place of "Land"
  and a 64 character hash. Landfall takes the longest subject of the agent's
  own commits and cuts it at a word when it is too long for GitHub's list.
  The other subjects follow in the body, and the commit it landed moves to
  the last line, as `Landfall-Work: <commit>`. Work a merge agent combined
  names each agent.
- When you start the server in a terminal, it now says once if work lands on
  your default branch because the repository has no `landing` branch, and
  once if `landfall.toml` names nothing to run after a landing, so nothing is
  tested. Each says what to do about it, and `--branch` stops the first. The
  README's setup now asks you to choose where work lands, and shows how to
  name your tests.
- Landfall's Claude agents now run only what each one needs, and Claude Code
  refuses them everything else (ADR-0071). The agent that combines clashing
  work can change files in its own folder, look at git history, take files
  away or rename them with git, and run the tests and checks that
  `landfall.toml` names on the shared branch. It no longer runs the setup line.
  The agent that fixes a break can also commit. The agent that learns how the
  repository is built can only read and find programs, and no longer builds to
  try its line. Before, each could run any command but `git push`. Where the
  machine has it, Claude Code's sandbox also keeps their commands inside the
  agent's folder, off the network and away from the places that hold keys. On
  Linux that needs `bubblewrap` and `socat`, and the server's log says when
  the sandbox can't start. There the merge and fixing agents run no tests or
  checks by default, and `landfall-server start
  --agents-run-tests-without-sandbox` lets them. Landfall's own git in an
  agent's folder no longer reads settings from wherever the folder's `.git`
  file points, and a built copy that an agent used is taken away afterward, so
  the next run builds another. The README has a new section on what the agents
  can run.
- Landfall no longer tries to tell an agent that a later agent's work clashed
  with its landed work. That message was kept but never reached the agent, so
  it is removed (ADR-0069). The agent whose hand-in clashed is still told the
  files and whom it met. A news file kept by an earlier server still opens.
- When the helper's note of the folder it gave is missing or cut short, as a
  crash while it was written leaves it, `landfall start` and `landfall stop`
  now find the folder and where its work started, and keep your commits that
  are not handed in. Before, they took that for no folder and deleted those
  commits with the folder. The helper also writes its notes whole now.
- On Linux, a file a check only looked at, such as with `test -f`, and that
  is deleted or changed while the check runs, is now kept as the check saw
  it. Before, the pass was kept under the file as it was after the check, so
  a later `landfall check` could answer "passed, already known" for files the
  check would have failed on.
- On Linux, when `landfall.toml` is edited while a check runs, the check's
  pass is now kept under the file as it was when the check started. Before,
  it was kept under the edited file, so the next `landfall check` answered
  "passed, already known" for a command that had never run.
- On Linux, `landfall check` now answers when a check leaves a program
  running, such as `my-server & npm test`. That program is stopped when the
  check's command ends. Before, the check never answered, and `start`, `done`
  and `stop` waited behind it.
- On Linux, `landfall start` after the helper was stopped with no word, as at
  a restart, now gives back the folder with its commits when the folder's
  path holds a space or goes through a link. Before, it deleted the commits
  not handed in, then failed. A folder the helper cannot read is no longer
  taken to hold nothing, so `start` and `stop` refuse and keep it.
- On Linux, `origin` in an agent's folder is now the repository's own remote,
  as on a Mac. Before, it was the helper's private copy, so a push to
  `origin` in the folder said it worked and reached nothing, and a fetch of
  another branch failed.
- `landfall check`, `red`, `claim` and `release` now read their name when it
  comes after `--socket`, as in `landfall check --socket <path> lint`. Before,
  `check` ran every check and the others were refused as if no name was given.

- On a Mac, `landfall start` and the `start_work` tool now say that Landfall
  runs no checks on that machine and that you run your own tests. Before,
  `start` said "The repository lists no checks." even when `landfall.toml`
  lists some.
- `landfall wait` now tells you of a landing that changes a file your checks
  read when the file's name holds an accent, a quote or a backslash, such as
  `café.ex`. Before, such a landing was never told.
- On Linux, `landfall stop` now leaves nothing of the helper's kept results
  behind. Before, it left the results file's `-wal` and `-shm` files in the
  folders folder after a session that ran a check, and one of them could hold
  the end of what a check printed.
- Two agents that each add a line to the changelog no longer clash, when the
  repository's `.gitattributes` on the shared branch says
  `CHANGELOG.md merge=union`: both lines land with no merge agent. Before,
  the server read that line from whatever branch your clone was on when the
  server first started. **How a landing works** in the guide says more.
- When a test or check fails and then passes when run again, or a group of
  tests fails together and passes once split, the server's log now names it as
  unreliable, or says how many tests the group held. What it printed the first
  time, and the group's tests, are kept in `.git/landfall/merge.unreliable.txt`
  on the server's machine. Before, nothing said which test it was. The note on
  the landing still says it failed and then passed, and no red is opened.
- When `landfall.toml` runs checks after each landing but does not set
  `helpers`, `landfall-server start` now says once, where you typed it, that
  Landfall can fix what breaks and how to turn that on. `--stay-up` says it
  too, before the server goes to the background. The commented example in
  `landfall-server init` now says `helpers = 3`, as the README does.
- Work a merge agent took is no longer lost when the agent hands in its next
  change. If the merge agent cannot land it, `landfall state` now says so and
  why, and the work stays on the agent's branch. A server restarted during
  the merge, or started in another clone, lands it too. Work handed in while
  a merge agent still lands the earlier work is told at once that it is
  waiting, instead of `done` waiting 2 minutes for no answer. Update Landfall
  wherever agents run along with the server: a helper older than this one
  cannot read every answer this server writes.

- A server that is stopped while a merge agent works no longer leaves a full
  copy of the repository in the temporary folder for good. The next server
  ends that merge agent and every command it started, and takes the copy
  away.
- A server started in another clone of a repository no longer lands work
  that an earlier server already answered, such as a hand-in told it clashed,
  and no longer wipes the notes the earlier server wrote on its landings. It
  reads the answers, notes, open reds and kept check results already on the
  remote before it writes its own, so a new server neither erases the reds
  and results another left there nor gives a new red a number already used.
- A branch named inside one that was deleted, such as `claude/login/tests`
  after `claude/login`, now gets its answer. Before, its work landed but the
  agent was never told, and the server took the same hand-in up again every
  two seconds.
- When the command that makes a folder ready fails, what it printed is no
  longer written onto the remote, in the note on a landing or in the red.
  The remote is told only which command failed and how it ended. The last
  lines it printed stay in the server's log on your computer.
- `landfall done`, `start` and `stop` no longer delete files that are not
  committed in the agent's folder. They refuse, name the files and the
  folder, and say to commit them or delete them first.
- `landfall done`, `red`, `claim` and `release` no longer replace what the
  agent's branch on the remote held. They keep Landfall's own earlier
  commits there, and refuse, with a way out, when the branch holds commits
  Landfall did not make.
- After a clash, `landfall start` says how to drop the commits that were not
  landed, so the next start gives a folder with the newest shared branch.
- `landfall state` no longer says that no other agent has open work, which
  it cannot know.
- A password or token in the remote's address is no longer printed when the
  remote cannot be reached.
- On Linux, `landfall stop` now takes away the agent's folder and its
  checkout, as it says.
- A server started with `--stay-up` whose clone is still in its place, but
  cannot be opened for now (a bad line in `.git/config`, a `.git` folder it
  may not read), keeps its setup and says what git found wrong, and starts
  again once that is fixed. Only a clone that is gone takes its setup away.
- Two clones of different repositories in folders of the same name, such as
  `client-a/app` and `client-b/app`, each keep their own `--stay-up` setup,
  and `landfall-server stop` in one no longer stops the other.
- A `--stay-up` setup left from before 1.0.2 for a second clone of a
  repository that another clone already serves takes itself away, tells you
  once in a notice on the Mac, and stops, rather than failing every ten
  seconds.
- Clones that reach one repository through a nickname for the host in your
  SSH settings, such as `git@github-work:owner/repo.git`, count as the same
  repository, so only one server runs for it.
- The command given to stop the first server quotes a clone path that holds
  a space, so it works as typed.
- Both programs take `--flag=value` as well as `--flag value`, and refuse a
  flag they do not know, or one left without its value, instead of passing
  it over.
- A remote that takes the connection and then says nothing no longer holds
  `landfall-server start` or the agent's helper for good: each look at it
  ends after 10 seconds, and each fetch or push after 2 minutes with no
  progress.
- A setup line that leaves a program running, such as a build server, no
  longer stops every check after a landing. Before, the server waited for
  that program to end. A setup may leave nothing running, so the server now
  ends whatever the setup left once the setup ends. When the server stops,
  however it stops, a setup that is still running ends too.
- A setup past the time limit is now stopped along with everything it
  started. Before, only its shell was stopped.
- A server that starts again where `claude` is missing or not signed in now
  notes each landing whose check the stopped server cut off as not checked,
  and why. It also ends what the stopped server left running. Before, the
  landing's note said "has not finished" until a later start with a working
  Claude.

## 1.0.3 (December 28, 2026)

- The one server for a repository now counts every clone of it on the
  computer, not just one clone and its worktrees. Two clones whose remote
  names the same repository, such as `git@github.com:owner/repo.git` and
  `https://github.com/owner/repo`, can no longer each run a server.
- A server started with `--stay-up` whose clone was moved or deleted no
  longer fails and starts again every ten seconds for good. It takes its own
  setup away, removes the empty folders made for its log, tells you once in
  a notice on the Mac, and stops. It also no longer serves some other
  repository it found in a folder above the old clone.

## 1.0.2 (December 28, 2026)

- Only one Landfall server runs for a repository, counting the clone and all
  its worktrees. Starting a second one stops at once and gives the command
  that stops the first. Until now a server started from a worktree ran
  alongside the clone's own.
- Running `landfall-server start --stay-up` while that repository's
  background server runs no longer replaces it. Run `landfall-server stop`
  first, then start it again.

## 1.0.1 (December 26, 2026)

- Landfall tells Claude Code its real version number. Until now it said 0.1.0
  when an agent used Landfall's tools through `landfall mcp`.
- The packages that Landfall is built from are ready to be published on
  crates.io. Nothing else changed in how Landfall works.

## 1.0.0 (December 26, 2026)

This is the first full release. It is the same program as 1.0.0-rc7, and these
are the changes since 0.3.14, by the release candidate that brought them.

### 1.0.0-rc7

- Merge agents can do their job in a repository whose code has to be built.
  Landfall now builds the folder before it merges the conflicting work in, and
  keeps its built folders in `~/.landfall/copies` instead of inside `.git`,
  where Claude Code lets no agent change a file.
- The agent that fixes broken tests works in those same folders, so it can
  change files too.
- The README was rewritten, and SQLite and serde were brought up to date.

### 1.0.0-rc6

- What the server runs may open up to 10,240 files at once. macOS allows a
  program in the background only 256, which is too few for some type checkers.
- What a failing test or check printed is kept in the clone, in
  `.git/landfall/merge.failing.txt`.
- A test that never passed no longer holds up the search for a new break.

### 1.0.0-rc5

- Landfall can fix what a landing broke. With `helpers` set in `landfall.toml`,
  a Claude agent takes on each break that nobody has claimed. It is off until
  you ask for it.

### 1.0.0-rc4

- After a landing, the server runs the tests you name in `[after_landing]`
  itself, on several runners at once, and finds the landing that broke a test.
  Before, a Claude agent chose and ran them.
- Landfall no longer starts a database for the tests.
- Before you update from an older version, stop the server with that version,
  since only it can take down a database it started.

### 1.0.0-rc3

- When someone else pushes to the shared branch at the same moment, Landfall
  lands the work again on top of that push. Before, the server could get stuck.

### 1.0.0-rc2

- A test that fails is run again before anyone is told, and a test that was
  already failing is not blamed on a new landing. A break is closed when its
  test passes.

### 1.0.0-rc1

- A server that was stopped in the middle of a write no longer leaves lock files
  that refuse every landing after it.
- The notice that a newer Landfall is out understands release candidates.

## 0.3.14 and older

What changed in these versions is in the
[history of the repository](https://github.com/kyroco/landfall/commits/v0.3.14).
