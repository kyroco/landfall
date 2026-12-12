# ADR-0022: A machine key at Cloudflare's edge in front of the tunnel

## Status

Replaced by ADR-0026, December 12, 2026 (LAND-35): there is no tunnel to lock.

Accepted, December 9, 2026 (LAND-27).

Revised December 9, 2026 by ADR-0023: the key travels in `Authorization`, the one header Cloudflare reads a key from, and Landfall's own token is gone.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core does not change.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point changes; the lock is setup's work on the owner's Mac.
- **R3 (one way in and out of each body of data)**: conforms. The machine key and the lock's settings are two files in the data folder, reached only through `lock.rs`.
- **R4 (the simplest thing that meets the results)**: conforms. One Access application, one key, one header, and the tunnel's own Access check; nothing runs that was not running before.

## Context

After 0.1.2, Robert's address answered anyone who reached it, with only
Landfall's token in the way. Robert, December 9, 2026, 6:49 AM Eastern:
"This is a security hole, we need to bind the tunnel", and "no, not a
cloudflare access page, we need to use cloudflare". 6:51 AM Eastern: "ok,
so a machine key is fine, everyone else needs to be turned away, you can't
expose my network like that".

## Options Considered

- **A Cloudflare Access login page.** Robert ruled it out, and agents cannot
  sign in. Not chosen.
- **Firewall rules on Cloudflare matching a secret header.** No simpler, and
  the tunnel could not check them. Not chosen.
- **An Access application that lets in one service token, sent in one
  header, with the tunnel checking Access let each request through.** Chosen.

## Decision

- Setup makes the lock before the tunnel carries a request: an Access
  application for the address, whose one policy is Service Auth for one
  service token, `landfall-<name>`. A request without the key gets a plain
  401 from Cloudflare, never a login page. The key is read from one header,
  `Landfall-Key`, so the cloud environment adds it with one Network secret
  for the address.
- The tunnel's settings require an Access token for that application on
  every request (`originRequest.access` with the team and audience tag), so
  the tunnel itself refuses what Access did not let through.
- Setup needs a Cloudflare API token once to do this: the owner copies it,
  setup reads it from the clipboard, empties the clipboard and keeps it
  nowhere. Reruns ask for nothing while the Mac holds the lock.
- The machine key goes on the clipboard, never on screen, and is kept on the
  Mac (`machine-key`, readable by the owner only) so setup and `start` can
  prove the lock again. A key made anew replaces the old one in Cloudflare.
- Setup and `start` prove the lock: a request without the key must not reach
  Landfall, and one with it must. If Landfall answers without the key, the
  tunnel is stopped and kept off, and the lock is forgotten so the next
  setup makes it again.
- A server whose tunnel setup made without the lock, as on a Mac set up by
  0.1.2, will not serve until the setup line runs again and adds it.
- Whatever setup puts on the clipboard is emptied when setup ends, however
  it ends, if the clipboard still holds it.
- Landfall's own token stays for now. Whether the machine key alone is
  enough (one key) or both stay (two locks) is Robert's to say; dropping
  Landfall's token is its own change.

## Rationale

The service token is what Cloudflare offers for machines, and the single
header lets the cloud environment carry it as one secret the agent never
sees. Checking Access in the tunnel binds the tunnel to the lock: if the
application were removed, the tunnel would still refuse.

## Architecture Alignment

- **One way in and out of each body of data**: conforms. `lock.rs` is the
  only reader and writer of `machine-key` and `lock.toml`.
- **The owner's commands**: conforms. `setup` and `start` prove the lock.
- **The rules the architecture review holds**: conforms. The test goes
  through `setup` and `start` with stand-ins for Cloudflare's API and edge.

Builds: Mac arm64 (setup and start run there); they build on Linux x86_64
too.

## Acceptance Criteria

- AC-1: Setup makes the Access application with a Service Auth policy for
  one service token, the single header `Landfall-Key` and a plain 401, before
  the tunnel starts, and the tunnel's settings require Access.
- AC-2: The API token is never shown or kept; the machine key is never shown
  and goes on the clipboard, then the clipboard is emptied.
- AC-3: A request without the key does not reach Landfall and one with it
  does; when Landfall answers without the key, the tunnel is stopped and
  kept off.
- AC-4: A rerun with the lock in place asks Cloudflare's API nothing.

## You Are Done When

- AC-1 to AC-4: `crates/landfall/tests/setup.rs` passes on Linux and Mac.
- Not done here: proof against the real Cloudflare (the API calls follow
  Cloudflare's published API schema and documents, read December 9), and
  dropping Landfall's token.

## Falsifiability

If Cloudflare answers a request without the key with a login page instead
of a 401, or the cloud environment cannot add a header for the address,
the key must travel another way, and this record is revisited.
