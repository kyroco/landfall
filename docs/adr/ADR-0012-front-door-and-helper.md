# ADR-0012: The server takes the five requests over HTTP with a name and token per agent, and reaches each agent's folder through its helper, which asks for calls

## Status

Replaced by ADR-0026, December 12, 2026 (LAND-35): the web door and the helper that talks to a server are gone; work comes in through the remote (ADR-0024, ADR-0025).

The token per agent is replaced by one server token, ADR-0020 (December 9, 2026).

Decision 9's rule that no file's content goes into a log has one exception since December 28, 2026, ADR-0058 (LAND-119): when a setup line fails, the server's own log keeps the last lines it printed.

Accepted, December 7, 2026 (LAND-13).

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core still depends on nothing but Rust's standard library. Its state answer gains the asker's landings since it started and the other agents with open work, which the flow already kept.
- **R2 (every job is a declared point with a stand-in)**: conforms. One type fills each point: `WebDoor` fills `FrontDoor`, and on the server `HelperFiles` fills `AgentFiles` and `HelperChecks` fills `CheckRunner`, each by handing calls to the agent's helper through the link to the helpers, a piece of its own that the front door is handed and does not own. No point is added.
- **R3 (one way in and out of each body of data)**: conforms. The agents and their tokens are a new body of data, one file, reached only through `crates/door/src/agents.rs`. The helper's copy of the repository is the folder part's, reached only through `AgentFiles`. The agent's folder is a git repository, so the pack of its new commits is made by the git part, the part that makes every pack of commits; `AgentFiles` is not a second way to it.
- **R4 (the simplest thing that meets the results)**: conforms. Plain HTTP and JSON, one request that waits for calls, two programs, and no new point.

## Context

Until LAND-13 every request came from a test inside the server's own
process. A real agent runs on another machine (a cloud container) and reaches
the server, on Robert's MacBook Pro, through one HTTPS address (a Cloudflare
Tunnel). The brief says each agent has its own name and token, the helper
runs beside the agent and serves its folder and checks, and the server asks
that helper to run a check at landing and waits for the answer. A cloud
container cannot be reached from outside, so the server cannot call it.

## Options Considered

- **The server calls the helper at an address of its own.** The agent's
  machine is behind the cloud's network and takes no calls in. Not chosen.
- **A two-way stream (WebSocket) between helper and server.** Works, but adds
  a protocol and a library for what one waiting request does. Not chosen.
- **The helper asks the server for calls with a request that waits up to 20
  seconds, answers each call on a thread of its own, and posts the answer
  back.** Plain HTTP through the tunnel, the agent's machine is never
  reached, and a long check never holds up a quick call. Chosen.
- **The command line talks to the server itself.** It would need the token
  and the server's address in every command, and "I am done" needs the
  commit the folder was given, which only the helper knows. Not chosen: the
  command line talks to the helper over a socket on the same machine, and the
  helper holds the address and the token.

## Decision

1. Two programs, built from `crates/landfall`, each carrying only the parts it
   uses. `landfall-server` is the server. `landfall` is the program on the
   agent's machine: `landfall helper` runs beside an agent, and the five
   requests are `landfall start`, `landfall check [<name>]`, `landfall done`,
   `landfall state` and `landfall wait`. That crate is the only one that
   names the parts; each program picks its parts once. The helper needs the
   folder part, so it is in the Linux build only; on a Mac it says so in one
   sentence.
2. The front door is `crates/door`. The server listens for HTTP (the tunnel
   gives HTTPS). Every request carries the header `Landfall-Agent` with the
   agent's name and `Authorization: Bearer` with its token; the server
   refuses it unless that token is that agent's, before it reads the body.
   Before even that, a request whose body claims more than 1 GB, far above
   any pack of an agent's work, is refused unread and its connection closed,
   since the server is reached at a public address and anyone can send one;
   a body sent in pieces is cut off at the same size. The HTTP library is
   tiny_http 0.12.0, pinned exactly and kept in `vendor/tiny_http` as
   published on crates.io with one change, in `src/util/equal_reader.rs`:
   tiny_http throws away an unread body by first allocating a buffer the
   size the request claims, so one request with no token and a huge
   claimed size stopped the whole server; the change drains it with a
   small fixed buffer, and reads no more than 8 MB of it, so a refused huge
   body is not read to its end: what follows does not parse as a request,
   and the connection closes. (A `Connection: close` set on the response
   is ignored by tiny_http, so it cannot do this.) The maintained fork `tiny_http_dh` (one publisher,
   Danny Heijl) has the same fix, but at 0.12.4 it also changes about 1,100
   lines (a new thread pool, TLS, logging on by default), too much to read
   and vouch for in a program that faces the network and holds the tokens.
   Moving to a newer tiny_http means reading its difference first and
   carrying the change over if it is still needed.
3. Tokens are kept in the file `agents` in the server's data folder, one line
   per agent: its name and the SHA-256 of its token. The file is read on every
   request, so a token taken away is refused at once. `agents::add` and
   `agents::take_away` are the one door to it; the owner's commands (LAND-15)
   call them, and so do the tests.
