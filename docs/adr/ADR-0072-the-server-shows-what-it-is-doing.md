# ADR-0072: The server keeps what it is doing in memory, and `landfall-server watch` asks it on a socket

## Status

Accepted, December 29, 2026 (LAND-65).

Revised December 29, 2026 (LAND-160): decision 2 has one exception. The board
holds the names of the tests there is no result for, each with why. For a test
that cannot run on the server's machine that is the reason its command gave in
the line ADR-0055 decision 3 names, at most 80 characters of it, with no
control characters. It is in the runners' memory beside the store too, so a
restart keeps it, and never in the log, a note or anywhere else on the remote.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core gains a point and plain values, and still depends on Rust's standard library only.
- **R2 (every job is a declared point with a stand-in)**: conforms. `Board` is the point, and `StandInBoard`, which keeps nothing, is its stand-in.
- **R3 (one way in and out of each body of data)**: conforms. Parts tell the board and never read it. `watch` reads it only by asking the server.
- **R4 (the simplest thing that meets the results)**: conforms. No file, no table, no port and no timer in the server.

## Context

Robert, December 29, 2026: "what I want to see is what is happening inside the
landfall server. how many workers, helpers, merge agents, what they're doing,
what's been done in the last n minutes". He asked for a command line view in
Rust, with color, and the server may be a Linux machine in the cloud.

The server's log has sentences for a person, and a reworded sentence would
break anything that reads it. The remote holds only results. The supervising
agent's helpers were not visible to the server at all: it read one answer when
the agent ended.

## Options Considered

- **A web page.** Not chosen: a server in the cloud has no screen, and a page
  would need a port and a sign-in.
- **Read the remote.** Not chosen: it knows what landed, not what the server is
  doing.
- **Read the log.** Not chosen: its sentences are for people and change.
- **A file the server writes on each step.** Not chosen: a file stays after the
  server dies, so the reader could not tell a quiet server from a dead one.
- **Ask the running server on a Unix socket.** Chosen. A server that ended does
  not answer, and SSH already brings a terminal to a machine in the cloud.

## Decision

1. The core declares `Board`. The flow, the merge agents, the runners, the
   supervising agent and its helpers tell it when a job begins, its latest
   step, and when it ends, and what was done. Telling the board can never make
   work fail.
2. The board holds names, steps and times: branches, paths, the names of tests
   and the numbers of reds. It never holds what a file says, what a test
   printed or what an agent wrote.
   A run that could not start is shown without its reason when that reason
   quotes the setup agent's line, which is in the server's log.
3. The server keeps the board in memory, with the last 5000 things done. It
   starts empty after a restart.
4. The server answers the whole board as JSON on a Unix socket in
   `~/.landfall/servers`, a folder only the owner can open, named by the
   repository's address. `landfall-server watch` finds it by the address of the
   clone's remote, so any clone or worktree on the machine works. The JSON is
   between two programs of one release and is no promise to anybody else.
5. `watch` asks once a second and draws with the terminal's own color codes. It
   drops control characters from every name, since anyone who can push a branch
   chooses its name. Where its output is no terminal it prints once, with no
   color.
6. The supervising agent is started with `--output-format stream-json`, as the
   merge agent is, so the server hears each step of it and of its helpers. Its
   answer is the last line of that.
7. The board is a module of the server program and not a crate. A crate's first
   version on crates.io must be published by a person, and only this program
   uses it.

## Consequences

- An owner sees what the server is doing, how many of each kind of agent run,
  and what was done lately, on the machine or over SSH.
- Agents on other machines are seen only once they hand work in.
- The history is lost at a restart. The log still has it.
- A change in how Claude Code writes its steps can make a step or a helper
  missing from the screen. It cannot stop the agent's work.
