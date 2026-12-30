# Security

If you have found a way to misuse Landfall, please tell us privately first, so
that we can fix it before other people read about it. You can do that with
GitHub's
[private report form](https://github.com/kyroco/landfall/security/advisories/new).
Please don't open a public issue for it.

It helps to know which version you use (`landfall-server --version`), what
somebody could do with the problem, and how to see it happen. We will answer you
on that report, and we will name you in the release notes when the fix is out,
unless you would rather we didn't.

Fixes go into the newest release, so please check that the problem is still
there in that one.

## What Landfall trusts

Some things that would be a security problem in another program are how Landfall
is meant to work, and you should know about them before you use it.

Anyone who can push a branch to your repository can hand in work, and Landfall
lands it. After a landing, the server runs the tests that `landfall.toml` names,
and the setup line a Claude agent learned from the repository. Those run on the
server's computer, signed in as the person who started the server, and they can
do anything that person can, because tests are code and the work handed in can
change them. So please use Landfall only on a repository where you trust
everyone who can push.

The Claude agents that Landfall starts are held to less. Each one gets a short
list of what it may run, and Claude Code refuses it everything else:

- The agent that learns how the repository is built can read it, look at its
  git history, and list folders and find programs with `ls`, `which` and
  `command -v`. It can't build, run or change anything.
- The agent that combines clashing work can use the file tools in its own
  folder, run `git log`, `git show` and `git status`, take files away or rename
  them with `git rm`, `git mv` and `git clean`, and run the tests and checks
  that `landfall.toml` names on the shared branch, through commands Landfall
  writes in a folder of its own.
- The agent that fixes a break can do the same, and can also run `git add` and
  `git commit -m`, and write the file it shares with its helpers. If you listed
  more commands for it, with `landfall-server start --fixing-agent-may-run` or on
  the screen of `landfall-server config`, it can run those too, each exactly as
  you wrote it and with nothing after it. That list is kept on the server's
  own computer, not in `landfall.toml`, since work handed in can change that
  file. The other agents get none of these.

No agent can run the setup line, and none can push. Git's `--output`,
`--no-index` and `--pathspec-from-file` are refused to them, and `git diff`,
`git blame` and `git commit -F` are not on their lists, since each of these can
read or write a file outside the agent's folder. Claude Code itself still lets
every agent run its own read-only commands, such as `cat`, `grep` and
`git blame`, on files inside its folder, and write what a command prints to a
file there, whatever the lists say. Outside the folder it refuses them.

The tests, and any commands you listed, are where the lists stop helping, because
each runs your repository's code, and an agent can change that code before it
runs it. So, where the machine has it, Claude Code runs
the agents' commands in its sandbox. The sandbox keeps what they write inside
the agent's folder, its git folder and the temporary folder, keeps them off the
network, and hides the places programs keep keys and sign-ins: `~/.ssh`,
`~/.gnupg`, `~/.aws`, `~/.azure`, `~/.kube`, `~/.docker`, `~/.config/gh`,
`~/.config/gcloud`, `~/.config/git/credentials`, `~/.git-credentials`,
`~/.netrc`, `~/.npmrc`, `~/.pypirc`, `~/.cargo/credentials`,
`~/.cargo/credentials.toml` and `~/.claude/.credentials.json`. The agents'
folders share one git store in `.git/landfall`, and the sandbox also keeps their
commands from changing its commits, refs and `HEAD`, which Landfall uses later
outside the sandbox. A commit an agent makes is kept in its folder's own git
folder, and Landfall works out each object's id again when it takes the commit
in. The sandbox does not hide your other files. A test an agent runs can read
them, and what the agent writes in its folder lands on your remote with its
work. A test also sees the server's environment variables, so start the server
without a token that a test should not have. Since the sandbox keeps them off the network, a test that needs
the network fails when an agent runs it, though it still runs after the
landing. A command you listed that needs the network fails too. The rest of what
is said here of a test an agent runs is true of a command you listed. A Mac needs nothing for the sandbox. On Linux it needs `bubblewrap`
and `socat`, and on Ubuntu 24.04 also
[bubblewrap's AppArmor profile](https://code.claude.com/docs/en/sandboxing).

When the sandbox can't run, the server says so once when it starts, and by
default the merge and fixing agents get no tests or checks to run, and the
fixing agent none of the commands you listed, so their lists hold: they combine and fix by reading, and Landfall runs the tests after
the landing. `landfall-server start --agents-run-tests-without-sandbox` gives
all of these back to them on such a machine, and a test an agent changed, or code
it changed that a listed command runs, can then do anything you can do. Where the sandbox runs, the flag changes
nothing. It is a flag on the server's own machine, not a setting in
`landfall.toml`, since work handed in can change that file.

If you find a way for an agent to run something outside its list, or for what
it runs to get past its sandbox, we would like to hear about it.

When a test fails, Landfall puts what the test printed on the remote, so that agents can fix it. MAKE SURE YOUR TESTS DON'T PRINT SECRETS.

When Landfall's fixing agent can't fix a test, Landfall also puts the agent's reason on the remote with it, in at most 1,000 characters. The agent reads your files, and is told to put no secret in its reason, but Landfall can't check that. The reason is never in the server's log.

These are the kinds of problems we would like to hear about:

- Somebody who can't push to the repository gets work landed, or gets a command
  to run on the server's computer.
- A Claude agent that Landfall started runs a command that is not on its list,
  or writes or reaches something its sandbox should stop.
- Work lands that nobody handed in, or work is reported as landed when it isn't
  on the shared branch.
- Landfall writes a password, a token or what is in your files into its log or
  onto the remote, beyond what a failing test printed and what the fixing agent
  gave as its reason, as said above. There is
  one more exception, in the log only: when the command that makes a folder
  ready fails, the server's log on your computer keeps the last lines it
  printed, so that you can see why. Those lines never go onto the remote.
- The install script installs something other than the programs of the release.
