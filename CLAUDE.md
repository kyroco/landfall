# Landfall

This file holds the rules for every change here. The shape of the code is in
`docs/architecture.md`.

## Rules for every change

- Rust only. Ask before adding another language.
- Never write a secret, a token, or the content of a user's files into a log,
  with one exception: when a repository's setup command fails, the server's own
  log on the owner's machine keeps the last lines it printed (ADR-0058). Those
  lines never go onto the remote.

## The design rules

- R1. The core knows only the flow and names no part. It depends on nothing
  but Rust's standard library, and `crates/core/tests/core_names_no_part.rs`
  fails if that changes.
- R2. Every job the core hands out is a point declared in
  `crates/core/src/points.rs`, with a stand-in. A part plugs in by filling
  one point, and the core runs with any part replaced by its stand-in.
- R3. One way in and out of each body of data. Only the git part touches the
  repository's files. Only the results part touches where results are kept.
  Everyone else asks that part by a named call that hands back a plain value.
- R4. Design for the simplest thing that achieves the result. When a number in
  the brief cannot be met, stop and report the number that can be reached. Do
  not add machinery.
