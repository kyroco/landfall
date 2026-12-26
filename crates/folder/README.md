# landfall-folder

This package is an internal part of [Landfall](https://github.com/kyroco/landfall),
which lets many AI coding agents land their finished work on one git branch at
the same time. It is published only so that Landfall can be installed with
Cargo.

What it offers other packages can change in any release, so please don't build
on it. If you want to use Landfall, start with
[its README](https://github.com/kyroco/landfall#readme).

This part looks after giving each agent a folder to work in. On Linux the
folder also notes which files a command reads. On a Mac it is a plain
checkout.
