# ADR-0032: A text clash starts one merge agent on the Mac, which combines the work, and the server lands it

## Status

Accepted, December 13, 2026 (LAND-59, split from LAND-51).

Revised December 13, 2026 by ADR-0037 (LAND-61): the agent's side no longer waits up to 21 minutes once it reads the taken commit; done ends there as a success, and state gives the final answer.

Revised December 28, 2026 by ADR-0059 (LAND-105): Decision 10's final answer goes on top of the taken commit instead of replacing it, and a restarted server also lands a taken hand-in with later work on top of it.

Revised December 28, 2026 by ADR-0071 (LAND-148): Decision 4 no longer holds. The agent runs only the commands on its list, the tests `landfall.toml` names among them, in Claude Code's sandbox where the machine has one.

Revised December 21, 2026 by ADR-0053 (LAND-94): a merge agent's failed test is run again by the server, listed in the landing's note, and opens a red when the combined work broke it.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The merge part fills the `MergeStep` point that ADR-0029 declared. The core's flow changes in one place, Decision 9, and still names no part.
- **R2 (every job is a declared point with a stand-in)**: conforms. `AgentMerge` in `crates/merge` fills `MergeStep`. When `claude` is missing or not signed in, the server uses `StandInMergeStep`, which hands the clash back as before.
- **R3 (one way in and out of each body of data)**: conforms. The merge part keeps a bare copy of its own (`merge.git` in the server's data folder) and gets commits into it only as git packs from the git part (`GitWork::pack`). It hands the combined commit back the same way (`GitWork::take_in`). It never reads the server's repository.
- **R4 (the simplest thing that meets the results)**: conforms. One agent program, already signed in on the Mac, started once per clash and once more if it fails. No pool of built copies (LAND-56) and no line of clashes (LAND-60).

## Context

ADR-0029 lands every hand-in that git can merge as text, and answers a text
clash with `Clash`. That sends the work back to an agent that was supposed to
be done. Robert, December 13, 2026, wants an agent swarm that can "resolve
conflict and run the couple of tests to verify the conflict", and asked "Is
Haiku on high what you want for the swarm?", answered "Yes". The same day he
ruled: "Haiku has to be on high at all times."

ADR-0024 said "the server never runs a command or any code from the
repository", and ADR-0029 Decision 5 kept that. Robert, December 13, 2026,
about 6:20 PM Eastern, was asked "Can Landfall's server start agents on your
Mac that run the tests of code other agents handed in?" and answered "Yes of
course".

LAND-59 first proved that `claude` started from a Mac launch agent, set up as
`landfall-server start --stay-up` sets one up (only `PATH` set, no terminal),
is signed in: it read the sign-in from the login keychain and answered on
Haiku (Korium dbc0b82b). That run also loaded the owner's own settings, hooks
and plugins. `--bare` would keep them out but reads no keychain sign-in, so
it cannot be used. Claude Code also refuses to edit files under a `.git`
folder, and the server's data folder is inside the clone's `.git`.

## Options Considered

- **Keep answering `Clash`.** The agent merges and hands in again. This is
  the waiting Robert asked to end. Not chosen.
- **Run the merge agent in a folder made by the git part.** The git part
  would grow a checkout and a "commit this folder" call for one user. Not
  chosen: packs already carry commits both ways.
- **The merge part keeps its own bare copy, fed by packs, and makes a
  folder for each try outside `.git`.** Chosen.

## Decision

1. This reverses ADR-0024's "the server never runs a command or any code from
   the repository", and ADR-0029 Decision 5's "still runs no command and no
   code from the repository", for the merge agent. The server still runs no
   check to land work. Who can cause an agent to start: anyone who can push a
   branch to the repository on GitHub, not forks and not the public. The
   owner's sign-ins are within reach of what the agent runs; this is
   Robert's call, and he made it.
2. At start, `landfall-server start` runs `claude auth status`. If `claude` is
   not found or not signed in, it says one sentence that merge agents cannot
   start and what to do, and uses the stand-in, so a text clash is answered
   `Clash` as ADR-0029 left it.
3. For a text clash, the merge part brings the shared commit and the work into
   its own copy as packs, makes a folder for the try in the system's
   temporary folder (outside any `.git`), and lets git merge there, leaving
   its conflict markers. It starts `claude -p` in that folder on Haiku at high
   effort, with the owner's settings, hooks, plugins and MCP servers kept out
   (`--setting-sources ""`, `--strict-mcp-config`). The prompt, on standard
   input, gives the files that clash and the full message of every commit the
   work lacks and of every commit the work brings, so the agent knows what
   each landing did and why and does not undo it.
4. The agent's limits. It starts in that folder, its tools are the file
   tools and the shell, and a command that starts with `git push` is refused
   it. Its folder's copy has no remote. These keep a well-behaved agent from
   pushing by mistake; they are not a wall. Its shell runs as the owner, as
   the repository's tests do, so a command written another way, or a test,
   can reach the owner's files outside the folder and push with the owner's
   git sign-in, and so can instructions planted in a commit message, which
   the prompt carries. That is the reach Decision 1 accepts. What Landfall
   itself does stays fixed: the agent does not commit, and the server checks
   no conflict marker is left, commits the folder as a merge of the shared
   commit and the work, takes it back as a pack and lands it as any other
   merge. The folder is taken away after each try.
5. The prompt asks the agent to run only the tests around the clash, and a
   JSON schema on its answer makes it report each test it ran as the command
   and whether it passed. The server cannot hold it to "only": it logs what
   the agent reports. A combined change whose test failed still lands, as any
   hand-in does (ADR-0029), and the log says it failed.
6. A try fails when the program cannot start, runs past 10 minutes, ends
   with an error, answers with no JSON, or leaves a conflict marker. A failed
   try is replaced once. After the second failure the hand-in is answered
   "not landed, needs a person" with the reason, on the refused answer that
   the wire already has, and the log says the same. This is the earlier
   plan's limit (LAND-54, Assumptions, item 6), kept until the trial says
   otherwise.
7. The log gets a line when an agent starts, one with how long it took, the
   tests it ran and the tokens it used, and the landing's own line. Each test
   is its command, cut to one line of at most 80 characters, and "passed" or
   "failed". No line holds the agent's other words, git's own words or a
   file's content. A real run showed why: given free text, the agent wrote a
   paragraph and a line of a test file into its report.
8. The combined landing's message is `Land <work>`, a blank line,
   `Combined by Landfall's merge agent.`, then the subject of each of the
   work's own commits, as in ADR-0029 Decision 4.
9. Other hand-ins keep landing while a merge agent works. When one moves the
   shared branch first, the flow merges the combined commit onto the new
   tip, not the work as it was handed in, so the combination is kept and a
   second agent starts only if the new landing clashes with it too.
10. The server writes the answer only once the merge agent is done, which can
    take two tries of 10 minutes, while the agent's side waits 2 minutes. So
    when a hand-in is still being landed after 5 seconds, the server writes a
    commit with the subject `landfall: taken` on the agent's answer ref, and
    the final answer replaces it. The agent's side, on reading it, says the
    server has the work and a merge agent is combining it, and done ends
    there as a success (ADR-0037). A server that is down writes nothing, so that
    case still ends after 2 minutes. A helper older than this reads only
    `landfall: answer` and passes the taken commit over. A server restarted
    while a merge ran counts only a `landfall: answer` commit as answered, so
    it takes the hand-in up again. This brings in part of LAND-61's "taken"
    answer, by the foreman's ruling of December 13, 2026, on LAND-59.

## Rationale

The flow already sent a text clash to `MergeStep` and landed whatever commit
came back, so filling the point lands the combined work with one change to
the core (Decision 9) and none to the answers on the wire: the taken commit is
a commit of its own, beside the answer. Packs are how commits already pass between the door and the
git part, so the merge part needs no new call on the git part.

## Architecture Alignment

- **The core and its points**: conforms. The point and its stand-in already
  exist; one real part fills it.
- **One way in and out of each body of data**: conforms. The merge agent's
  copy and folders are a new body of data with one door, `crates/merge`.
- **The rules the architecture review holds**: conforms. The scenarios are
  tested through the real server against a local bare remote, in SHA-1 and
  SHA-256, with a stand-in `claude` on the server's `PATH`, so no model runs
  in a test.

Builds: Linux x86_64 and Mac arm64. The merge agent is meant for the Mac,
where the server runs; on Linux it starts only where `claude` is installed
and signed in.

## Acceptance Criteria

- AC-1: A text clash is combined by one merge agent on Haiku at high effort
  and lands, even when other work lands while it runs; the clashing hand-in is
  told it is taken while the agent works, and both agents are answered
  landed (LAND-59 S1).
- AC-2: The merge agent's prompt holds the subject and body of the landed
  work it combines with (S2).
- AC-3: An agent program that fails twice leaves the hand-in answered "not
  landed, needs a person", with the log saying the same (S3).
- AC-4: With `claude` not signed in, start says merge agents cannot start, and
  a text clash is answered `Clash` (S4).

## You Are Done When

- AC-1 to AC-4: `crates/landfall/tests/remote.rs` passes in
  `cargo test --workspace --locked`, in SHA-1 and SHA-256.
- One real merge agent has been started by the server with the real `claude`
  program, and its log lines are on LAND-59.

## Falsifiability

If merge agents on Haiku at high effort leave clashes that a person must
finish more often than they land them, or take longer than the agent would
have taken to merge and hand in again, this record is revisited with the
count, as Robert's R4 asks.
