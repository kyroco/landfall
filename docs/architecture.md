# Landfall architecture

Landfall is a landing service over any git repository, used only by agents.
This page is the shape every decision record and change is checked against.
The rules for every change are in `CLAUDE.md` at the top of the repository;
this page cites its design rules by number (R1 to R4) and never copies them.
Decisions are in `docs/adr`. Written December 7, 2026 for LAND-1.

## The flow

1. An agent asks to **start work**. It gets a folder holding the files of the
   shared branch.
2. The agent **runs a check** through Landfall, with any command, in any
   language. A check that already passed with exactly the inputs the agent's
   folder gives is answered from the kept results and not run again. Landfall notes every file the check opened, every folder it
   listed, every name it only looked at, and every path it asked for that was
   not there, and keeps the result under the check's name and the exact
   content of those inputs (for a folder or link only looked at, its kind).
   A path git ignores, such as build output, is not an input (ADR-0011).
3. The agent says **I am done**. Landfall merges the work onto the newest
   shared branch without a checkout. No check is looked up, asked for or run
   to land it (ADR-0029).
4. The shared branch moves at once, only if nobody moved it in between (if
   someone did, Landfall merges onto their work and moves again). The landing
   is a merge commit, so the agent's own commits keep their ids. Its title is
   the agent's branch and the longest subject of its commits, its body lists
   the other subjects, and a `Landfall-Work` trailer names the work it landed,
   with a `Landfall-Agent` trailer for each agent when the title cannot hold the names
   (`crates/core/src/landing_message.rs`). Work that git cannot merge as text goes to
   the merge step (`MergeStep`), which starts one merge agent to combine it
   (ADR-0032), and a clash on the same files while that agent works is given
   to the same agent (ADR-0036); when `claude` cannot start there, the shared branch does not
   move and the agent is told of the clash.
5. The server pushes the shared branch and its answer back to the
   repository's remote, where the agent reads it. A hand-in still being
   landed after 5 seconds, as a merge agent's work is, first gets a
   `landfall: taken` commit there, so the agent's `done` ends at once and its
   `state` gives the final answer (ADR-0032, ADR-0037).
6. On a thread of its own, so nothing waits, the flow hands each landing to
   the landing check (`LandingCheck`). One run at a time clears every landing
   that waits, on the newest of them (ADR-0055,
   `crates/merge/src/runners.rs`): the repository names the tests in doubt and
   the checks to run in `landfall.toml`, several runners share them out, and a
   test that fails is run on the landings since it last passed, to find the
   one that broke it. The record becomes a git note on each landing commit, on
   `refs/notes/landfall`, and a break, or an open red whose test now passes,
   is reported through `Reds`, which the flow hands it. A landing that is not
   checked gets a note saying so and why, and one the server stopped before it
   was checked is found by its note when the server starts and checked then,
   at most twice (ADR-0047). A red whose holder's fix landed stays open and
   held until its test has run there: a pass marks it fixed, and a failure lets
   the claim go (ADR-0033). On the server started on a remote, a landing counts
   as a fix and is checked only once the remote has it, and never
   when the remote refused it (ADR-0043).
7. When a check ends, the flow claims the open reds nobody holds that the
   fixer (`Fixer`) takes on, hands them to it, and lands the commit it gives back as any
   other work. Only the runners say what that fixed (ADR-0056,
   `crates/merge/src/fixer.rs`). An agent whose landing broke one of them can
   take it over until there is a fix, and the fixer then stops and starts again
   on the rest (ADR-0076). Why a try did not fix a red is kept with that red
   (ADR-0077). Beside the tests and checks, it may run the commands the server's
   owner listed on that computer (ADR-0078).

The agent can also ask **what is the state** and **wait for news**. The five
requests are `Ask` in `crates/door/src/wire.rs`. The helper beside the agent
answers a check, the state and the wait by itself (`crates/door/src/branch.rs`),
and only a hand-in reaches the server, where `Flow::handle` in
`crates/core/src/flow.rs` starts the work and lands it (ADR-0052).

## Two programs, one code base

