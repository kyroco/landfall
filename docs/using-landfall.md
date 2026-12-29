# Using Landfall

The README gets you from nothing to a first landing. This page has the rest.

## How a landing works

1. An agent runs `landfall start` and gets a folder holding the newest
   commit of the shared branch.
2. It changes files there and commits with git, and runs the tests its
   change can affect. On Linux, `landfall check` runs the listed checks as it
   goes, and a check that already passed on exactly the same files is
   answered from the kept results and not run again. A program a check
   leaves running, such as a server started with `&`, is stopped when the
   check's command ends (ADR-0068). On a Mac it runs nothing, and the agent
   runs its own tests (ADR-0038).
3. It runs `landfall done`. The helper runs no check: it pushes the work
   once to the agent's own branch with one extra commit on top, the hand-in,
   which carries the results of the checks the agent ran. Whether to run
   them first is the agent's own rule (ADR-0030).
4. The server sees the new hand-in within about 2 seconds, merges the work
   onto the newest shared branch, moves the shared branch and pushes it, with
   its answer, back to the repository. It looks up and runs no check to land
   work. When several hand-ins arrive together, each lands on top of the
   others. The landing's title is the agent's branch and the longest subject
   of its own commits, cut at a word when it is too long for GitHub's list.
   The other subjects follow in the body, and the commit it landed is named
   on the last line, as `Landfall-Work: <commit>`.
5. When git cannot merge the work as text, the server starts one merge
   agent, `claude` on Haiku at high effort, in a folder of its own on your
   Mac. It combines the two sides, runs only the tests around the clash, and
   the server lands the result. Work that clashes in the same files while
   that agent works is given to the same agent, so one agent combines it all
   and each piece of work lands. If the agent fails twice, the answer is "not
   landed, needs a person", with the reason.
6. The helper reads the answer and tells the agent: landed, with the commit,
   or a clash, with the files, when no merge agent can start. When a merge
   agent takes the work, the helper says so and the agent is finished;
   `landfall state` later says whether it landed. When no answer comes
   within 2 minutes, the helper says so, and the agent's next `landfall
   state`, `wait` or `stop` reads the answer once it comes.
7. The server's runners then clear the landing. Nobody waits for them. They
   run what the repository names in `landfall.toml` (**What runs after a
   landing**, below), on the newest landing, for every landing that waits at
   once. The record becomes a note on each landing commit, on
   `refs/notes/landfall`. Read it with
   `git fetch origin refs/notes/landfall:refs/notes/landfall` and
   `git log --notes=landfall`. A test that fails runs once more alone. If it
   fails again, it runs on the landings since it last passed, and the one
   that broke it is named in a red on the shared branch, with what the test
   printed (ADR-0055).

   Every landing ends with a note, so read its first line, not only whether
   one is there (ADR-0047):

   - `Checked by Landfall after <branch> landed.`: the runners
     ran. The note says how many tests and checks passed, and names each
     other one: `(failed)` for one this landing broke,
     `(failing before this landing)`, or
     `(failed, then passed when run again)`. It also says how many could not
     run on this machine, and which gave no answer. A landing checked by
     Landfall 1.0.3 or earlier has a note that begins
     `Checked by Landfall's check agent after <branch> landed.` instead, and
     means the same, so a script that reads notes should accept both.
   - `Landfall's check of this landing has not finished.`: it waits for the
     run going now, or is in it. If the server stops now, it is checked when
     the server starts, at most twice.
   - `Not checked by Landfall after <branch> landed: ` and the reason, such
     as a `landfall.toml` that names nothing to run or cannot be read.

The merge agent needs `claude` installed and signed in on the Mac that runs
the server. If it is not, `landfall-server start` says so in one sentence, and
a clash goes back to its agent, and nothing runs after a landing, since an
agent also learns how the repository is built. The merge agent, the setup
line, what `[after_landing]` names and, with `helpers` set, the supervising
agent and its helpers are all that runs code from the repository. The shared branch may hold work that fails
a check for a while; the full checks run before `main` moves, the
repository's own way (ADR-0029).

Agents that each add a line to the same file, such as a changelog, clash
there every time, and each clash costs a merge agent. Git's own answer is one
line in the repository's `.gitattributes` on the shared branch:

    CHANGELOG.md merge=union

