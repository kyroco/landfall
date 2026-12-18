# ADR-0041: The server can push with an SSH key of its own, and a landing the remote refuses is taken back

## Status

Accepted, December 18, 2026 (LAND-78).

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added; the remote door and the server's command line change.
- **R3 (one way in and out of each body of data)**: conforms. Only the remote door and the server's start reach the remote, and only through git.
- **R4 (the simplest thing that meets the results)**: conforms. One flag, one setting handed to git, and one push that is all or nothing.

## Context

Anyone who can push to the repository can push straight to the shared
branch, and two Korium sessions did, one carrying the change that turned the
next full run red. A host such as GitHub can refuse every push to a branch
except from one sign-in, but the server signs in the way git on the machine
does, so it looks exactly like the owner's agents. Robert agreed that the
hand-in is the only door to the shared branch, and on December 18, 2026 said
"Accept all eleven" to the recommendations, which settled that the sign-in
is an SSH key file and that the server fetches with it too.

## Options Considered

- **Landfall writes the host's rule.** Ties Landfall to one host. Not chosen.
- **Set the key for the whole server process.** The merge and check agents
  would inherit it. Not chosen.
- **Push the shared branch alone before writing the answer.** Costs a second
  push on every landing. Not chosen.
- **Push one ref at a time, as before, and send answers beside a branch the
  remote turned away.** An agent could be told "landed" when nothing landed.
  Not chosen.
- **Hand the key to each git command that reaches the remote, and make every
  push all or nothing.** Chosen.

## Decision

1. `landfall-server start --ssh-key <file>` names the key. The server refuses
   to start when the file is not there or cannot be read, and names it.
   `--stay-up` keeps the flag for each login.
2. Every git command the server runs that reaches the remote (ls-remote,
   fetch and push) gets `GIT_SSH_COMMAND` set to
   `ssh -i <file> -o IdentitiesOnly=yes -o BatchMode=yes`. Nothing else gets
   it, and no agent the server starts is handed it (but see Known limits).
3. Every push the server makes is one `git push --atomic`, so an answer that
   says a landing landed goes out only with the landing. When the remote
   refuses the shared branch, the server moves its own branch back to the
   remote's, and every answer whose landing that took back becomes
   "refused", with one sentence that names the fix. The log says the same,
   with the remote's own words.
4. Any other failure sends nothing, and the next round pushes it all again.
   While the remote's branch has moved in a way the server cannot follow,
   no answer goes out.
5. `--ssh-key` with no file, a file that cannot be read, a key the remote
   does not take, or a remote not reached over ssh stops the start and
   names the key.

## Rationale

An SSH key works on any git host, and git already takes it through one
setting. Taking the landing back is what keeps "refused" true: without it the
server would push the refused work later, once it can.

## Architecture Alignment

- **The core and its points**: conforms. Only `crates/door` and the server's
  command line change.
- **One way in and out of each body of data**: conforms.
- **The rules the architecture review holds**: conforms. The scenarios are
  tested through the server against real repositories in SHA-1 and SHA-256,
  with a stand-in ssh and a remote hook standing in for the host's rule.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: With the rule and the key, a hand-in lands (LAND-78 S1).
- AC-2: With the rule and no key, nothing lands and the agent is refused
  (LAND-78 S2).
- AC-3: With no rule and no key, work lands as before (LAND-78 S3).
- AC-4: A missing key stops the start and is named (LAND-78 S4).
- AC-5: `--stay-up` keeps the key (LAND-78 S5).
- AC-6: The key's secret is never in the log (LAND-78 S6).

## You Are Done When

- AC-1, AC-2, AC-4, AC-6: `the_server_pushes_with_a_key_of_its_own`, AC-3:
  `lands_and_answers_on_the_remote`, AC-5:
  `the_background_server_signs_in_as_the_terminal_does`, all in
  `crates/landfall/tests/remote.rs`, pass in both formats.
- `cargo test --workspace --locked` passes.

## Known limits

- The merge, check and setup agents run as the same user as the server, so
  they can read the key file, and their rule against `git push` does not
  stop `git send-pack` or a push with the key named another way. Such an
  agent could push to the shared branch as the server. This is not new
  reach: before the key, those agents could already push as the owner.
  Keeping them from the key needs another user or a sandbox. Robert ruled,
  December 18, 2026, to land with this limit written here ("Yes", on
  LAND-78).
- When a landing is taken back, the core has already acted on it: it marked
  the agent's reds fixed, started a check agent, and told other agents it
  landed. This happens only while the remote refuses the server's push.
  Robert ruled, December 18, 2026, to land now and fix it in an issue of its
  own ("yes land now, and open an issue", on LAND-78).

## Falsifiability

If a host refuses a push with words git does not report as
`[remote rejected]`, or refuses the answers' refs too, the landing is not
taken back and this must be revisited.
