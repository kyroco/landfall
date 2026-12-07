# ADR-0013: The five requests are MCP tools through `landfall mcp`, which talks to the helper as the command line does

## Status

Accepted, December 7, 2026 (LAND-14).

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added. The tools are a second way to the helper beside the command line, not a second front door on the server.
- **R3 (one way in and out of each body of data)**: conforms. The tools reach nothing but the helper's socket, through the same `client::ask` the command line uses.
- **R4 (the simplest thing that meets the results)**: conforms. A few lines of JSON over standard input and output, no MCP library, and no new request or answer.

## Context

Agents are Landfall's only users, and an agent works best with tools it can
call. LAND-13 gave the five requests a command line that talks to the helper
beside the agent. LAND-14 offers the same five as MCP tools, with the same
answers, and adds no request.

## Options Considered

- **The helper itself serves MCP over HTTP on the agent's machine.** The
  agent's client would need an address, and the helper a second listener and
  the newer MCP transport. Not chosen.
- **The helper serves MCP over its standard input and output.** The agent's
  client would then start and stop the helper, which must keep running to
  serve the agent's folder. Not chosen.
- **A small program, `landfall mcp`, that the agent's client starts, speaks
  MCP over standard input and output, and hands each tool call to the helper
  over its socket, answering in the command line's own words.** Same answer
  by construction, and nothing new on the helper or the server. Chosen.
- **An MCP library (such as rmcp).** It pulls in an async runtime for five
  tools with plain text answers. Not chosen.

## Decision

1. `landfall mcp [--socket <path>]` speaks MCP over standard input and
   output, one JSON message per line. It finds the helper the same way the
   command line does: `--socket`, then `LANDFALL_HELPER`, then
   `~/.landfall/helper.sock`. It builds on Linux and Mac like the five
   commands.
2. It answers `initialize`, `ping`, `tools/list` and `tools/call`. It speaks
   MCP 2024-11-05, 2025-03-26, 2025-06-18 and 2025-11-25, and answers with
   the version the client asked for when it is one of those, else the newest.
   Any other request gets the JSON-RPC "no such method" error, and a
   notification gets no answer.
3. The tools are `start_work`, `run_check` (an optional `name`; none runs
   every check), `done`, `state` and `wait_for_news`. Each sends the same
   `Ask` to the helper with `client::ask` and answers with the text
   `client::render` gives the command line, as one text item. `isError` is
   true exactly when the command line would end with a code other than 0, so
   a failed check, a clash, a refusal, a wrong token and a missing helper are
   errors, each opening with the same one sentence of what happened and what
   to do next.
4. Each tool call runs on a thread of its own, so a wait for news does not
   hold up the agent's other calls.
5. Adding it to an agent's client (for Claude Code, `claude mcp add landfall
   -- landfall mcp`) belongs to the install issues.

## Rationale

The words an agent gets are decided in one place, `client::render`, so the
tools and the command line cannot drift apart. MCP over standard input and
output is a line of JSON in and a line out, which needs no library.

## Architecture Alignment

- **The core and its points**: conforms. `FrontDoor` keeps one fill, `WebDoor`; the tools reach it only through the helper.
- **One way in and out of each body of data**: conforms. The tools touch no body of data; the helper's socket is their only way in.
- **The rules the architecture review holds**: conforms. `crates/door/src/mcp.rs` names no part, and only `crates/landfall` starts it. Tests go through `landfall mcp` as an agent's client does, on SHA-1 and SHA-256 repositories.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: On a SHA-1 and a SHA-256 repository, an agent makes all five
  requests as MCP tools against a real server and helper, and `tools/list`
  names the five.
- AC-2: A request as a tool and on the command line give the same words, and
  the tool marks an error exactly when the command line ends with a code
  other than 0.
- AC-3: A tool call with a token taken away, or with no helper, opens with
  one sentence saying what happened and what to do next.

## You Are Done When

- AC-1 to AC-3: `crates/landfall/tests/command_line.rs` passes on Linux. Each
  agent there makes its requests as tools on one format and on the command
  line on the other, held to the same expected words.

## Falsifiability

If an agent's client gives up on `wait_for_news` before the server's wait
limit (30 seconds) ends, the wait is shortened for tools, with the measured
limit of that client.