4. The command line sends one request to the helper over a Unix socket and
   writes the answer as plain text. Exit code 0 means it did what was asked,
   1 means the answer reports a problem with the work (a failed check, a
   clash, a refusal), and 2 means the request did not get through. Every
   problem opens with one sentence saying what happened and, after a
   semicolon, what to do next. When the server could not do a request, the
   reason it gives (such as a landfall.toml that cannot be read) follows on
   lines of its own, and a start that failed after the folder was made names
   the folder.
5. "I am done": the helper asks the git part, opened on the folder, for the
   pack of the commits the folder holds since the commit the server gave it,
   and sends the pack with the request. A folder with no new commits is
   refused on the agent's machine. The helper notes the folder it gave and
   that commit in the file `.given-<agent>` under the folders' root, so a
   helper started again can still hand the work in; the folder part serves
   a checkout an earlier helper left again, first letting go of a mount
   nobody serves.
6. The link to the helpers (`crates/door/src/link.rs`) queues each call for
   the helper of the agent it names. `HelperFiles` fills `AgentFiles` (give,
   handed in, content) and `HelperChecks` fills `CheckRunner` through it. The
   front door only passes the helpers' requests to it, after the same check
   of name and token. A helper that has not asked for calls in 45 seconds is
   gone, and a call to it fails at once. A new helper for the same agent
   takes over, and the old one stops and says so. A helper opens its socket
   before it says hello, so one that cannot serve (its socket cannot be
   opened, or a helper already answers there) stops without taking over. When the server started
   again and knows no helper, it answers so, and the helper says hello again
   and goes on, and each agent's open work outlives the restart (ADR-0015). A helper whose token was taken
   away keeps running, so each request the agent makes is told why it is
   refused and what to do.
7. The agent's machine cannot clone the server's repository, so the folder
   part gains `LinuxFolders::from_packs`: its folders are cloned from a bare
   copy of the repository under the folders' root, one copy per agent, fed
   only by the packs the server sends. The server remembers, for each helper, the newest commit
   whose history it sent, and sends only what that helper lacks. At landing
   it sends its own pack instead of the flow's, because the flow's pack
   assumes the helper holds the shared commit the work was merged onto, which
   a helper that started before other landings does not.
8. "What is the state" answers the shared branch's newest commit, the
   asker's open work (the commit it started from and how many landings came
   since), every other agent with open work and the checks the asker was told
   it shares with it, and how GitHub's copy stands.
9. The server and the helper log one line per request and per call: who,
   what kind, and how it ended. No token, no path, nothing a check printed,
   no fault's words (they can quote a file) and no file's content goes into
   a log.
10. An agent with a token is trusted to report check results, and results
    are shared by every agent, so a token is given only to an agent its
    owner trusts, and taken away to stop one. Nothing checks a result a
    helper reports (foreman ruling, LAND-13).

## Rationale

A request that waits is the plainest way through a tunnel to a machine that
takes no calls in. Keeping the token beside the helper means the agent's
commands carry nothing secret, and the name with the token makes acting as
another agent fail even with its token. Packs are already how commits cross
between the parts (ADR-0002, ADR-0007), so the helper's copy of the
repository is built from them with nothing new to carry.

## Architecture Alignment

- **The core and its points**: conforms. `FrontDoor` gets its first real part, `WebDoor` in `crates/door`; `AgentFiles` and `CheckRunner` get a server-side fill each in the same crate, beside the link to the helpers they share, so a second front door (MCP tools, LAND-14) can stand beside or replace the web door without them.
- **One way in and out of each body of data**: conforms. The agents file is reached only through `agents.rs`; the helper's copy of the repository only through the folder part; the agent's commits only through the git part.
- **The rules the architecture review holds**: conforms. `crates/door` names no part: the helper gets its parts as trait objects and a way to open the git part from `crates/landfall`. Each of the two programs carries only the parts it uses. Tests go through the command line, against a real server and real helpers, on SHA-1 and SHA-256 repositories.

Builds: Linux x86_64 and Mac arm64. The server and the five commands build
on both; the helper runs on Linux only, as the folder does.

## Acceptance Criteria

- AC-1: On a SHA-1 and a SHA-256 repository, an agent with its own helper
  starts work, runs a check, waits for news, sees the state, and lands, all
  on the command line; a second agent whose helper started before that
  landing lands after it, with its check run on the merge. A helper started
  again hands in the work of the one before it, and helpers go on after the
  server starts again.
- AC-2: No token, a wrong token, the other agent's token and a token taken
  away are refused and change nothing, and the other agent keeps working.
- AC-3: Each problem answer opens with one sentence saying what happened and
  what to do next.
- AC-4: No log of the server or a helper holds a token or a file's content.

## You Are Done When

- AC-1 to AC-4: `crates/landfall/tests/command_line.rs` passes on Linux.

## Falsifiability

Looking up a check the agent asks to run reads each of its inputs from the
helper, one call each. If that makes "run a check" slow through the tunnel
on a real repository, the lookup is revisited with the measured time, for
example by asking for many paths in one call.
