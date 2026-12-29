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
  `command -v`.
- The agent that combines clashing work can use the file tools in its own
  folder, run `git log`, `git show`, `git diff`, `git status` and `git blame`,
  and run the tests and checks that `landfall.toml` names on the shared branch,
  and the setup line, through commands Landfall writes beside its folder.
- The agent that fixes a break can do the same, and can also run `git add` and
  `git commit`.

None of them can push, and git's `--output` and `--no-index` are refused to
them. Where the machine has it, Claude Code's sandbox also keeps what their
commands write inside the agent's folder and the temporary folder, keeps them
off the network, and hides folders that often hold keys, such as `~/.ssh`. The
setup line runs outside the sandbox, since it fetches what the build needs. A
Mac needs nothing for the sandbox. On Linux it needs `bubblewrap` and `socat`,
and on Ubuntu 24.04 bubblewrap's AppArmor profile too. When the sandbox can't
start, the agents keep to their lists, and the server's log says so.

So a commit message that tells an agent to read a key or send a file somewhere
should get nowhere. If you find a way for an agent to run something outside its
list, we would like to hear about it.

When a test fails, Landfall puts what the test printed on the remote, so that agents can fix it. MAKE SURE YOUR TESTS DON'T PRINT SECRETS.

These are the kinds of problems we would like to hear about:

- Somebody who can't push to the repository gets work landed, or gets a command
  to run on the server's computer.
- A Claude agent that Landfall started runs a command that is not on its list,
  or writes or reaches something its sandbox should stop.
- Work lands that nobody handed in, or work is reported as landed when it isn't
  on the shared branch.
- Landfall writes a password, a token or what is in your files into its log or
  onto the remote, beyond what a failing test printed, as said above. There is
  one more exception, in the log only: when the command that makes a folder
  ready fails, the server's log on your computer keeps the last lines it
  printed, so that you can see why. Those lines never go onto the remote.
- The install script installs something other than the programs of the release.