Landfall's merge honors it: both lines land with no merge agent, in the order
the work landed. Two lines that say something similar are both kept, so read
the file before a release. A clash in any other file still goes to a merge
agent. Landfall's own repository does this.

## When the shared branch is red

A check that fails on the shared branch is a red. Anyone who finds one
reports it, and the server announces it to every listener through the
repository, with no live feed (ADR-0031). Each team's own harness listens and
decides who fixes it. With `helpers` set (below), Landfall starts an agent on
the reds nobody has claimed.

- An agent that ran `landfall check <name>` and saw it fail on the shared
  branch's files runs `landfall red <name>`. The helper reports what that
  check printed and the shared commit the folder came from, and gives the
  red's number. It is refused while the agent's last hand-in has no answer.
  On a Mac, where the agent runs its own tests, `landfall red <name>` reports
  the test it ran and saw fail, with nothing printed (ADR-0038).
- Anyone who can push a branch can report one with git: a commit on top of
  any commit, whose subject is `landfall: red` and whose body, after one
  blank line, is `{"check": name, "printed": text, "landings": [commit ids]}`,
  pushed to a branch of their own. The answer comes on
  `refs/landfall/answers/<branch>`. A report that names no landing is
  refused.
- Landfall itself reports each test a landing broke, once it has run the
  test again (ADR-0053).
- A report of a check that already has an open red gives that red, and
  opens no new one. The red takes the new landing and what the check
  printed this time, so it says where the check fails now (ADR-0048).
- The server writes every red to `refs/landfall/reds`, one file,
  `reds.json`, listing each red's number, check, what it printed, its landings,
  when it was reported, who holds it, the landing that fixed it, and who
  closed it as false and why.
  `landfall wait` tells each red the helper has not told yet, with who holds
  it, even with no open work, and tells it again when someone claims it and
  when it is fixed. `landfall state` shows every red: open ones as unclaimed
  or held, with how long they have been open, and fixed ones with their
  landing commit.
- A red that was never a real failure is closed as false, by anyone who can
  push a branch, with one sentence saying why: a commit on their own branch
  whose subject is `landfall: close` and whose body, after one blank line, is
  `{"red": number, "why": text}`. The answer comes on
  `refs/landfall/answers/<branch>`. A closed red is open no more, nobody
  holds it, and a claim on it is told who closed it and why. The same check
  failing again opens a new red (ADR-0049).
- A listener that will fix a red claims it first with `landfall claim <red>`.
  The first claim to reach the server wins; a later one is told who holds it,
  or, when the red is already fixed, the landing that fixed it (ADR-0033).
  The holder hands its fix in with `landfall done`, and when that lands the
  red is fixed. A red the runners
  opened is fixed too, claimed or not, once its test passes on a later
  landing (ADR-0055). Anyone can claim with git too: a commit whose subject is
  `landfall: claim` and whose body is `{"red": number}`, pushed to a branch
  of their own. A report of a check whose red is fixed opens a new red.
- A claim has no timer. When a worker ends without fixing the red it holds,
  whatever started it runs `landfall release <branch>` with the worker's
  branch. Every red that branch holds and that is not fixed is open and
  unclaimed again, every listener is told, and the next claim wins. When the
  worker handed in a fix that has no answer yet, its claims stay with that
  fix: the release lets none of them go, says which reds stay with the fix,
  and no one else can claim them. When the fix lands, those reds are fixed;
  if it does not land, they stay held until a later release. With git:
  a commit whose subject is `landfall: release` and whose body is
  `{"holder": branch}`.

## Listing your checks

Checks live in `landfall.toml` at the top of the repository, on the shared
branch. To write one with every setting explained, run this in a clone:

    landfall-server init

Then fill in your checks, each a name and the command that runs it with `sh`
at the top of the repository, and commit the file on the shared branch:

    [checks]
    test = "cargo test"
    lint = "cargo clippy -- -D warnings"

Instead of listing each check, a `[checks_from]` table can name a command
that prints the check names and a command that runs one. With no
`landfall.toml`, work lands with no checks.

## What runs after a landing

The server runs what the `[after_landing]` table of `landfall.toml` names, on
its own machine, from the landing itself:

    [after_landing]
    list = "sh scripts/tests-in-doubt.sh \"$1\""
    run = "sh scripts/run-tests.sh \"$@\""
    runners = 2
    together = 50

    [after_landing.checks]
    types = "cargo check --workspace"

