# Give the server its own key

Anyone who can push to your shared branch can still go around Landfall. If you
want Landfall to be the only way in, give the server a key of its own, then
block every other push.

## 1. Make a key

Make an SSH key on the computer that runs the server. Give it no passphrase, so
the server can use it when nobody is there to type one.

## 2. Add it to your repository

On GitHub, open **Settings**, then **Deploy keys**, and add the public half of
the key. Turn on **Allow write access**.

## 3. Start the server with it

Your clone's remote must use the SSH address, such as
`git@github.com:owner/repo.git`. On a Mac, put the key's file in place of
`<file>`:

```sh
landfall-server start --stay-up --ssh-key <file>
```

On Linux, add `--ssh-key <file>` to the `ExecStart` line of
[your service](linux.md) instead.

## 4. Block every other push

On GitHub, make a ruleset for the shared branch:

1. Turn on **Restrict updates**.
2. Add **Deploy keys** to the bypass list.

> **Watch out:** GitHub lets every deploy key through, not only this one. Don't
> give any other deploy key write access.
