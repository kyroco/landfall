# ADR-0024: Work comes in through the repository's remote, and the answer goes back there

## Status

Accepted, December 12, 2026 (LAND-33).

Revised December 12, 2026, 11 AM Eastern: the server runs no command, and answers `run_checks` instead (foreman ruling below); a landing folder is named with `:landing`.

Revised December 12, 2026 by ADR-0026 (LAND-35): plain `serve` in a clone uses this door, with `origin` unless `--remote` names another, and the web door is gone.

Revised December 13, 2026 by ADR-0029 (LAND-49): the server looks up no check at landing and never answers `run_checks`, so AC-3 and AC-6's answer end. The reported results are still kept on `refs/landfall/results`, and the server still runs no command and no code from the repository.

Revised December 13, 2026 by ADR-0032 (LAND-59): for a text clash the server starts one merge agent on the Mac, which runs the repository's tests around the clash, so "the server never runs a command or any code from the repository" no longer holds for that agent. Robert, December 13, 2026, about 6:20 PM Eastern: "Yes of course".

Revised December 19, 2026 (LAND-81): every git call the door makes to the remote has a time limit, since a stalled secure handshake held the server for curl's 300 seconds and git's own speed limits do not cover the handshake. A look at the remote's refs is ended after 10 seconds in all. A fetch or push runs with `--progress` and not quiet, a fetch keeps what it brings as one pack so its news counts bytes and not whole objects, and it is ended after 2 minutes with no news of its progress, so a big transfer that keeps moving is never cut off: git sends news at least once a second while it moves, and a first fetch of a 361 MB repository from GitHub took 17 seconds with never more than 1 second of quiet. An ended call is asked to stop, which also stops the ssh or https helper it started, and the next round, 2 seconds later, tries again. A stalled fetch or push holds the other pushes, and the round that picks up hand-ins, for up to the 2 minutes, which is as long as the helper waits for an answer; Robert kept 2 minutes knowing this, and LAND-82 lets the helper read an answer that comes later. Robert, December 18, 2026: "Ok let's do that"; December 19, 2026: "2 minutes is fine", and "Yes" to 2 minutes with no data arriving while the look keeps its 10 seconds.

Revised December 29, 2026 (LAND-157): the owner sets how long the server waits between two looks at the remote, with `landfall-server start --check-github-every <time>`, from 2 seconds to 1 minute, and with no time given it waits 10 seconds, not 2. `--stay-up` keeps the time the owner gave with the server's other options. On the LAND-32 trial, a hand-in was answered in 11.5 seconds at the median and 13.4 at the worst with 10 seconds between looks, against 5.9 and 8.9 with 2. The most is 1 minute because an agent waits 2 minutes for its answer. AC-1 promised the landing within 10 seconds, which held with 2 seconds between looks; it now promises 15 on a server given no time, and Robert chose "Promise 15 seconds" on December 29, 2026. Robert, December 29, 2026: "I want a setting in landfall that lets me change how frequently I check github. every two seconds is very noisy." Robert also chose the 10 seconds, the limits and the option's name.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core gains one answer (run these checks first) and two calls on points; it names no part.
- **R2 (every job is a declared point with a stand-in)**: conforms. The new door fills `FrontDoor`, and on the server `AgentFiles` and `CheckRunner` get new fills. `ResultStore` gains `export` and `CheckRunner` gains `runs_at_landing`, which the stand-ins leave to their defaults.
- **R3 (one way in and out of each body of data)**: conforms. The door keeps its own git folder for the remote, and the server's repository is still touched only by the git part: commits pass between the two as git packs.
- **R4 (the simplest thing that meets the results)**: conforms. Plain git commands against the remote the repository already has, asked every 2 seconds, with no token and no listening address.

## Context

Robert, December 12, 2026, 9:32 AM Eastern, on GitHub as the drop box:
"Ohhhh yeah I made a bad decision before this is much better." (LAND-31).
The trial (LAND-32) measured it on Masthead: from push to answer 5.9 s at
the median and 8.9 s at the worst when asking every 2 seconds, and a full
check at 1.086 of a plain run (limit 1.2).

