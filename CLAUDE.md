# Landfall

Landfall is a landing service that sits over any git repository and is used
only by agents. Agents hand work in, and it lands at once with no waiting
line and no check at the door; an agent's own checks are kept by the exact
files each one read. This file holds the rules for every change here. The shape of the code is in
`docs/architecture.md`, and decisions are in `docs/adr`, with the index and
how to write one in `docs/adr/README.md`.

## Where things are

- `crates/core`: the core. It knows only the flow and declares the points
  every part plugs into (`crates/core/src/points.rs`), with a stand-in for each
  (`crates/core/src/stand_in.rs`).
- Each real part is a crate of its own under `crates/`, filling one point.
- `docs/architecture.md`: the parts, the doors to each body of data, and the
  rules the architecture review holds every change to.
- `docs/adr`: one short record per decision.

## The one check command

    cargo test --workspace --locked

It builds everything and runs every test, on Linux x86_64 and on Mac arm64.
The push check (`.claude/push-check.sh`) runs this command and must pass on
the exact commit before it is pushed. The Gate on GitHub
(`.github/workflows/gate.yml`) runs the same command.

## Rules for every change

- Plain English a ninth grader follows, in code comments, documents, commit
  messages and pull requests. No em dash, and no en dash as a connector. Times
  in US Eastern.
- A comment is one sentence saying why, not what.
- Test only what a user of Landfall can hit: the five requests, the install,
  and the command line, against real git repositories in both formats (SHA-1
  and SHA-256). No tests of scripts, documents, CI files or wording. Fix by
  rewriting what is there; a test file grows only when nothing in it can
  change instead.
- Fix a bug test first: the failing test in its own commit, then the fix.
- CI: build once and ship that build. A test runs only when something it reads
  changed. Never build for a machine we do not ship to: we ship to Linux
  x86_64 (cloud agents) and Mac arm64 (the server). Never poll or sleep
  waiting on another workflow. Never fix a slow job with a bigger machine.
- A decision is written as a short record under `docs/adr`, and lands like any
  other change.
- Rust only. Ask Robert before adding another language.
- Never write a secret, a token, or the content of a user's files into a log.
- Build what was asked, not what might be needed. An edge case that cannot
  happen in real use is not a finding.
- No AI attribution lines in commits.

## The design rules

- R1. The core knows only the flow and names no part. It depends on nothing
  but Rust's standard library, and `crates/core/tests/core_names_no_part.rs`
  fails if that changes (ADR-0001).
- R2. Every job the core hands out is a point declared in
  `crates/core/src/points.rs`, with a stand-in. A part plugs in by filling
  one point, and the core runs with any part replaced by its stand-in.
- R3. One way in and out of each body of data. Only the git part touches the
  repository's files. Only the results part touches where results are kept.
  Everyone else asks that part by a named call that hands back a plain value.
- R4. Robert: "We must always design for the simplest thing that will achieve
  our results, and if we can't meet the results we discuss of what we can
  achieve is good or not." When a number in the brief cannot be met, stop and
  bring Robert the number that can be reached. Do not add machinery.

## Shipping

Work lands straight on `main` through Landfall: hand in your own branch and
never push `main`. There is no `landing` branch and no batch run. A release
runs every test on each machine it builds, before it publishes.
Robert, December 22, 2026: "Landfall do it now".
Issues live in Linear, team LAND.
