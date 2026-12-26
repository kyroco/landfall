# landfall-core

This package is an internal part of [Landfall](https://github.com/kyroco/landfall),
which lets many AI coding agents land their finished work on one git branch at
the same time. It is published only so that Landfall can be installed with
Cargo.

What it offers other packages can change in any release, so please don't build
on it. If you want to use Landfall, start with
[its README](https://github.com/kyroco/landfall#readme).

This part looks after the flow of landing work, and the points every other
part plugs into. It takes work in, has it merged, lands it, and tells the
agent. It names no other part, and it depends on nothing but Rust's standard
library.