- **The server** keeps the repository and the results of checks, and is the
  only thing that moves the shared branch.
- **The helper** runs beside each agent, on the agent's own machine. It serves
  the agent's folder, runs the agent's checks there, and hands the work in once
  on the agent's own branch of the remote, with what each check the agent ran
  read and whether it passed (ADR-0030). The two never talk directly: the remote is the meeting place
  (ADR-0024, ADR-0025).

Both are built from `crates/landfall`, the only crate that names the parts,
as two programs that each carry only the parts they use: `landfall-server`
is the server, and `landfall` is the agent's side, where `landfall helper` is
the helper and the five requests are `landfall start`, `check`, `done`,
`state` and `wait`, which talk to the helper on the same machine.
`landfall mcp` offers the same five as MCP tools to an agent that starts it
(ADR-0013). Neither machine is ever reached from outside: both only ask the
remote.

## The core and its points

The core is `crates/core`. It knows only the flow and names no part (R1). Each
job it hands out is a point, a trait in `crates/core/src/points.rs`, and each
point has a stand-in in `crates/core/src/stand_in.rs` that keeps everything in
memory (R2). The flow takes its parts as one `Parts` value, so whatever builds
the program chooses each part, and the core never does. `ResultStore` and
`CheckRunner` are the two points the flow does not call: only the helper asks
them, so `Parts` leaves them out (ADR-0052).

| Job | Point | First real part | Its issue |
|---|---|---|---|
| Doing the git work | `GitWork` | A Rust git library (gitoxide), on SHA-1 and SHA-256 | LAND-3 |
| Keeping the results of checks | `ResultStore` | One SQLite file on the server | LAND-4 |
| Giving an agent its files | `AgentFiles` | A folder on Linux that the helper serves file by file, and a plain clone on a Mac: `crates/folder` (ADR-0004, ADR-0038) | LAND-2, LAND-66 |
| Running a check | `CheckRunner` | On the agent's own machine, through the helper: `crates/checks` (ADR-0007) | LAND-5 |
| Combining work that clashes as text | `MergeStep` | One merge agent, the `claude` program on Haiku at high effort, in a folder of its own, for every clash on the same files: `crates/merge` (ADR-0032, ADR-0036) | LAND-59, LAND-60 |
| Checking what the landings that wait broke | `LandingCheck` | Runners that run what the repository names, in built folders of their own: `crates/merge` (ADR-0055) | LAND-57, LAND-99 |
| Fixing what broke and nobody took on | `Fixer` | One supervising agent with helpers of its own, where the repository asks for it: `crates/merge` (ADR-0056) | LAND-100 |
| Keeping the open reds | `NewsDesk` | One SQLite file on the server | LAND-8 |
| Keeping each agent's open work | `WorkBook` | One SQLite file on the server: `crates/work` (ADR-0015) | LAND-20 |
| Showing the owner what is going on | `Board` | Kept in the server's memory and answered to `landfall-server watch`: `Showing` in `crates/landfall/src/bin/landfall-server/watch.rs` (ADR-0072) | LAND-65 |
| Taking requests from agents | `FrontDoor` | Hand-ins on agents' branches of the repository's remote, answered there: `RemoteDoor` in `crates/door/src/remote.rs` (ADR-0024, ADR-0026) | LAND-33, LAND-35 |

A real part is a crate of its own under `crates/`, except the `Board`, which is
a module of the server program (ADR-0072). It depends on the core and fills
one point. Adding, removing or swapping a part changes no line of the
core.

## One way in and out of each body of data

