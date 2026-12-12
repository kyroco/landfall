# ADR-0021: Stop and start Landfall on the Mac with one command each

## Status

Replaced by ADR-0026, December 12, 2026 (LAND-35): `serve --stay-up` and `stop` take the place of these.

Accepted, December 9, 2026 (LAND-28).

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core does not change.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point changes.
- **R3 (one way in and out of each body of data)**: conforms. Only the owner's commands on `landfall-server` touch the launch agents, as setup already did.
- **R4 (the simplest thing that meets the results)**: conforms. Two commands over the launch agents setup already writes, and nothing new kept.

## Context

Robert, December 9, 2026, 6:53 AM Eastern: "how do I shut the server down",
then "k you need to make a script for start and stop". Setup starts the
server and the tunnel as two launch agents that run at each login, so
taking them down by hand took two `launchctl` lines and moving two files.

## Options Considered

- **A shell script next to the program.** Landfall is Rust only, and it is
  a second file to install. Not chosen.
- **`landfall-server stop` and `landfall-server start`.** Chosen.

## Decision

- `stop` takes the tunnel down first, so no request reaches a server going
  away, then the server. It moves both launch agent files to `~/landfall/off`,
  so neither starts at the next login.
- `start` moves them back (they may be in `~/landfall/off` because `stop` or
  the owner's own hands put them there), starts the server, then the tunnel,
  and checks the address answers, as setup does at its end.
- Both find the repository from the launch agents setup made. Only when
  setup serves more than one on the Mac does the owner name it, such as
  `landfall-server stop masthead`.
- Running setup again starts both, and drops any copy left in
  `~/landfall/off`.

## Rationale

The program is already on the Mac and already writes the launch agents, so
it knows their names and where the tunnel points; a script would have to
learn both again. Moving the files aside is how launchd is told not to start
something at login without editing it.

## Architecture Alignment

- **The owner's commands**: conforms. `stop` and `start` join `serve`,
  `init`, `new-token` and `setup` on `landfall-server`.
- **The rules the architecture review holds**: conforms. The test goes
  through the command line, with stand-ins for launchctl as setup's test has.

Builds: Mac arm64 (the commands use launchctl); they build on Linux x86_64
too, where they find no launch agents.

## Acceptance Criteria

- AC-1: After `stop`, the tunnel was stopped before the server, the server
  does not answer, and neither launch agent file is where launchd starts it
  at login.
- AC-2: After `start`, the server was started before the tunnel, the server
  answers, both files are back, and the output says whether the address
  answers.

## You Are Done When

- AC-1 and AC-2: `crates/landfall/tests/setup.rs` passes on Linux and Mac.
- Not done here: a check through the Cloudflare lock (LAND-27 changes what
  the address answers without the machine key).

## Falsifiability

If Robert stops Landfall another way, such as in System Settings' login
items, and `start` cannot bring it back, the files are kept somewhere else
than `~/landfall/off` and `start` must look there too.