Foreman rulings (not Robert's words): there is one way in for every agent,
on the same machine or in the cloud, and it is the repository's remote. The
server signs in with the git sign-in the machine already has. Whoever can
push to the repository can hand work in, and the results it reports are
trusted (Korium 864a79cc).

Foreman ruling, December 12, 2026, 10:47 AM Eastern, after the security
review showed that running landing checks on the owner's machine would let
anyone who can push one branch run any command there with the owner's git
sign-in: the server never runs a command or any code from the repository.
It only merges, looks up kept results, lands and answers.

A cloud session may push only its own work branch, so everything an agent
sends rides on that branch. The server, on the owner's machine, may push any
ref.

## Options Considered

- **The tunnel and the HTTP door (ADR-0012, ADR-0023).** Rejected by Robert:
  the install it needs is too much for a new user (LAND-31).
- **Ask GitHub's API with "only if changed".** Free against the API limit,
  but it needs a token. Not chosen.
- **Ask with `git ls-remote` every 2 seconds, fetch and push with git.**
  Uses the sign-in git already has. Chosen.

## Decision

### The refs (LAND-34 builds the agent's side against these)

1. **An agent's branch.** Every branch of the remote other than the shared
   branch can hand work in. The agent's name is the branch's name, so an
   agent's landing folder is named with `:landing` after it, since git
   refuses a colon in a branch name and a branch may end in `/landing`.
2. **A hand-in** is a push of the agent's branch whose newest commit is a
   hand-in commit:
   - its subject is exactly `landfall: hand in`;
   - its first parent is the work to land, and its files are that work's files;
   - its body, after one blank line, is JSON: `{"results": [...]}`, one entry
     for each check the agent ran, each
     `{"check": name, "passed": bool, "inputs": [[path, content id or null, looked], ...], "printed_last": text}`
     (the `Ran` shape of `crates/door/src/wire.rs` with its check's name). The
     server looks up at landing only the checks named here, since listing a
     repository's checks can take running a command, so the agent reports
     every check the repository lists. The list may be empty.

   The server lands the first parent, never the hand-in commit itself. A
   branch whose newest commit is anything else is not handed in, and the
   server leaves it alone.
3. **The answer** is `refs/landfall/answers/<branch>`: a commit whose only
   parent is the hand-in commit it answers, with that commit's files, the
   subject `landfall: answer`, and, after one blank line, the reply as JSON in
   the `Said` shape of `crates/door/src/wire.rs`, the same reply the helper
   hands the command line today (landed with the commit, a clash with the
   files, a failed check with what it printed, or refused with why), or one
   more: `{"answer": "run_checks", "on": <shared commit>, "checks": [names]}`,
   not landed because these checks have no kept result for the work merged
   onto that shared commit. The agent then merges that commit into its work
   with git, runs those checks on its own machine, and hands in again with
   their results. If the shared branch moved again in files those checks
   read, that is one more round. An agent
   knows the answer is to its hand-in when the answer's parent is its hand-in
   commit.
4. **A landing** moves the shared branch on the remote to the landed commit,
   in the same push as the answer.
5. **The kept results** are `refs/landfall/results`: a commit with no parent
   whose one file, `results.sqlite`, is the results part's file (ADR-0003),
   which the agent's side opens with the same part to look up a check. It is
   replaced whenever results are kept.

The server writes nothing else on the remote. A push to a ref outside
`refs/heads/` and `refs/tags/` starts no GitHub workflow, and the shared
branch's push is the one the copy out made before (ADR-0006).

### The server

- `landfall-server serve --remote <name>` takes work in through that remote
  of the repository it serves, in place of the web door, and listens nowhere.
  Since ADR-0026 this is the only door, and `origin` is the remote by default.
- The door keeps a bare git folder of its own, `<data>/remote.git`. Every 2
  seconds it asks the remote for its refs with `git ls-remote`. When any
  branch changed, it fetches every branch into `refs/landfall/in/` there.
  When the remote's answers or results differ from its own, it pushes its own
  again, so an answer lost on the way is sent until it arrives.
- For each branch whose newest commit is a hand-in that its own answers do not
  answer yet, and that is not already being landed, it keeps the reported
  results, opens the agent's work ("start work"), and then, on a thread of its
  own, hands the work in ("I am done") with a git pack of the agent's commits
  the remote's shared branch lacks. Every new hand-in of one round is opened
  before any is handed in, so two that arrive together name each other in a
  clash. When the reply comes, it brings the landed commit from the server's
  repository as a pack, writes the answer, and pushes the shared branch and
  the answer.
- A hand-in is answered once: the answer is kept in the door's folder before
  it is pushed, and a stop and start reads it there. A hand-in whose work the
  shared branch already holds, because the server stopped after landing it
  and before answering, is answered landed and not landed again.
- At landing, the flow looks up each reported check on the merged files. A
  kept failure is answered as a failed check; a check with no kept result is
  not run, since `ReportedChecks`, the server's `CheckRunner`, says it runs
  nothing at landing, and the answer is `run_checks`. The server runs no
  command and no code from the repository, and never reads `landfall.toml`.
- The server signs in with the machine's own git: its credential helper or
  its SSH key. It holds no token.

## Rationale

The remote is the one place every agent and the server can already reach
and sign in to, so nothing on the owner's network is opened and there is no
key to copy. One `git ls-remote` covers every branch at once (0.25 s for 66
branches in the trial), so asking does not grow with the number of agents.
A hand-in commit on the agent's own branch is the only thing a cloud
session may push that can carry both the mark and the results. Keeping the
results file whole in one ref lets the agent's side look up with the very
same part, at 26 KB a fetch in the trial.

## Architecture Alignment

- **The refs**: conforms. They are written only by the remote door, under
  `refs/landfall/` and the shared branch.
- **The server**: conforms. The remote door, its `AgentFiles` fill
  (`HandIns`), its `CheckRunner` fill (`ReportedChecks`) and its folder live
  in `crates/door`, which names no other part. Only `crates/landfall` picks
  them.
- **One way in and out of each body of data**: conforms. The door's own git
  folder is a new body of data whose door is `crates/door/src/remote.rs`.
  The server's repository is reached only through `GitWork` (`take_in`,
  `pack`, `tip`).
- **Seams**: conforms. Whatever builds the server picks the web door or the
  remote door, once.

Builds: Linux x86_64 and Mac arm64. The server's machine needs git.

## Acceptance Criteria

- AC-1: An agent's branch gets a hand-in; within 15 seconds, on a server given
  no time of its own, the work is on the shared branch and the answer `landed`
  with the commit is on the remote.
- AC-2: Two hand-ins that change the same lines arrive together; one lands,
  and the other's answer names the clash and its files.
- AC-3: A hand-in whose check has a kept failure on the merge's files; the
  answer names the check and what it printed.
- AC-4: Results reported with a hand-in are kept, and the remote's
  `refs/landfall/results` holds them.
- AC-5: Three hand-ins arrive while the server is stopped; after it starts,
  each has its answer, and none lands twice.
- AC-6: A hand-in that changes `landfall.toml` and a check's code, merged
  onto a shared branch that moved in a file the check reads; the server runs
  nothing, and the answer is `run_checks` on that shared commit, naming the check.
- AC-7: All of these in SHA-1 and SHA-256 repositories.

## You Are Done When

- AC-1 to AC-7: `crates/landfall/tests/remote.rs` passes in
  `cargo test --workspace --locked`, with a local bare repository standing
  in for GitHub.
- Not done here: the agent's side (LAND-34), and taking away the web door and
  the setup (LAND-35).

## Falsifiability

If GitHub slows or refuses a machine that asks every 2 seconds all day, the
asking moves to GitHub's API with "only if changed" and a token, which this
record rejected. If a hand-in commit on the agent's branch gets in the way of
the agent's next work, the mark moves elsewhere on that branch.