| Body of data | Its door | What it hands back |
|---|---|---|
| The repository's files, commits and branches | `GitWork` | Commit ids, content ids, the bytes of a file at a commit, a merge or a clash, a move or "someone moved it", a git pack of commits, a count of landings, the newest commit of Landfall's notes; it takes an agent's commits in as a git pack, writes a note on a commit (ADR-0034), and makes a commit that changes one file, for `landfall-server config` (ADR-0075) |
| The results of checks | `ResultStore` | Passed or failed with the paths that run read (and for a failure what it printed last), or unknown, for a check and its inputs; every kept result as the bytes of one file (`export`); it takes in such a file (`take_in`) and takes away every file it keeps (`take_away`, LAND-145) |
| The open reds on the shared branch | `NewsDesk` | A red kept with its number and time, whose landings broke it (ADR-0076), why each try of the fixer did not fix it (ADR-0077), who claimed it, the claims a release lets go of, the landing its holder made to fix it until its test has run there, and the landing that fixed it, and every red (ADR-0031, ADR-0033); it keeps no news for an agent (ADR-0069) |
| Each agent's open work | `WorkBook` (`crates/work`) | Every agent's open work as last kept: where it started and the landings since |
| What the server is doing now, and what it did since it started | `Board` (`watch.rs` in the server program) | To the parts, nothing: they only tell it names, steps and times, and why a test has no result, for a skipped test in its command's own words. To `landfall-server watch`, all of it as JSON, on a socket in `~/.landfall/servers` that only the owner can reach (ADR-0072) |
| The server's own options, as its owner left them (`server.json` in `<git folder>/landfall`, with the data folder it last ran with in `server.data`, and in the data folder the repository it is of in `repository`, with a folder for each other one under `repositories`) | `saved.rs` in the server program | Each option the owner chose, with the path of an SSH key and never the key, that data folder, and the names of those repositories (ADR-0075) |
| An agent's folder and the checkout behind it | `AgentFiles` (`crates/folder`) | The folder's path, the commit handed in, the content id and bytes of a path in it now, and what a run read. The folder is a git repository, so the pack of an agent's new commits comes from the git part (`GitWork`) opened on it, not from here |
| The door's copy of the remote (`remote.git` and the landing checkouts under `landing/` in the server's data folder) | `crates/door/src/remote.rs` | The work each agent handed in; it fetches hand-ins, writes answers and the results commit, and pushes them and Landfall's notes with the shared branch (ADR-0024, ADR-0034) |
| The merge part's copy (`merge.git` in the server's data folder), the copies kept built for it (`~/.landfall/copies`), where each test last passed, and, for a repository with no setup line, the folder of each try in the system's temporary folder | `crates/merge` | A combined commit, handed to the git part as a git pack, or why the merge agent failed; the record of a run, as text; it takes commits in as packs from the git part, and keeps the setup line a setup agent learned in `merge.git` (ADR-0032, ADR-0039, ADR-0040, ADR-0055, ADR-0057) |
| The helper's copy of the remote (the mirror, `.remote-<agent>.git` beside the agent's folders) | `crates/door/src/branch.rs` | The shared branch, the kept results and the agent's answer; it pushes the agent's hand-in (ADR-0025) |

No other part reads or writes these. The results part never reads a file of
the repository itself: the flow hands it a way to ask the git part for the
content of a path in the merged commit.

## The rules the architecture review holds

- **Direction.** The core names no part, in code, tests or settings. Parts
  depend on the core, never the reverse, and one part's code never names
  another. Only the program crate, `crates/landfall`, names parts, since
  it picks them. A part's tests may use the git part, since a test needs a real
  repository and only the git part opens one (ADR-0006), and the folder
  part, since a test of running a check needs a folder that sees what a
  command reads and only the folder part is one (ADR-0007). Held by `crates/core/tests/core_names_no_part.rs` and the compiler (R1).
- **Points.** A job the core hands out is declared as a trait in
  `points.rs`, with a stand-in. A part reaches another only through a point
  (R2).
- **One way in and out.** Each body of data above is reached only through its
  door, by a named call that hands back a plain value (R3).
- **Call shape.** A call across a point takes and hands back only the plain
  values declared in `points.rs` (a commit id, a check's name, passed or
  failed), never a type that belongs to one part (R3).
- **Seams.** The points are the only seams. Whatever builds a program picks
  each part once, in one `Parts` value, and no other code asks which part is
  in use (R2).
- **What each build carries.** Two programs, the server and the helper, each
  built for Linux x86_64 and Mac arm64 and for no other machine. Each carries
  only the parts it uses, and the core runs with any part replaced by its
  stand-in (R2).
