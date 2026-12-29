# Landfall

**Many AI coding agents, one branch, no waiting line.**

Landfall sits on top of git, between your agents and your repository. It lets
them all land their finished work on the same branch at the same time.

| What agents do one at a time today | With Landfall |
|---|---|
| Merge each change | The server does it, in seconds |
| Settle clashes with other changes | A Claude agent combines them |
| Test the result | The server has a Claude agent do it, after the work lands |

Your repository stays an ordinary git repository, and it stays where it is. The
server runs on Linux (x86_64) or on a Mac with Apple silicon.

## Start here

- **[Watch it work](watch.md):** a real day of Landfall landing its own code
- **[Run it on Linux](linux.md)** or **[run it on a Mac](mac.md)**
- **[Is it right for you?](why.md#is-it-right-for-you)**

## How it fits together

![Agents push their finished work to GitHub. The Landfall server on your Mac or Linux machine merges each piece into the shared branch within seconds, starts a Claude agent when two pieces of work conflict, and runs your tests after each landing.](https://raw.githubusercontent.com/kyroco/landfall/main/docs/how-landfall-works.svg)
