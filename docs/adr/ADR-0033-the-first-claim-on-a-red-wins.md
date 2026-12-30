# ADR-0033: The first claim on a red wins, and its test says when the fix worked

## Status

Accepted, December 13, 2026 (LAND-63). Builds on ADR-0031. Decision 7, the release, added the same evening on Robert's answer, and decision 8, the claim travels with the fix, on his answer about 9:00 PM Eastern.

Built on December 20, 2026 by ADR-0049 (LAND-90): a red can also be closed as false, and a claim on a closed red is answered with who closed it and why.

Revised December 21, 2026 by ADR-0053 (LAND-94): a red is also fixed, whoever holds it, by a later landing on which its test passes.

Revised December 25, 2026 by ADR-0056 (LAND-100): where the repository asks for it, Landfall starts one agent that claims and fixes the reds nobody holds, and only a passing test ends those.

Revised December 29, 2026 by ADR-0076 (LAND-161): a claim by an agent whose landing broke the red also wins over the fixing agent's claim.

Revised December 29, 2026 (LAND-164): decisions 2, 3, 6, 7 and 8. A landing by the agent that holds a red used to mark it fixed at once, before its test had run. When the fix did not work, everyone had heard that it did, and the failure came back as a new red. Now the red stays open and held until its test has run on that landing.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core gains `Flow::claim_red`, and `KeptRed` gains who holds it and the landing that fixed it; it names no part and uses Rust's standard library alone.
- **R2 (every job is a declared point with a stand-in)**: conforms. Claiming a red and marking it fixed are jobs of `NewsDesk`, which gains `claim_red`, `fix_landed`, `let_go` and `release_reds`; its stand-in keeps them in memory and the news part keeps them in its SQLite file.
- **R3 (one way in and out of each body of data)**: conforms. Claims are kept with the reds, reached only through `NewsDesk`. The remote door reads a claim from an agent's branch and writes the reds file from its own folder; the helper reads that file into its mirror.
- **R4 (the simplest thing that meets the results)**: conforms. Three columns on the reds table, two commit subjects on the agent's branch (claim and release), and three more fields in the reds file. Landfall starts no agent, picks no fixer, judges no fix and keeps no timer.

## Context

Once a red is announced (ADR-0031), more than one listener may try to fix
it. In the Kyroco Haiku replay of December 13, 2026, two agents fixed the
same test and the shared branch was broken for 129 seconds: the first claim
was let go when its fix landed, and an agent on an older copy claimed the
same red again.

Robert, December 13, 2026: "it needs to be able to advertise something like
"hey I got this" so you don't end up with more than one agent picking it
up", and "the agent swarm will know or should know". Landfall starts no
agent to fix a red; the listener's own harness fixes it (Korium 13be9fc8).
It travels through GitHub only, with no live feed (ADR-0031).

A worker that holds a claim can end without fixing the red. Robert,
December 13, 2026, about 8:35 PM Eastern, asked about letting a claim lapse
after 30 minutes: "I don't like that either, something spins up workers
right?", and asked "Should Landfall add a release request that whatever
started the worker uses when it ends, instead of a timer?": "yes, I am not
much of a fan of timers if you didn't notice".

## Options Considered

- **Each listener says "I have it" on its own branch, and listeners settle
  it among themselves.** Two listeners can each read the other's claim late
  and both go ahead, which is the replay's fault. Not chosen.
- **A claim is let go when its fix lands, so the red can be claimed again
  if it is still red.** That is what let the second fix in the replay.
  Not chosen.
- **Only the server keeps who holds each red, takes the first claim, and
  keeps a fixed red listed as fixed.** Every claim goes through one place,
  so two can never both win, and a late claim is told the red is fixed.
  Chosen.
- **A claim lapses after a set time with no fix landed.** A slow holder
  then races a second fixer, and Robert turned timers down. Not chosen.
- **Whatever started a worker releases its claims when the worker ends.**
  It already knows when that happens; Landfall only takes the request.
  Chosen.
- **A release is refused while the holder's fix has no answer, and sent
  again later.** The sender must come back, and Robert turned that down:
  "not yet, ask again is a no". Not chosen.
- **The claim stays with the handed-in fix, and its landing settles the
  red.** Nothing is sent twice and no one else can take the red meanwhile.
  Chosen.

## Decision

1. **The claim.** A listener claims a red by its number with a commit on
   top of the shared branch, on its own branch, whose subject is exactly
   `landfall: claim` and whose body, after one blank line, is JSON:
   `{"red": number}`. The server takes it in the same round it takes red
   reports, calls `Flow::claim_red`, and answers on
   `refs/landfall/answers/<branch>` with one of:
   - `{"answer": "claimed", "red": n, "check": name}`: the claim won;
   - `{"answer": "taken", "red": n, "check": name, "by": branch}`: someone
     else holds it;
   - `{"answer": "already_fixed", "red": n, "check": name, "commit": id}`:
     a landing fixed it, so no claim is taken.
   A claim of a number the server never gave is refused. `NewsDesk::claim_red`
   takes the claim in one transaction, so the first claim to reach it wins.
