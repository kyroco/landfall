# Contributing to Landfall

Thank you for wanting to help. This page explains how to report a problem, how
to build Landfall, and how a change gets in.

## Reporting a problem or suggesting something

Please [open an issue](https://github.com/kyroco/landfall/issues). If something
went wrong, tell us which version you use (`landfall-server --version`), what you
did, and what happened instead of what you expected. The lines around that moment
in the server's log usually help a lot, and with `--stay-up` the log is
`.git/landfall/server.log` in your clone. Please read them before you paste them,
since they hold the names of your branches and files.

If you think you have found a security problem, please follow
[SECURITY.md](SECURITY.md) instead.

If you would like to build something new, open an issue about it before you write
the code. We try hard to keep Landfall small, and it would be a shame if you
spent a weekend on something we can't take.

## Building it

You need [Rust](https://rustup.rs) and git. This builds everything and runs every
test:

```sh
cargo test --workspace --locked
```

It takes several minutes. The tests start real servers on repositories in a
temporary folder, and they use a stand-in for Claude, so they need no account and
cost nothing.

## How the code is laid out

[The architecture page](docs/architecture.md) is the place to start. The most
important rule is that the core knows only how work lands. Everything else, such
as git, the agents and the files Landfall keeps, is a part that plugs into the
core, and the core never names one. The other rules are in
[CLAUDE.md](CLAUDE.md), and [the decision records](docs/adr) explain why things
are the way they are.

Landfall is written in Rust only. A change to how it behaves needs a test that
fails without the change, and a decision that somebody might question later needs
a short record in `docs/adr`.
Each test names the function it checks, with `#[checks(...)]` from
[Pluck](https://github.com/kyroco/pluck-rust), or says why it names none; the
steps are in [CLAUDE.md](CLAUDE.md).

## Getting a change in

Please send a pull request to `main`. The tests run on it for Linux and Mac.

We don't use GitHub's merge button. Only Landfall writes to our `main`, so when
your change is ready, one of us hands it in and Landfall lands it. Your commits
keep your name on them, and we tell you on the pull request when they have landed.

By sending a change, you agree that it is published under Landfall's
[Apache 2.0 license](LICENSE).

## Making a release

This part is for the people who look after Landfall.

1. In `Cargo.toml`, change the version in `[workspace.package]` and in the list of
   Landfall's own parts below it, then run `cargo check` so that `Cargo.lock`
   follows.
2. In `CHANGELOG.md`, give the changes under "Unreleased" the new version and its
   date.
3. Land that, then push a tag named `v<version>` on the landing.

The release workflow builds Landfall on Linux and Mac, runs every test on those
very programs, and publishes them. Nothing is published when a test fails. When
the repository variable `PUBLISH_TO_CRATES_IO` is `yes`, it then asks Robert to
approve the run on GitHub, and publishes the packages on crates.io too. A version
there can be withdrawn but never replaced.
