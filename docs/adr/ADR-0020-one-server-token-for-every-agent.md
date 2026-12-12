# ADR-0020: One server token that every agent sends with a name of its own

## Status

Replaced by ADR-0026 as well, December 12, 2026 (LAND-35).

Replaced by ADR-0023, December 9, 2026: Landfall's own token is gone, and the machine key at Cloudflare is the only key.

Accepted, December 9, 2026 (LAND-26).

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core does not change.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point changes.
- **R3 (one way in and out of each body of data)**: conforms. The server's token is one file in the data folder, reached only through `crates/door/src/token.rs`, which takes the place of `agents.rs`.
- **R4 (the simplest thing that meets the results)**: conforms. One token in place of a token per agent, and a request's name taken as given.

## Context

Landfall 0.1.2 gave each agent its own token, so setup asked Robert to paste
six tokens into the cloud settings. Robert, December 9, 2026, 6:42 AM
Eastern: "this is not scalable, if we want to have N numbers of agents, we
need to create a bunch of tokens every time, put them in the file then what?
poor design". 6:43 AM Eastern: "look it's a per machine connection. it's
simple. don't make this hard. We setup a server token once that the server
hands out. The server knows this token can connect. I add it to the settings
file and all the agents use it, each agent passes the token along with its
name".

## Options Considered

- **A token per agent, all pasted at once.** Still one more token for every
  agent added. Not chosen.
- **One token for the server, and the agent's name as it says.** Chosen.

## Decision

1. The server keeps one token, as its SHA-256 hash in the file `token` in its
   data folder. `landfall-server new-token` makes it, or makes a new one in
   place of the old, which is refused from the next request on. `add-agent`
   and `remove-agent` are gone.
2. A request is let in when its `Authorization: Bearer` token is the server's
   and its `Landfall-Agent` name fits the name rules (letters, digits, `-` and
   `_`, starting with a letter or digit). The headers do not change, so a 0.1.2
   helper works with the new token.
3. Setup makes the token only when the server has none, puts it on the
   clipboard once as the line `LANDFALL_TOKEN=<token>`, and never prints it.
   Making it puts away the per-agent `agents` file of 0.1.2.

## Rationale

Every holder of a token was already trusted to report check results (ADR-0012).
One token changes who can act under which name, not who gets in: any holder
may now act under any name, and shutting out one agent alone is no longer
possible. The foreman accepted both on December 9.

## Architecture Alignment

- **The core and its points**: conforms. No change.
- **One way in and out of each body of data**: conforms. `token.rs` is the only reader and writer of the token file.
- **The rules the architecture review holds**: conforms. The tests go through the command line, the five requests and setup.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: Setup on a new Mac makes one token, puts it on the clipboard as `LANDFALL_TOKEN=<token>`, and never prints it; run again, it keeps it.
- AC-2: Agents with any fitting names and the one token are let in; a missing or wrong token is refused.
- AC-3: `new-token` refuses the old token at once, and leaves the new one in a file only the owner may read, never on screen.
- AC-4: Setup on a Mac set up by 0.1.2 makes the one token and puts away the per-agent tokens.

## You Are Done When

- AC-1 to AC-4: `crates/landfall/tests/setup.rs` and `crates/landfall/tests/command_line.rs` pass on Linux and Mac.

## Falsifiability

If two agents give the same name by mistake, they share open work and news.
The foreman gives each worker its issue key as its name; if clashes happen,
the helper picks a name of its own.
