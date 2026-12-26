# landfall-merge

This package is an internal part of [Landfall](https://github.com/kyroco/landfall),
which lets many AI coding agents land their finished work on one git branch at
the same time. It is published only so that Landfall can be installed with
Cargo.

What it offers other packages can change in any release, so please don't build
on it. If you want to use Landfall, start with
[its README](https://github.com/kyroco/landfall#readme).

This part looks after combining work that conflicts, and testing what landed.
It starts a Claude agent when two pieces of work change the same lines, runs a
repository's own tests after each landing, and can start an agent to fix what
broke.
