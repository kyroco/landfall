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
   shared branch without a checkout. For every check it looks up whether a
   result is kept for that check with exactly the inputs the merged files
   give. Only a check with no kept result runs, on the merged files, on the
   machine of the agent that said it was done.
4. When every check is known and passing, the shared branch moves, only if
   nobody moved it in between (if someone did, Landfall merges onto their work
   and looks again). The landing is a merge commit, so the agent's own commits
   keep their ids. When the work clashes or a check fails, the shared branch
   does not move and the agent is told.
5. Each landed change is copied out to GitHub.

The agent can also ask **what is the state** and **wait for news**. The five
requests are `Request` in `crates/core/src/flow.rs`, and `Flow::handle`
answers each one.

## Two programs, one code base

- **The server** keeps the repository and the results of checks, and is the
  only thing that moves the shared branch.
- **The helper** runs beside each agent, on the agent's own machine. It serves
  the agent's folder, runs the agent's checks there, and tells the server what
  each check read and whether it passed.

Both are built from `crates/landfall`, the only crate that names the parts,
as two programs that each carry only the parts they use: `landfall-server`
is the server, and `landfall` is the agent's side, where `landfall helper` is
the helper and the five requests are `landfall start`, `check`, `done`,
`state` and `wait`, which talk to the helper on the same machine (ADR-0012).
`landfall mcp` offers the same five as MCP tools to an agent that starts it
(ADR-0013).
The helper asks the server for calls with a request that waits, so the
agent's machine is never reached from outside. No request waits longer than
30 seconds, so none is cut off by the tunnel: the server answers within 20
seconds that the work goes on, and the helper asks again with the request's
ticket until the answer comes (ADR-0017).

## The core and its points

The core is `crates/core`. It knows only the flow and names no part (R1). Each
job it hands out is a point, a trait in `crates/core/src/points.rs`, and each
point has a stand-in in `crates/core/src/stand_in.rs` that keeps everything in
memory (R2). The flow takes its parts as one `Parts` value, so whatever builds
the program chooses each part, and the core never does.

| Job | Point | First real part | Its issue |
|---|---|---|---|
| Doing the git work | `GitWork` | A Rust git library (gitoxide), on SHA-1 and SHA-256 | LAND-3 |
| Copying landed work out | `CopyOut` | A push to GitHub | LAND-7 |
| Keeping the results of checks | `ResultStore` | One SQLite file on the server | LAND-4 |
| Giving an agent its files | `AgentFiles` | A folder on Linux that the helper serves file by file: `crates/folder` (ADR-0004) | LAND-2 |
| Running a check | `CheckRunner` | On the agent's own machine, through the helper: `crates/checks` (ADR-0007) | LAND-5 |
| Keeping an agent's news | `NewsDesk` | One SQLite file on the server; the core answers open waits | LAND-8 |
| Keeping each agent's open work | `WorkBook` | One SQLite file on the server: `crates/work` (ADR-0015) | LAND-20 |
| Taking requests from agents | `FrontDoor` | Five requests over HTTP, each with an agent's name, carried by the helper from the command line or from MCP tools: `WebDoor` in `crates/door` (ADR-0012, ADR-0013); or hand-ins on agents' branches of the repository's remote, answered there: `RemoteDoor` in `crates/door/src/remote.rs` (ADR-0024) | LAND-13, LAND-14, LAND-33 |

A real part is a crate of its own under `crates/`. It depends on the core and
fills one point. Adding, removing or swapping a part changes no line of the
core.

## One way in and out of each body of data