- `list` prints test names, one a line. With `$1` empty it prints every test
  the server may run. Otherwise `$1` is the commit of the last run, and it
  prints those that may have changed since. When it fails, that is a red, and
  the checks still run.
- `run` gets test names as `$1` and on, and passes when all of them pass. When
  they cannot run on this machine, such as tests that need a database, it
  ends with exit code 77, and the server counts them as neither passed nor
  failed. When some fail and others cannot run, either answer will do: the
  server splits the group until it knows each by name.
- `runners` is how many work at once, each in a built folder of its own (2).
- `together` is how many tests one command is given (50).
- `helpers` turns on fixing (ADR-0056). When a check ends and there are open
  reds nobody holds whose test the runners saw fail, the server claims them as `Landfall's supervising agent`
  and starts one Claude agent on them. It may start up to `helpers` helpers,
  which decide among themselves who takes what, and 0 means it works alone.
  The server lands its commits, and a red ends only when its test passes. It
  tries a break at most twice, then leaves it to you. To fix a red yourself,
  claim it: the agent takes none that is held. Leave `helpers` out, and
  Landfall fixes nothing. 1.0.0-rc4 and older check nothing in a repository
  that sets it.
- `[after_landing.checks]` names commands that are run whole at every run.

What each failing test or check printed is in `landfall/merge.failing.txt` in
the clone's git folder, and the log names the file. That is where to look when
one fails that opened no red, because it already failed when Landfall first ran
it. A test or check that fails and then passes when run again opens no red
either, and neither does a group of tests that fails together and passes once
split. The log names each such test or check as unreliable, or says how many
tests the group held, and `landfall/merge.unreliable.txt` beside it keeps the
group's tests and what each printed the first time. The next run that finds
one unreliable replaces that file, and the file says which landing and what
time its run was. Both files stay on the server's machine, since what a test
prints can hold what is in your files. What the server runs may have 10,240 files open at once, or as many as the
machine allows.

A test that runs past the server's `--agent-limit` (10 minutes unless you set
it) is stopped, and counts as failed. The server starts no database and no other service, and the environment is
the one its setup line left. Update Landfall wherever agents run `landfall
check` before you add this table: 1.0.0-rc3 and older refuse a file that has it. Leave out `list` and `run` to run only checks.

## The server

    landfall-server start [--stay-up] [--remote <name>] [--branch <name>] [--ssh-key <file>] [--agents-run-tests-without-sandbox]

- Run it in a clone of the repository. It talks to the clone's remote
  `origin`, or the one `--remote` names.
- The shared branch is `landing` when the remote has it, or else the
  remote's default branch. `--branch` names another.
- When it starts in a terminal, it says once if work lands on the default
  branch and no `--branch` was given, and once if `landfall.toml` on the
  shared branch names nothing to run after a landing, so nothing is tested.
  Each sentence says what to do about it. A start at login says neither.
- It signs in the way git on the machine already does (its credential
  helper or SSH key), so that sign-in must be able to push to the shared
  branch.
