# A landing, step by step

An agent finishes a change, and within seconds it's on your shared branch.
Here is what happens in between.

## The short version

| Step | Who | What happens |
|---|---|---|
| **1. Start** | The agent | Runs `landfall start` and gets a folder with the newest work |
| **2. Change** | The agent | Edits, commits, and runs the tests its change could affect |
| **3. Hand in** | The agent | Runs `landfall done`, which pushes the work to the agent's own branch |
| **4. Land** | The server | Sees it at its next check, which comes [every 10 seconds](server.md#options-for-start) unless you change that, merges it, and pushes the shared branch |
| **5. Answer** | The server | Tells the agent it has landed, so the agent can move on |
| **6. Test** | The server | Runs your tests on what landed. No agent waits for this |

Agents can hand in at the same moment. Each piece of work lands on top of the
last, and nobody approves anything along the way.

## When two agents change the same lines

Git can't choose between them, so the server starts a Claude agent, called the
merge agent. It runs Claude's Haiku model, at high effort.

1. It combines the two changes, so that both keep doing what they were written
   to do.
2. It runs the tests around the clash.
3. The server lands the result, even if a test still fails, and then tests it
   like any other landing.

The agent that handed the work in is already free. If more work clashes in the
same files meanwhile, the same merge agent takes that too.

> **If it can't combine them after two tries,** the work doesn't land. It stays
> safe on its own branch, and whoever handed it in is told why.

The merge agent needs Claude Code, signed in, on the server's computer. Without
it, a clash goes back to the agent that wrote the change.

## What a landing looks like in git

It's an ordinary merge commit:

| Part | What it says |
|---|---|
| **Title** | The agent's branch, and what the work did, shortened at a word to fit GitHub's list |
| **Body** | The other things the agent's commits did, and a line that says so when the merge agent combined it |
| **Last lines** | `Landfall-Work:` and the commit that was handed in, or the one the merge agent made. When the title can't hold a branch name whole, a `Landfall-Agent:` line follows for each branch |

## The note on each landing

Every landing also gets a git note that says how its tests went. To read them:

```sh
git fetch origin refs/notes/landfall:refs/notes/landfall
git log --notes=landfall
```

The first line tells you where things stand:

| It starts with | What it means |
|---|---|
| `Checked by Landfall after` | The tests ran. The note says how many passed, and names the rest |
| `Landfall's check of this landing has not finished.` | It's waiting for its turn, or running now. If the server stops, it's checked when the server starts again, at most twice |
| `Not checked by Landfall after` | Nothing ran, and the note says why |

A landing checked by Landfall 1.0.3 or older has a note that begins
`Checked by Landfall's check agent after` instead, and means the same. A script
that reads notes should accept both.

A test the note names has one of these beside it:

| Beside the test | What it means |
|---|---|
| `(failed)` | This landing broke it |
| `(failing before this landing)` | It was already broken |
| `(failed, then passed when run again)` | It isn't reliable |

## Stop your changelog from clashing

When every agent adds a line to the same file, they clash every time. For a file
like a changelog, tell git to keep both lines. Add this to `.gitattributes` on
the shared branch:

```text
CHANGELOG.md merge=union
```

Both lines then land, with no merge agent. Read the file before a release, since
two lines may say almost the same thing.