| Body of data | Its door | What it hands back |
|---|---|---|
| The repository's files, commits and branches | `GitWork` | Commit ids, content ids, the bytes of a file at a commit, a merge or a clash, a move or "someone moved it", a git pack of commits, a count of landings, the commit the copy out last held; it takes an agent's commits in as a git pack |
| The results of checks | `ResultStore` | Passed or failed with the paths that run read (and for a failure what it printed last), or unknown, for a check and its inputs; every kept result as the bytes of one file (`export`) |
| The news kept for each agent | `NewsDesk` | The agent's news, oldest first, taken once |
| Each agent's open work | `WorkBook` (`crates/work`) | Every agent's open work as last kept: where it started, the landings since, the checks it shares |
| An agent's folder and the checkout behind it | `AgentFiles` (`crates/folder`) | The folder's path, the commit handed in, the content id and bytes of a path in it now, and what a run read; it takes a merge in as a git pack. The folder is a git repository, so the pack of an agent's new commits comes from the git part (`GitWork`) opened on it, not from here |
| The door's copy of the remote (`remote.git` and the landing checkouts under `landing/` in the server's data folder) | `crates/door/src/remote.rs` | The work each agent handed in; it fetches hand-ins, writes answers and the results commit, and pushes them with the shared branch (ADR-0024) |
| The machine key and the lock's settings (`machine-key` and `lock.toml` in the server's data folder) | `crates/landfall/src/bin/landfall-server/lock.rs`, which `setup` and `start` call | The lock for an address, if this Mac holds it; it makes or mends the lock in Cloudflare, and proves it holds (ADR-0022) |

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
  repositories in SHA-1 and SHA-256. One command checks everything:
  `cargo test --workspace --locked`.
- **Simplest thing.** A point exists only for a job in the brief. No machinery
  for a case that has not happened (R4).

## Where the code is behind this page

- `GitWork` has a real part, `crates/git` (ADR-0002), `ResultStore` has
  one, `crates/results` (ADR-0003), `AgentFiles` has one, `crates/folder`
  (ADR-0004), `CopyOut` has one, `crates/github` (ADR-0006), and
  `CheckRunner` has one, `crates/checks` (ADR-0007), and `NewsDesk` has
  one, `crates/news` (ADR-0009), and `WorkBook` has one, `crates/work`
  (ADR-0015). `FrontDoor` has one, `WebDoor` in
  `crates/door` (ADR-0012). On the server, `HelperFiles` fills `AgentFiles`
  and `HelperChecks` fills `CheckRunner` in the same crate, one type each,
  by handing each call to the agent's helper through the link to the
  helpers, which the front door is handed and does not own. The same five
  requests are MCP tools through `landfall mcp`, which hands each call to the
  helper as the command line does and answers in the same words (ADR-0013).
- With `landfall-server serve --remote <name>`, the door is the repository's
  remote (ADR-0024). Agents hand work in by pushing their own branch with a
  hand-in commit on top, and the server asks the remote every 2 seconds,
  lands each hand-in, and pushes the answer to `refs/landfall/answers/<branch>`
  with the shared branch, and the kept results to `refs/landfall/results`.
  It signs in as the machine's git does. On the server, `HandIns` fills
  `AgentFiles` and `ReportedChecks` fills `CheckRunner`, which runs nothing:
  the server never runs a command or any code from the repository. A check
  the agent reported that has no kept result for the merge is answered
  "run these checks on top of shared commit X", and the agent runs them on
  its own machine and hands in again.
- Settings live in two files (ADR-0014). `landfall.toml`, at the top of the
  repository and read from the shared branch, holds only the checks, and is
  an input of every check. The server's own settings (the branch, the address
  it listens at, the GitHub repository it copies to) live in `settings.toml`
  in the server's data folder, `<git folder>/landfall` by default, so they are
  no check's input; a flag wins over that file. The key for GitHub is only
  ever read from the machine setting `LANDFALL_GITHUB_TOKEN`. The owner's
  commands are on `landfall-server`: `serve`, `init`,
  `setup`, which makes a Mac serve a GitHub repository with one line, and
  `stop` and `start`, which turn what setup made off and on (ADR-0019,
  ADR-0020, ADR-0021).
- "I am done" carries the agent's commits as a git pack, which the helper
  asks the git part for, and the flow takes in before the merge (ADR-0005,
  ADR-0012).
- An agent's folder on its own machine is made from packs the server sends
  (`LinuxFolders::from_packs`). Bringing newer shared commits into a folder
  that is already open is not built: after a clash, the agent starts work again.
- Each agent's open work outlives a restart of the server (ADR-0015).
- "Start work" is refused, with what to do, while a program sits inside the
  agent's folder, so the folder is never taken down under it (ADR-0018).
- Landfall is installed from a released download by `install.sh`, and an
  agent's machine connects with `landfall connect`, which starts the helper
  in the background and adds the MCP tools to Claude Code (ADR-0016). A
  version tag's release run builds and tests on Linux x86_64 and Mac arm64
  and publishes the programs it tested.
