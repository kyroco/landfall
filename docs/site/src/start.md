# Choose where work lands

Landfall puts every agent's work on one branch, called the shared branch. Decide
which one before you start the server.

## The two choices

| | A branch named `landing` | Your default branch, usually `main` |
|---|---|---|
| **What happens** | Work collects there, and you move it to `main` when you choose | Work goes straight to `main` |
| **Good when** | You deploy from `main`, or want a person to decide | You run your full tests before each release, and nothing deploys from `main` by itself |
| **To set it up** | Make the branch | Start the server with `--branch main` |

Not sure? Choose `landing`. You can change your mind later.

## Make a landing branch

Run this once, in a clone of your repository:

```sh
git fetch origin
git push origin origin/main:refs/heads/landing
```

Landfall finds the branch by its name, so there is nothing else to set.

## Next, start the server

- **[Run it on Linux](linux.md)**
- **[Run it on a Mac](mac.md)**
