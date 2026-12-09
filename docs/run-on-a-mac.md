# Run the Landfall server on a Mac, reachable by cloud agents

One line, in Terminal on an always-on Mac (Apple silicon) with Homebrew,
makes it serve one GitHub repository to agents in cloud containers at one
HTTPS address, through a Cloudflare Tunnel. For Masthead:

    curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh -s -- setup kyroco/masthead --branch landing --address landfall.kyroco.ai

`--address` is a host name in a domain your Cloudflare account holds.
`--branch` is the branch agents land on (GitHub's default branch when left
out).

## What only you do

Setup stops at each of these, says what to do, and goes on when it is done:

1. **Sign in to GitHub**, if gh is not signed in yet: gh shows a code and opens
   your browser. Landfall copies each landing to GitHub with this sign-in, so
   you make no key by hand. Your account must be able to push to the
   repository.
2. **Sign in to Cloudflare**, the first time: your browser opens; pick the
   domain the address belongs to.
3. **Paste the server's token into the cloud environment, once.** Every
   agent sends the same token with a name of its own. In Claude, open Project
   settings, then Cloud environment, then the gear beside the environment
   your agents use. Paste the line `LANDFALL_TOKEN=...` that is on your
   clipboard under Environment variables, add the address under Network
   access to Allowed domains, and save. The token is never shown on screen.

## What setup does

- Installs `gh` and `cloudflared` with Homebrew when missing.
- Keeps Landfall's own copy of the repository in `~/landfall/<name>.git`,
  with the branch at GitHub's commit.
- Starts the server now and at each login (launch agent `landfall.<name>`,
  log in `~/Library/Logs/landfall-<name>.log`), copying each landing to
  GitHub.
- Makes the tunnel `landfall-<name>`, points the address at it, and starts it
  now and at each login (launch agent `landfall.<name>.tunnel`).
- Makes the server's one token when it has none, and puts it on the
  clipboard for you.
- Checks its own work: the server refuses a request with no token on the Mac
  and at the address. It ends by printing the command an agent's machine runs
  to connect.

## Running it again

Run the same line again to update Landfall, or after anything went wrong. It
changes nothing that is already right: the server keeps its token, and it signs
in or makes the tunnel only when needed. When GitHub's branch moved, even by
a force push, and nothing landed through Landfall since GitHub last held its
branch, it brings Landfall's copy level with it. When Landfall holds landings
GitHub does not have yet and GitHub holds nothing more, it leaves them, and
the server copies them to GitHub. If you stop setup while it waits for the
paste, the next run makes the token again.

A new address can take a few minutes to answer. If setup says the server
answers on the Mac but not yet at the address, wait and run the line again.

## The server's token

To shut out every holder of the token at once, make a new one, then paste it
in the cloud environment in place of the old:

    landfall-server new-token --repo ~/landfall/masthead.git

Give the token only to agents you trust: a holder is trusted to report check
results, which every agent shares, and to give its own name.

## Stopping and starting it

    landfall-server stop
    landfall-server start

`stop` takes the tunnel down, then the server, and keeps both off when you
log in. `start` turns both on again, starts them at each login, and says
whether the address answers. Name the repository, such as
`landfall-server stop masthead`, only if the Mac serves more than one.

## Known limits

- After a hotfix, Masthead's batch go merges `main` into `landing` on GitHub.
  That is a push to GitHub that Landfall does not hold, so the copy to GitHub
  stops, and `landfall state` says GitHub holds commits Landfall does not.
  If nothing landed through Landfall since GitHub last held every landing,
  running the line again brings Landfall level with GitHub. If something did,
  Landfall and GitHub each hold commits the other lacks: setup says so, leaves
  both as they are, and keeps the server running, but nothing more reaches
  GitHub, and setup cannot join the two yet.
- The server listens at 127.0.0.1:7777. To serve a second repository on the
  same Mac, give its line `--listen 127.0.0.1:7778`; setup says so when the
  address is taken.
- If the Mac restarts and nobody logs in, neither the server nor the tunnel
  runs. A Mac with FileVault asks for your password at startup, and that logs
  you in. For a planned restart with nobody there, `sudo fdesetup authrestart`
  unlocks it once.
