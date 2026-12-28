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

## Tests

Every test names the function that makes the decision it checks, with
`#[checks(...)]` from `pluck-rust`, or says why it names none with
`#[unlabeled("...")]` (ADR-0065). `cargo pluck check` refuses a test with
neither. Install the command once with `cargo install cargo-pluck`.

Before you write a test for a function:

1. Run `cargo pluck tests module::function` to list the tests that check it.
2. Pluck lists no test of a function the server or a helper runs (step 6).
   For one of those, search the tests' reasons for its name, such as
   `grep -rn 'Flow::claim_red' crates/*/tests`, and read what you find.
3. If none are labeled, run `cargo pluck callers module::function`, read the
   tests it lists, and label the ones that are there to check the function.
4. Write a new test only for behavior that none of them covers, and label it.
   Change an existing test before you add one.
5. Name the function that makes the decision, not one that only passes its
   input along.
6. The tests kill the server and the helpers, so Pluck cannot count what they
   run. When one of them decides what the test checks, write
   `#[unlabeled("<function> decides this in the server, and the test kills it, so Pluck cannot count it")]`.
7. Run `cargo pluck` on the tests you labeled.