- **Leftovers.** A part that is swapped out leaves with its whole crate. No
  dead point, no unused stand-in and no setting for a part that is gone stays
  behind (R4).
- **Tests and checks.** A test goes through what a user of Landfall can hit:
  the five requests, the install and the command line, on real git
  repositories. Every test runs in SHA-1. Those where the format can change
  what they check run in SHA-256 too: the git part, content ids, and one test
  each of the server's merge, the helper's mirror and two helpers sharing
  results. One command checks everything:
  `cargo test --workspace --locked`.
- **Simplest thing.** A point exists only for a job in the brief. No machinery
  for a case that has not happened (R4).

## Where the code is behind this page

- `GitWork` has a real part, `crates/git` (ADR-0002), `ResultStore` has
  one, `crates/results` (ADR-0003), `AgentFiles` has one, `crates/folder`
  (ADR-0004), `CheckRunner` has one, `crates/checks` (ADR-0007), `NewsDesk`
  has one, `crates/news` (ADR-0009), and `WorkBook` has one, `crates/work`
  (ADR-0015). The `CopyOut` point is gone since ADR-0026: the remote door
  pushes the shared branch itself.
- `landfall-server start`, run in a clone, takes work in through the clone's
  remote (ADR-0024, ADR-0026). Agents hand work in by pushing their own branch
  with a hand-in commit on top, and the server asks the remote every 10
  seconds, or as often as its owner set with `--check-github-every`, lands
  each hand-in, and pushes the answer to
  `refs/landfall/answers/<branch>` with the shared branch, and the kept
  results to `refs/landfall/results`. A red reported on a branch, or inside
  the server with `Flow::report_red`, is kept by the news part and every open
  red is written to `refs/landfall/reds` (ADR-0031). It signs in as the machine's git does.
  On the server, `HandIns` fills `AgentFiles`, and no check runs. It lands each hand-in git can merge with
  no check looked up, and keeps the results the agent reported only for other
  agents' own checks (ADR-0029). `MergeStep` is filled by `crates/merge`,
  whose merge agent runs the repository's tests around a text clash
  (ADR-0032); when `claude` is not
  found or not signed in at start, its stand-in answers the clash. The same
  part fills `LandingCheck` with the runners (ADR-0055); without `claude`, its
  stand-in checks nothing. The merge agent, the setup line, what
  `[after_landing]` names and the supervising agent are all that runs code
  from the repository.
- The server keeps its data, and a bare copy of the repository that only the
  git part reads and moves, in `<git folder>/landfall` of the clone it runs
  in, so the person's own branches never move. At each start the copy's
  shared branch is brought level with the remote's (ADR-0026).
- `landfall.toml`, at the top of the repository and read from the shared
  branch by the agents' helpers, holds the checks, and is an input of
  every check. The server reads its `[after_landing]` table from each landing.
- The server's own options are those typed after `start`, else those kept in
  `server.json` in the clone, else the defaults. A running server sees that
  file change and starts again with it once idle (ADR-0075).
- The owner's commands are on `landfall-server`: `start`, `start --stay-up`
  and `stop`, which run it from a Mac launch agent or a systemd user service, `init`,
  which writes `landfall.toml` (ADR-0026), `watch`, which shows what the
  server is doing (ADR-0072), and `config`, a screen that changes the server's
  options and lands changes to `landfall.toml` on the shared branch (ADR-0075).
- On the agent's machine, `landfall helper` runs in the agent's clone on its
  work branch, keeps the mirror, and gives folders cloned from it (ADR-0025).
- Each agent's open work outlives a restart of the server (ADR-0015).
- "Start work" is refused, with what to do, while a program sits inside the
  agent's folder, so the folder is never taken down under it (ADR-0018).
- Landfall is installed and updated with Homebrew, or from a released download
  by `install.sh` (ADR-0016). A running server sees its program replaced and goes
  on as the new one, in the same process, once idle (ADR-0074).
  A version tag's release run builds and tests on Linux x86_64 and Mac arm64
  and publishes the programs it tested.
