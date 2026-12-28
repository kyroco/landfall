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
lands it. After a landing, the server runs the tests that `landfall.toml` names.
It also starts Claude agents that read the repository and run commands from it.
All of that runs on the server's computer, signed in as the person who started
the server. The agents are told not to push, and `git push` is refused to them,
but this is a precaution and not a wall. So please use Landfall only on a
repository where you trust everyone who can push.

When a test fails, Landfall puts what the test printed on the remote, so that agents can fix it. MAKE SURE YOUR TESTS DON'T PRINT SECRETS.

These are the kinds of problems we would like to hear about:

- Somebody who can't push to the repository gets work landed, or gets a command
  to run on the server's computer.
- Work lands that nobody handed in, or work is reported as landed when it isn't
  on the shared branch.
- Landfall writes a password, a token or what is in your files into its log or
  onto the remote, beyond what a failing test printed, as said above. There is
  one more exception, in the log only: when the command that makes a folder
  ready fails, the server's log on your computer keeps the last lines it
  printed, so that you can see why. Those lines never go onto the remote.
- The install script installs something other than the programs of the release.
