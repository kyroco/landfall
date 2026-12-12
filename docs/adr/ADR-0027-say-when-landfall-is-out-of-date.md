# ADR-0027: Landfall says at start when a newer one is out or another copy hides it, and the install leaves one copy on PATH

## Status

Accepted, December 12, 2026 (LAND-41).

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is not touched.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added. The notice is said by the two programs before they start their parts.
- **R3 (one way in and out of each body of data)**: conforms. The notice reads only the address of Landfall's newest release and the PATH, never the repository Landfall serves.
- **R4 (the simplest thing that meets the results)**: conforms. One `curl` that is given up on after 3 seconds, one walk along PATH, and two loops in the install.

## Context

Robert, December 12, 2026, 4:23 PM Eastern, after an old 0.1.4 `landfall`
in `~/.local/bin` hid the 0.2.0 one in `/opt/homebrew/bin` on his Mac: "This
is a problem, if we start the landfall server and it's out of date we should
at least tell the user". The 0.1 install wrote to `~/.local/bin`, the 0.2
install picked the first PATH folder the user may write, and nothing said
that two copies were there.

## Options Considered

- **Ask GitHub's web API for the newest release.** It needs an HTTP library
  in both programs and has a rate limit for callers with no sign-in. Not
  chosen.
- **Read the release tags with `git ls-remote`.** A tag is pushed before
  its release is published, and stays when the release run fails, so the
  newest tag can name a release that does not exist yet. Not chosen.
- **Ask where `releases/latest` leads, with `curl`.** GitHub sends it to the
  newest published release's page, whose address ends in its tag. curl is
  on every machine Landfall installs on, since the install uses it. Chosen.
- **Check in the background and say it whenever the answer comes.** The
  sentence would land in the middle of later output, and a test could not
  tell "not said" from "not said yet". Not chosen: the start waits for the
  answer, at most 3 seconds, and goes on without it.
- **The install always writes to one fixed folder.** The folder that is
  first on PATH differs between machines, so an older copy can still come
  first. Not chosen.

## Decision

1. `landfall-server serve` (with or without `--stay-up`, before it goes to
   the background) and `landfall helper` ask curl where
   `https://github.com/kyroco/landfall/releases/latest` (or
   `LANDFALL_RELEASES`) leads when they start. When the page's `vX.Y.Z` is
   newer than the running version, they say in one sentence on standard
   error the two versions and the install line. When curl fails, or gives no
   answer within 3 seconds, they say nothing and start.
2. When typing the program's name would run another copy that sits earlier
   on PATH than the running one, they say in one sentence both paths and how
   to fix it.
3. The install puts the programs in the first PATH folder that already holds
   `landfall` or `landfall-server` and that the user may write, replacing
   them there. Then it removes every other copy on PATH that prints
   `landfall <version>` or `landfall-server <version>`, and names what it
   replaced, what it removed, and any copy it could not remove.

## Rationale

The person reads what serve says when it starts, so that is where an
out-of-date Landfall is noticed. Replacing the copy that is first on PATH and
removing the rest is the only way typing the name always runs the new one.

## Architecture Alignment

- **The core and its points**: conforms. Nothing in the core or the points changes.
- **One way in and out of each body of data**: conforms. No body of data is read or written.
- **The rules the architecture review holds**: conforms. Built for Linux x86_64 and Mac arm64 only. Tests go through the install line and `serve`, on SHA-1 and SHA-256 repositories.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: With an older Landfall first on PATH and another in a second PATH
  folder, the install line leaves the new version as what both names run,
  and says which copies it replaced and removed.
- AC-2: serve names both versions and the install line when a newer release
  is out, says nothing about it when none is, and serves with no error when
  the releases cannot be reached.

## You Are Done When

- AC-1: `the_install_leaves_one_landfall_on_the_path` in
  `crates/landfall/tests/install.rs` passes on Linux and Mac.
- AC-2: `says_when_a_newer_landfall_is_out_*` in
  `crates/landfall/tests/remote.rs` passes on Linux and Mac.

## Falsifiability

If starts on machines with no network take noticeably longer than 3 seconds
more than before, the wait is cut, with the measured start times.
