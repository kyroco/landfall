# ADR-0017: The server answers every request within 20 seconds, the helper asks again until the answer comes, and a lookup reads its paths in one call

## Status

Replaced by ADR-0026, December 12, 2026 (LAND-35): there are no requests to a server to answer.

Accepted, December 7, 2026 (LAND-22).

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core still depends on nothing but Rust's standard library. It only asks its points for many paths at once.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added. `AgentFiles` gains `contents` and `ResultStore` gains `paths`, each with a body that works for every part already written, so the stand-ins are unchanged and still run the flow.
- **R3 (one way in and out of each body of data)**: conforms. The paths a check read are still read only through the results part, and an agent's folder only through `AgentFiles`. The answers the server keeps for a little while live only in the front door's memory.
- **R4 (the simplest thing that meets the results)**: conforms. Plain HTTP requests as before, one number per request so it is done once, and no new library, protocol or file.

## Context

Cloud agents reach the server through a Cloudflare Tunnel, which ends any
request the server has not begun to answer within 100 seconds. "Run a check"
and "I am done" each held one request open until the checks finished, and a
full run of Masthead's 57 checks took 529 seconds. A lookup with every check
already known also asked the agent's helper for one path at a time, 913 calls
for 798 paths in the test, each a trip over the internet; ADR-0012 named that
cost as the thing that would prove its lookup wrong. Robert: "I want it done
correctly", so a connection lost partway must not lose the answer or run the
work twice.

## Options Considered

- **Live with Cloudflare's limit by keeping checks short.** A long enough
  check passes any limit, and a check's length is the repository's, not
  Landfall's. Not chosen.
- **Stream the answer slowly (send a byte every few seconds).** Cloudflare
  waits for the first byte only, but a lost connection still loses the
  answer, and the reply's form changes. Not chosen.
- **The server answers within a set time that the work goes on, and the
  helper asks again with the request's number until the answer comes.** The
  same pattern the helper already uses to ask for calls. Chosen.
- **For the lookup, ask the helper for each check's paths in one call.** Still
  57 calls for Masthead. Not chosen.
- **For the lookup, ask the results part for every path every remaining check
  read, and ask the helper for all of them in one call.** Chosen.

## Decision

1. The helper gives each of the five requests a ticket of its own (the time
   in nanoseconds and a count). The server does a ticket's request once, on
   the request's own thread, and answers within 20 seconds (`HOLD`): with the
   answer if it came, or with status 202, "the work goes on". The helper then
   asks `/answer` with the ticket, and each ask again waits up to 20 seconds.
   The command line and the MCP tools still see one call that hands back the
   result.
2. When the helper loses the server partway through a request, it tries again
   each second, for up to two minutes, with the same ticket. A request the
   server already has is not done again: the helper gets its answer. An
   answer is kept for ten minutes after it came. A ticket the server does not
   know, as after it started again, is answered 410, and the agent is told to
   ask again.
3. A call the server hands a helper stays with the server until the helper
   answers it. Each ask for a call names the calls the helper holds, and the
   server hands out the first one it does not, so a call whose handing out was
   lost with a connection is handed out again and a call the helper holds is
   never run twice. The helper tries an answer again through a lost
   connection the same way as a request, and an answer that comes twice is
   dropped the second time. The server waits 150 seconds for a helper that
   stopped asking for calls before it gives a call up, longer than the
   helper's two minutes of trying, so an answer that comes back within them
   is still taken. A call that names many paths' contents waits only 5
   seconds, since a folder answers it in well under one. A helper that let
   one pass unanswered is asked no more such calls until it asks for calls
   again, and the flow asks every other agent's folder at once, so other
   agents' machines that just dropped off delay one request by about 5
   seconds in all, and the requests after it not at all.
6. A helper names the form of the calls it reads (`WIRE`) when it says hello,
   and the server refuses one that names another, as every helper of the
   release before this one does, in one sentence saying to install the same
   version on both. A helper that cannot read a call would otherwise be
   handed it again and again, and the request waiting on it would never
   answer.
4. Every request the agent's machine makes is now answered within 30 seconds:
   asks for an answer and for a call within 20, and a wait for news within 30.
   The helper treats 60 seconds with no answer as a lost connection.
5. Before looking up the checks of "run a check", the flow asks the results
   part for every path a lookup of each remaining check would read
   (`ResultStore::paths`), and asks the agent's folder for all of them in one
   call (`AgentFiles::contents`, the call `name many paths' content`). After a
   check runs, which may change the folder, it asks again for the checks
   still to look up. Telling agents that they change the same files also asks
   each other agent's folder in one call.

## Rationale

Answering within a set time and asking again is how the helper already gets
its calls through the tunnel, so it adds no new kind of request. The ticket
makes a request safe to send again, which is the one place a request repeats
(R4 and P2 in Kyroco's terms): a connection lost at the wrong moment. The
lookup reads all its paths in one call because the time lost through the
tunnel is the number of trips, not the number of paths.

## Architecture Alignment

- **The core and its points**: conforms. The flow asks two existing points
  for more at once; no point is added and the core names no part.
- **One way in and out of each body of data**: conforms. The results file is
  read only by `crates/results`, the agent's folder only through
  `AgentFiles`, and the kept answers only by `crates/door/src/server.rs`.
- **The rules the architecture review holds**: conforms. Tests go through the
  command line and MCP tools, against a real server, real helpers and a
  stand-in for Cloudflare that cuts off any request waiting longer than 25
  seconds and loses every connection for a while, on SHA-1 and SHA-256
  repositories.

Builds: Linux x86_64 and Mac arm64, unchanged.

## Acceptance Criteria

- AC-1: A check that sleeps longer than the stand-in lets a request wait
  passes, on the command line and as an MCP tool, and the stand-in cut off no
  request.
- AC-2: "I am done" with work whose landing runs that check lands, and the
  stand-in cut off no request.
- AC-3: With the connection lost while the check runs and while the landing
  is decided, the agent still gets its answer, and the
  check ran once each time.
- AC-4: With 57 checks reading 798 paths all already known, "run every check"
  answers in under 10 seconds with at most three calls to the helper.
- AC-5: A helper that loses its connection for over a minute as a check
  ends still hands its result back, and the check is not run again.
- AC-6: A helper of the earlier release is refused at hello in plain words.

## You Are Done When

- AC-1 to AC-6: `crates/landfall/tests/command_line.rs` passes on Linux.

## Falsifiability

If a real run through the tunnel still takes long to answer known checks,
the number of calls was not the cost; measure where the time goes before
changing the lookup again. If agents are told "ask again" after a server
restart often enough to matter, the kept answers belong in a file.