2. **The fix.** When work handed in by the agent that holds a red lands, the
   flow keeps that landing with every red the agent holds
   (`NewsDesk::fix_landed`), and each stays open and held. The next run with
   that landing in it settles each one:
   - its test passes: the red is fixed by that landing;
   - its test fails, and fails again: the same red takes the failure and the
     claim is let go (`NewsDesk::let_go`), so anyone can claim it, the fixing
     agent (ADR-0056) too;
   - it fails, then passes when run again, or the run has no result for it, or
     the landing could not be tested: nothing changes, and a later run settles
     it;
   - no run can ever give a result, since the repository names nothing to run
     after a landing, or does not name that test, or the test cannot run on
     this computer: the landing marks it fixed (`Reds::fixed_untested`), unless
     somebody reported the test failing with the fix in, which lets the claim
     go.

   The landing is kept with the red, in the server's own file and in the reds
   file, so a server that stops before the test has run, or one that takes over
   on another machine, settles the red after it starts. The fix is handed in
   through the same door as any work, with `landfall done`. A fixed red is
   never claimed again.
3. **The reds file.** `refs/landfall/reds` lists every red, open and fixed,
   each with `"claimed_by"` (the holder's branch, or null), `"fix_landed"` (the
   landing of the holder's fix, only while its test has not settled it) and
   `"fixed"` (the landing commit, or null). The server writes it in the round a claim
   is answered and right after a landing, with the answers.
4. **The listener.** `landfall claim <red>` claims a red and gives the
   server's answer; it needs no open work, and is refused while the agent's
   last hand-in has no answer, as `landfall red` is. `landfall wait` tells a
   red the helper has not told yet with who holds it, and tells a red it told
   before once more when someone claims it and once more when it is fixed.
   A red already fixed when a helper first sees it is not told.
5. **The state.** `landfall state` shows each open red as unclaimed or
   held by a branch, with how long it has been open, and each fixed red
   with its landing commit.
6. **A new report.** A report of a check whose red is fixed opens a new red.
   One of a check whose fix has landed and not been tested goes to the red that
   is open.
7. **The release.** Whatever started a worker, once that worker ends,
   releases every red the worker's branch holds that is not fixed and has no
   landed fix waiting for its test:
   `landfall release <branch>`, or with git a commit whose subject is
   exactly `landfall: release` and whose body is `{"holder": branch}`,
   pushed to its own branch. The server calls `Flow::release_reds`
   (`NewsDesk::release_reds`), answers `{"answer": "released", "holder":
   branch, "reds": [numbers], "with_fix": [numbers]}`, and writes the reds
   file. Each released red is open and unclaimed again, `landfall wait` tells
   it so to every listener that was told it was claimed, and the next claim
   wins. No timer releases a claim.
8. **The claim travels with the fix.** A release is never refused. When the
   holder has a hand-in with no answer yet, or one being landed, that
   hand-in may be the fix, so every red the holder holds stays held with it:
   the release lets none of them go and names them in `with_fix`. When the
   fix lands, they stay held until their tests have run, as decision 2 says,
   and a release until then names them in `with_fix` too. When it does not
   land (a clash or a refusal), the reds stay held by that branch, and a
   later release, sent when no fix of the holder is waiting, lets them go.
   Robert, December 13, 2026, about 9:00 PM Eastern: "not yet, ask again is
   a no" and "yes claim stays with the fix, the agent should hand the claim
   in with the fix so no one grabs it".

## Rationale

The server is the one place every claim passes through, so "first" means the
first to reach it, with no clock compared between machines. Keeping a fixed
red listed, with its landing commit, answers both the replay's late claim
and a listener that wants to see the fix.

## Architecture Alignment

- **The core and its points**: conforms. `NewsDesk` changes its calls; the news part fills it.
- **One way in and out of each body of data**: conforms. The news kept for agents, with `NewsDesk` as its door, holds who claimed each red and its fix.
- **The rules the architecture review holds**: conforms. Tests go through the five requests and the command line, on real repositories in SHA-1 and SHA-256.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1 (LAND-63 S1): Two listeners claim an announced red; the first wins,
  the second is told it is taken and by whom, and every listener hears it
  is taken.
- AC-2 (LAND-63 S2): The holder's fix lands and its test passes, or no run
  can test it; the red shows fixed with the
  landing commit, and every listener hears it.
- AC-3 (LAND-63 S3): A listener that starts late is told every open red and
  who holds each.
- AC-4 (LAND-63 S4): A claim on a fixed red is told it is fixed, with the
  landing commit, and no second claim is taken.
- AC-5 (LAND-63 S5): A red held by a worker that ended is released by
  whatever started it; every listener hears it is open and unclaimed again,
  and the next claim wins.
- AC-6: All but AC-7 in SHA-1 and SHA-256 repositories.
- AC-7 (LAND-164): A red stays open and held from the landing of its fix until
  its test has run there, over a claim, a release and a restart. A pass fixes
  it, a failure keeps the same red and lets the claim go, and a run with no
  sure result changes nothing.

## You Are Done When

- AC-1 to AC-6: `crates/landfall/tests/branch.rs` passes in
  `cargo test --workspace --locked` on Linux, through the real server.
- AC-7: the `land_164` tests pass, in `crates/core/tests/fixing.rs` and
  `crates/landfall/tests/remote.rs`.

## Falsifiability

If two listeners both hold one red, a fixed red is claimed again, or reds
stay held by workers that ended because nothing releases them, this record
is revisited. If the reds file grows past what a fetch carries in a
second, fixed reds leave it after a while.
