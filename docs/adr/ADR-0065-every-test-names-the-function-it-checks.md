# ADR-0065: Every test names the function it checks, or says why it names none

## Status

Accepted, December 28, 2026 (LAND-135). Robert asked for Pluck in Landfall
("let's eat our dog food, why are we not using pluck?"). The foreman of the
Landfall 1.0.3 review run ruled on how to label the server tests and on R1's
test, as Decisions 3 and 5 say. Robert has not ruled on those two himself.

## Principle Alignment

- **R1 (the core names no part)**: conforms. The core is still built from
  Rust's standard library alone. Its test now looks only at what is built into
  the core (Decision 5).
- **R2 (every job is a declared point with a stand-in)**: conforms. No point
  is added or changed.
- **R3 (one way in and out of each body of data)**: conforms. Nothing reads or
  writes a body of data that did not before.
- **R4 (the simplest thing that meets the results)**: conforms. Labels are
  attributes on the tests that exist. Nothing is added to the programs or the
  test bench.

## Context

Agents wrote a 6-minute test in Landfall for something another test already
proved. Pluck for Rust (`pluck-rust` and `cargo-pluck` 0.4.0) lets a test
name the function it checks, and fails the label when the test never runs it.
`cargo pluck tests` then lists the tests for a function before anyone writes
another.

Most of Landfall's tests start the real server and helpers as programs. The
tests end them with `Child::kill`, and a killed program never writes down
what it ran, so Pluck cannot count them. LAND-135 proved this on
`land62_s1_a_reported_red_is_announced_to_every_listener_sha1`, labeled with
`Flow::report_red`, which only the server runs. LLVM's continuous mode, which
writes as the program runs, made every instrumented program fail at start on
a Mac ("Counters section not page-aligned").

A test in `tests/` can name only a public function of a library: not a private
function, and not a function of the `landfall` or `landfall-server` programs.

## Options Considered

- **Have the server end cleanly when a test stops it, so Pluck counts it.**
  It changes `landfall-server`, a program Landfall ships, for the sake of a
  test tool. Not chosen.
- **Wait for Pluck to follow a killed program.** Nothing would be labeled
  meanwhile, and no new test would be refused. Not chosen.
- **Label what can be counted, and give the rest a reason that names the
  function that decides.** Chosen. The reason says where the label would go
  once Pluck can follow it.
- **Label a server test with a function its own process happens to run.**
  The label would pass and name a function the test is not about. Not
  chosen.

## Decision

1. `pluck-rust` is a development dependency of every crate that has tests,
   and of nothing else, so nothing of it is in the programs Landfall ships.
2. Every test carries `#[checks(...)]` naming the public function that makes
   the decision it checks, or `#[unlabeled("...")]` saying why it names none.
3. When the decision is made in the server or a helper, the reason names that
   function and says the test kills the program it runs in. The same holds
   for a private function, or a function of a program, which a test in
   `tests/` cannot name.
4. `cargo pluck check` refuses a test with neither. Landfall's own
   `landfall.toml` runs it in `[after_landing]`'s `run`, before the tests of
   the crates in doubt, so a landing that changes only text builds nothing for
   it. A refusal is a red on the crate, and what it printed names the test and
   why. A crate with no tests, which Pluck answers with exit code 2, goes on
   to its tests as before. A machine with no cargo-pluck fails the run, with
   cargo's "no such command: `pluck`". The server's machine needs `cargo install cargo-pluck` once.
5. `the_core_depends_on_no_other_crate` asks `cargo tree` for the core's
   normal and build dependencies, and no longer for what only its tests use.
6. `CLAUDE.md` gives the steps to follow before writing a test, and
   `PROJECT_TEST_LABELS` is on in `.claude/settings.json`.

## Rationale

A label that Pluck can check is worth more than a reason. But a label that
names a function the test only passes through is worse than a reason, since
the next agent trusts it. Naming the deciding function in the reason keeps
`cargo pluck tests` useless for the server tests for now, but a reader can
still find them by searching for the name.

## Architecture Alignment

- **The core and its points**: conforms. The core's code does not change.
- **One way in and out of each body of data**: conforms, as R3 says.
- **The rules the architecture review holds**: conforms. No test changes what
  it runs.

Builds: Linux x86_64 and Mac arm64.

## Acceptance Criteria

- AC-1: `cargo pluck` passes every test and every label on a Mac and on
  Linux.
- AC-2: `cargo pluck check` refuses a test with neither a label nor a reason.
- AC-3: No crate that Landfall ships depends on `pluck-rust` outside its
  `[dev-dependencies]`.

## You Are Done When

- AC-1: `cargo pluck --locked` ends with no failed test and no failed label,
  on both machines.
- AC-2: `cargo pluck check --locked` passes on main, and the `run` line of
  `landfall.toml` fails on a crate given a test with no attribute, printing
  the test's name.
- AC-3: `cargo tree -e normal,build -i pluck-rust` names no crate.

## Falsifiability

This is wrong if a label passes while its function is wrong, without the test
going red, or if an agent writes a second test for a function whose tests
`cargo pluck tests` would have listed.
