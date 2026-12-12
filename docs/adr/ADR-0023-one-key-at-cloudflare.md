# ADR-0023: One key, the machine key at Cloudflare, and the server on this Mac only

## Status

Replaced by ADR-0026, December 12, 2026 (LAND-35): there is no key at all.

Accepted, December 9, 2026 (LAND-26, LAND-27). Replaces ADR-0020.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core does not change.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point changes.
- **R3 (one way in and out of each body of data)**: conforms. The server's token file and `crates/door/src/token.rs` are gone; the machine key stays reached only through `lock.rs`.
- **R4 (the simplest thing that meets the results)**: conforms. One key in place of two, and nothing new runs.

## Context

Landfall 0.1.3 had two locks: Cloudflare Access let in only the machine key,
sent in the header `Landfall-Key`, and the server then asked for its own
token in `Authorization`. Robert's first run of 0.1.3 on December 9, 2026,
9:45 AM Eastern, stopped at Cloudflare's answer: "read_service_tokens_from_header
must be one of [Authorization]". Cloudflare reads a key sent in one header
only from `Authorization`, the same header Landfall's token used. Robert had
been asked at 6:52 AM Eastern whether he wanted one key or two locks and had
not answered. The foreman ruled one key and told him at 9:48 AM Eastern, to
stand unless he objects. Robert, earlier that morning: "ok, so a machine key
is fine, everyone else needs to be turned away, you can't expose my network
like that".

## Options Considered

- **Two locks, Landfall's token moved to a header of its own.** Two secrets
  for the owner to set, and a helper change, for no one more kept out. Not
  chosen.
- **One key: the machine key in `Authorization`, and no Landfall token.**
  Chosen.

## Decision

1. The machine key rides in `Authorization`, the value being the JSON
   Cloudflare documents for one header:
   `{"cf-access-client-id": "...", "cf-access-client-secret": "..."}`. The
   Access application reads service tokens from that header.
2. The cloud environment carries the key as one Network secret for the
   address, header name `Authorization`, with no prefix. Setup says so, and
   says to delete `LANDFALL_TOKEN` and `LANDFALL_TOKEN_W1` and the like.
3. Landfall's own token is gone: no `new-token`, no token file, no
   `LANDFALL_TOKEN`, and the helper sends no `Authorization`. The server
   checks only that a request names an agent whose name fits, and refuses
   with 403 any request that carries an `Origin` header, which every
   browser adds to a POST and neither the helper nor cloudflared sends, so a
   web page on the Mac cannot reach it through the browser (found in the
   security review of December 9).
4. The server listens only on an address of its own machine, such as
   `127.0.0.1:7777`; `serve` and `setup` refuse any other.
5. Setup deletes what 0.1.3 and before kept for Landfall's tokens in the data
   folder: `token`, `token-line`, `setup-waiting`, `agents` and `agents.lock`.
   A service token `landfall-<name>` left by a run that stopped is rotated,
   and an Access application for the address is changed in place, as before.
6. The Cloudflare API token needs three boxes in one Account policy and no
   Zone rights: the account comes from cloudflared's sign-in. The page opens
   with two of the boxes ticked by Cloudflare's documented template link, and
   setup says a token made with them before works again.

## Rationale

Every holder of Landfall's token was already trusted with any name
(ADR-0020), so the token added nothing the machine key does not give: the
key decides who gets in, and the server on its own machine can be reached
only through the locked tunnel. The cost: a program running on the Mac,
under any account, reaches the server without a key. Robert's MacBook Pro has
one user, and a program he runs could already read his files and his GitHub
sign-in. Web pages are the exception that matters, and they are refused by
their `Origin` header.

## Architecture Alignment

- **The core and its points**: conforms. No change.
- **One way in and out of each body of data**: conforms. One body of data, the token file, is gone.
- **The rules the architecture review holds**: conforms. The tests go through the command line, the five requests and setup.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: Setup asks Cloudflare for an Access application that reads service tokens from `Authorization`, and the lock is proven with the key in `Authorization`.
- AC-2: Setup's words say: one Network secret, host the address, header `Authorization`, clear the prefix if the form shows one; delete `LANDFALL_TOKEN` and the like; a token made before works again.
- AC-3: Agents with any fitting names and no Landfall token are let in; a missing or unfit name is refused, and the helper tells the agent which refusal it got.
- AC-4: `serve` and `setup` refuse an address that is not this machine's only, and the server refuses a request with an `Origin` header.
- AC-5: Setup on a Mac set up by 0.1.2 or 0.1.3 deletes their token files and asks for no paste when the machine key is kept.

## You Are Done When

- AC-1 to AC-5: `crates/landfall/tests/setup.rs` and `crates/landfall/tests/command_line.rs` pass on Linux and Mac.
- Robert's Mac runs 0.1.4 to the end, and a cloud session reaches `landfall state` at the address through the Network secret.

## Falsifiability

If the cloud's Network secret form adds `Bearer ` before the value, or does
not send the secret for the address, Cloudflare turns every agent away and
setup's own proof, which sends the key itself, does not see it. The first
cloud request after Robert's run tells: Landfall's refusal of a request with
no name means the key got through; Cloudflare's plain 401 means it did not.
