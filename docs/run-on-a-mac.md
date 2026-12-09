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
3. **Copy a Cloudflare API token, once.** Cloudflare must turn away every
   request without your machine key before it reaches the Mac, and setup
   needs a token to set that up. A token you made before with the three
   boxes setup names works again: copy that one. Otherwise the page opens
   with a token named Landfall and two of the boxes ticked; under Policies,
   in its Account policy, the group Cloudflare One / Zero Trust, tick the
   third, Access: Service Tokens, Edit, choose Continue to summary, create it
   and copy it. It needs no domain rights: setup reads your account from the
   Cloudflare sign-in. Setup reads the token from the clipboard and keeps it
   nowhere.
4. **Paste the machine key into the cloud environment, once.** In Claude,
   open Project settings, then Cloud environment, then the gear beside the
   environment your agents use. In the Edit cloud environment dialog,
   select Network secrets, then Add secret. Leave Secret type as Bearer,
   type the address in Allowed websites, leave Header name as
   `Authorization`, delete the word Bearer from Prefix, paste the key that is
   on your clipboard into Value, and select Add. Setup prints these as
   numbered steps, with the shorter form some team accounts see. The key is never shown on screen. It is the only key: delete
   `LANDFALL_TOKEN` and `LANDFALL_TOKEN_W1` and the like from Environment
   variables if an earlier setup had you add them.

## What setup does

- Installs `gh` and `cloudflared` with Homebrew when missing.
- Keeps Landfall's own copy of the repository in `~/landfall/<name>.git`,
  with the branch at GitHub's commit.
- Starts the server now and at each login (launch agent `landfall.<name>`,
  log in `~/Library/Logs/landfall-<name>.log`), copying each landing to
  GitHub.
- Locks the address at Cloudflare's edge before the tunnel carries anything:
  a Cloudflare Access application lets in only requests with the machine key,
  with no login page, and the tunnel itself passes on only what Access let
  through.
- Makes the tunnel `landfall-<name>`, points the address at it, and starts it
  now and at each login (launch agent `landfall.<name>.tunnel`).
- Deletes the token files Landfall 0.1.3 and before kept, which open nothing
  now: the machine key is the only key.
- Checks its own work: the server refuses a request that names no agent on the Mac,
  Cloudflare turns away a request without the machine key, and one with the
  key reaches Landfall. If Landfall answers without the key, setup stops the
  tunnel and keeps it off. It ends by printing the command an agent's machine runs
  to connect.

## Running it again

Run the same line again to update Landfall, or after anything went wrong. It
changes nothing that is already right: the machine key stays, and it signs
in or makes the tunnel only when needed. When GitHub's branch moved, even by
a force push, and nothing landed through Landfall since GitHub last held its
branch, it brings Landfall's copy level with it. When Landfall holds landings
GitHub does not have yet and GitHub holds nothing more, it leaves them, and
the server copies them to GitHub. If you stop setup while it waits for the
paste, the next run puts the same key on the clipboard again.

A new address can take a few minutes to answer. If setup says the server
answers on the Mac but not yet at the address, wait and run the line again.

## The machine key

Give the key only to agents you trust: a holder is trusted to report check
results, which every agent shares, and to give its own name. The server
listens only on the Mac itself, so the key at Cloudflare is the only way in
from outside.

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
