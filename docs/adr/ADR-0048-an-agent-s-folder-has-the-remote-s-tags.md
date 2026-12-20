# ADR-0048: An agent's folder has the remote's tags, and an open red takes each later failure of its check

## Status

Accepted, December 20, 2026 (LAND-88). Revises ADR-0031 for a report of a check that already has an open red.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core gains one call on a point it already has.
- **R2 (every job is a declared point with a stand-in)**: conforms. `GitWork` gains `tags`, with a default that gives none, so every stand-in still stands in.
- **R3 (one way in and out of each body of data)**: conforms. The merge part still asks the git part for what the repository holds, and only the news part writes a red.
- **R4 (the simplest thing that meets the results)**: conforms. Tags are brought the way commits already are, and a red's row is updated in the one place it is kept.

## Context

On December 20, 2026, on Korium, Landfall 0.3.11 marked a test failed on
KOR-980's landing `570015d3f`. Run by hand on that commit, 28 of that file's
29 tests pass. The one that fails asks git for two tags and says "this
checkout has no tag ... Run 'git fetch origin --tags'". Robert's clone has
those tags. The check agent's store (`merge.git`) and its kept copy had
none: commits reach the store as packs, and no tag comes with a pack. The
server's own copy (`repo.git`) had the tags of the day it was first made,
since each start fetched only the shared branch.

The failure was also not seen as new. Its check name matched red 3, opened
the evening before and fixed since, but never marked fixed because nobody
had claimed it. ADR-0031 says a report of a check that already has an open
red "gives that red, and announces nothing new", and the news part handed
the old row back unchanged. So the red kept its old landings and its old
printed text, and what this failure printed was kept nowhere. A stale open
red hid every later failure of the same check.

Robert, December 20, 2026, about 11:20 AM Eastern, shown both as fixes 1
and 2: "1,2,3 approved."

## Options Considered

- **Leave a repository to fetch its own tags in its setup line.** The setup
  agent would have to know that Landfall's folder lacks them, and a folder
  with no setup line would still have none. Not chosen.
- **Fetch tags from the remote inside the merge part.** A second way into
  the repository's data, which R3 keeps to the git part. Not chosen.
- **The git part hands the tags out, and the merge part sets them in its
  store, as it does commits.** Chosen.
- **Open a new red for each later failure of a check.** One broken test
  would open a red at every landing. Not chosen.
- **The open red takes the new landing and the new printed text.** Chosen.

## Decision

1. **The server's copy takes the remote's tags** each time it starts, as
   the remote has them (`+refs/tags/*:refs/tags/*`), with the shared branch.
2. **The git part hands out the tags** that name a commit, by name and
   commit (`GitWork::tags`).
3. **The merge part sets each tag in its store** whenever it brings
   commits in, for every tag whose commit the store holds. A tag outside
   the shared branch's history is left out, since the store was never given
   its commit. Every folder made from the store has them.
4. **An open red takes a later failure.** When a failed check already has
   an open red, the red gains each landing of the new failure that it did
   not have, and its printed text becomes what the check printed this time.
   A failure with nothing printed keeps the text the red had. No new red is
   opened, and its number, its holder and when it was first reported do not
   change.

## Rationale

A person's clone has the remote's tags, so a test that reads one passes
there. A check agent's folder should not fail a test for lacking what every
clone has. And a red is only useful if it says where and how its check
fails now. With the newest landing and the newest words on it, a reader can
see that an old red is still failing, or is failing for a new reason.

A tag pushed while the server runs is not seen until it starts again. That
is the same limit the shared branch's own start-up fetch has.

## Architecture Alignment

- **The core and its points**: conforms. One call with a default is added
  to `GitWork`.
- **One way in and out of each body of data**: conforms.
- **The rules the architecture review holds**: conforms. Each scenario is
  tested through the real server against a local bare remote, in SHA-1 and
  SHA-256, with a stand-in `claude`.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1 (LAND-88 S1): a tag the remote has and the owner's clone never
  fetched names its commit in a check agent's folder.
- AC-2 (LAND-88 S2): a tag pushed to the remote while the server was
  stopped names its commit there once the server starts again.
- AC-3 (LAND-88 S3): a failure of a check that has an open red opens no new
  red, and that red holds the new landing, its earlier landings, and what
  the check printed this time.

## You Are Done When

- AC-1 and AC-2: `a_merge_or_check_agent_starts_in_a_copy_already_built`
  passes in `cargo test --workspace --locked`, in SHA-1 and SHA-256.
- AC-3: `every_clean_landing_gets_one_check_agent` passes there too.

## Falsifiability

This record is wrong if a check agent on a real repository still fails a
test that reads a tag the remote has, or if an open red is found whose
landings lack a landing its check was seen failing on. Either is brought to
Robert with the landing commit.