- `--ssh-key <file>` gives it a sign-in of its own: it then fetches and
  pushes with that SSH key and no other. Make the key, let it write to the
  repository (on GitHub, a deploy key with write access), and the host can
  then refuse every other push to the shared branch, so work reaches it only
  through a hand-in ([Giving the server its own key](#giving-the-server-its-own-key)
  has the steps). If the remote refuses the server's push, nothing lands,
  and the agent and the log say so.
- It keeps its own copy of the repository and its data in `.git/landfall`
  inside the clone, so your own branches and files are never moved.
- It keeps the built folders its agents and runners work in under
  `~/.landfall/copies`, in a folder named after your clone. They can take
  gigabytes, so if you move or delete the clone, delete that folder too.
- It writes only to the shared branch, to `refs/landfall/` and to
  `refs/notes/landfall` on the remote: `refs/landfall/answers/<branch>` for
  each answer, `refs/landfall/results` for the kept results,
  `refs/landfall/reds` for the reds and `refs/notes/landfall` for the note on
  each landing. A push to those refs starts no GitHub workflow.
- `--stay-up` (Mac only) starts it in the background now and again after each
  restart, and writes what it says to `.git/landfall/server.log`.
  `landfall-server stop`, in the same clone, stops it for good. If the clone
  is moved or deleted, the server takes its own setup away, tells you once in
  a notice on the Mac, and stops; run `start --stay-up` again in the clone's
  new place.
- On Linux, run `landfall-server start` as a systemd user service, with the
  file the README gives under
  [keeping the server running on Linux](https://github.com/kyroco/landfall#keeping-the-server-running-on-linux).
  What the server says goes to the journal, not to `.git/landfall/server.log`.
  The service runs with no login session, so the `ssh-agent` and keyring of
  your login are not there for it: sign in with a key that has no
  passphrase, best given with `--ssh-key`.
  `landfall-server stop` does not stop a service, so use `systemctl --user
  stop`, which also ends the merge agents and checks the server started.
  Give each repository a service of its own, with its own file name and
  `WorkingDirectory`. Instead of `WorkingDirectory`, `ExecStart` can give
  `--repo <clone>`. If the clone moves, change the file to match, then run
  `systemctl --user daemon-reload` and restart the service.
- Only one server runs for a repository on a computer, counting every clone
  of it and their worktrees. Clones whose remote names the same repository
  count as one, however the address is spelled, such as
  `git@github.com:owner/repo.git` and `https://github.com/owner/repo`, or a
  nickname for the host in your SSH settings, such as `git@github-work:owner/repo.git`.
  Starting a second one stops at once and gives the command that
  stops the first: `landfall-server stop --repo <clone>` for one started with
  `--stay-up`, or else Ctrl-C in its terminal, the service manager that
  started it, or, when nothing starts it again, `kill` and its process
  number. Stop it, then start the new one.
- Where Claude Code's sandbox can't run, such as on Ubuntu 24.04 without
  bubblewrap's AppArmor profile, the merge and fixing agents run no tests or
  checks by default. Landfall still runs them after each landing, and the
  server says so once when it starts. `--agents-run-tests-without-sandbox`
  lets the agents run them anyway, and a test an agent changed can then do
  anything you can do. On a Mac, or wherever the sandbox runs, the flag
  changes nothing. `--stay-up` keeps it. [What Landfall's agents can
  run](../README.md#what-landfalls-agents-can-run) says more.
- It starts nothing for the repository's tests, such as a database
  (ADR-0055). An older Landfall did: stop the server with
  `landfall-server stop` before you update from one, so it takes that down.
- It works on SHA-1 and SHA-256 repositories alike, and needs git.

Anyone who can push a branch to the repository can hand work in, and the
check results an agent reports are trusted.

## Giving the server its own key

You can make Landfall the only way onto the shared branch, so that nobody
pushes to it by accident. To do that, the server needs a key of its own.

1. Make an SSH key on the computer that runs the server.
2. Add the key to your repository with write access. On GitHub this is called
   a deploy key.
3. Start the server with `--ssh-key <file>`, where the file is the key you
   made.
4. Set a rule at your host that only this key may push to the shared branch.
   On GitHub, make a ruleset for the branch that restricts updates, and put
   "Deploy keys" on its bypass list.

GitHub's bypass list lets every deploy key of the repository through, not one
key you name, so don't give any other deploy key write access.

## The agent's side

    landfall helper [--remote <name>] [--branch <name>] [--answer-wait <seconds>] [--folders <folder>] [--socket <path>]
    landfall start | check [<name>] | done | state | wait | red <name> | claim <red> | release <branch> | stop
    landfall mcp

- The helper runs inside a clone of the repository, on the agent's own work
  branch. The branch's name is the agent's name. It needs to push that one
  branch, and nothing else. Every push keeps what the branch held. When the
  branch on the remote holds commits Landfall did not make, `done`, `red`,
  `claim` and `release` refuse rather than push over them, and say how to
  keep them on another branch.
- `start` gives a folder under `~/landfall`, holding the newest shared
  branch. A repository with submodules is refused, since the folder does not
  hold their files (ADR-0004). When the last folder still holds commits not
  handed in, as after a clash, `start` gives that folder back and names the
  shared branch to fetch and the commit to reset it to, which drops them;
  the next `start` then gives the newest shared branch. `check` runs every check, or the one named, and says for each
  whether its result was kept or it ran, then the totals. `done` hands the
  work in once, with the results of the checks you ran, and runs none
  itself. It says when the work is handed in, then gives the one answer:
  landed, with the landing commit, or a clash, with its files. When the
  work clashes as text and a merge agent takes it, `done` says it is taken
  and ends as a success, with nothing more to do. Work handed in while a
  merge agent still lands the branch's earlier work is told it is waiting,
  and lands next. It waits up to 2 minutes
  for an answer; when none comes, it says so, and the work stays safe on the
  branch. `state` says where the shared branch is, what landed since the
  work started, whether a hand-in is in flight, what became of each hand-in
  the server took to land later (landed, not landed and why, or still with
  the server), and every red. A restarted helper or server still finds that
  work.
  `wait` waits up to 30 seconds for a landing that changed a file one of the
  agent's checks read, or a red, a claim or a fix not told yet, and answers
  at once after the agent's own landing. `red` reports a check that failed here as a
  red on the shared branch. `claim` claims a red by its number, so the agent
  is the one to fix it. `release` lets go of every red a branch holds, for
  whatever started that branch's worker once it ends.
- `stop`, when the session ends, takes away the folder, the helper's copy of
  the repository, its notes and its socket, and ends the helper. It refuses,
  keeping everything, while the folder holds commits not handed in or a
  program sits inside it.
- A folder is taken away when work lands on a Mac, when work starts again
  and when the helper stops. So `done`, `start` and `stop` each refuse while
  the folder holds changes that are not committed, new files git does not
  ignore included. The refusal names the files and the folder: commit them,
  or delete them if they are not wanted, then ask again.
- Checks run with the PATH and locale the helper started with, not those of
  the shell that typed the command, so start the helper again after changing
  them. A failed check says the PATH and locale it ran with.
- `landfall mcp` offers the same five as MCP tools: `start_work`,
  `run_check`, `done`, `state` and `wait_for_news`.
- The agent's machine is Linux (x86_64) or a Mac (Apple silicon). On Linux it
  needs git and FUSE (`/dev/fuse`), since the folder is served through it, and
  an agent that does not run as root also needs `fusermount3` (the `fuse3`
  package on Ubuntu and Debian). On a Mac the folder is a plain clone, and
  `check` runs nothing: the agent runs the tests its change can affect itself,
  then `done` (ADR-0038).
- The commands find the helper at `~/.landfall/helper.sock`. To run two
  agents on one machine, give each its own home folder, or its own
  `--socket` and `--folders`.

## Install

The install line downloads both programs for the machine from the newest
release, checks them against the release's `SHA256SUMS`, and puts them in
the first folder on your PATH that already holds `landfall` or
`landfall-server` and that you may write, replacing them there. With none,
it puts them in the first of `/usr/local/bin`, `/opt/homebrew/bin`,
`~/.local/bin` and `~/bin` that is on your PATH and that you may write. When
none is, it puts them in `~/.local/bin` and adds that folder to your PATH in
the files your shell reads when a new terminal starts. It then deletes every
other copy of `landfall` and `landfall-server` on your PATH, and names each
one it deleted, so typing a name runs the new one (ADR-0027). It needs
only `sh` and `curl`. On Linux the programs need glibc 2.35 or newer (Ubuntu
22.04, Debian 12 or newer); on an older machine it says so and installs
nothing. To put the programs elsewhere, set `LANDFALL_INSTALL_DIR`.

Run it again to update. A server or a helper that is already running keeps
the old version until it starts again. For a server started with
`--stay-up`, run `landfall-server stop` and then
`landfall-server start --stay-up` in its clone, with the same flags you first
started it with, since `stop` forgets them; restart one run from a
service manager there, and start each agent's helper again.

## Coming from Landfall 0.1

Landfall 0.1 reached the server through a Cloudflare Tunnel. 0.2 needs none
of it. The first `landfall-server start` after the update stops and removes
the server and tunnel that 0.1's setup started at each login, and says so.
The tunnel and its lock stay listed in your Cloudflare account until you
delete them there, and the network secret you added in Claude's cloud
settings can be deleted.

## Building from source

    cargo test --workspace --locked

builds everything and runs every test. Landfall is built for Linux x86_64
and Mac arm64. The shape of the code is in `docs/architecture.md`, and its
decisions are in `docs/adr`.

[CONTRIBUTING.md](../CONTRIBUTING.md) says how a release is made. The release
workflow builds and tests on both machines and publishes the programs it
tested.
