# ADR-0036: Hand-ins that clash on the same files are combined by one merge agent

## Status

Accepted, December 13, 2026 (LAND-60, split from LAND-51).

## Principle Alignment

- **R1 (the core names no part)**: conforms. The flow gains one call on the `GitWork` point, `holds`, and still names no part and uses Rust's standard library alone.
- **R2 (every job is a declared point with a stand-in)**: conforms. No point is added. `holds` is declared on `GitWork` and filled by the stand-in and by `crates/git`.
- **R3 (one way in and out of each body of data)**: conforms. Only the git part answers whether one commit holds another. The merge part still takes commits in and hands them back only as packs.
- **R4 (the simplest thing that meets the results)**: conforms. No line, no timer and no new answer on the wire: a clash on the same files is one more message to the agent already running.

## Context

ADR-0032 starts one merge agent for each hand-in that clashes as text. In the
Kyroco replay of December 13, 2026, three hand-ins that clashed on the same
files took 207, 411 and 606 seconds and six agents, because each merge that
finished made the others out of date (LAND-54). With ADR-0032 alone, two
hand-ins that clash with the same landing each start an agent, and the second
combined commit then clashes with the first and starts a third.

Robert, December 13, 2026, about 8:25 PM Eastern, asked about taking such
clashes one after another: "I think you're not thinking about it right,
agents know what files they have right?" The foreman proposed giving them
"all three to one merge agent together. That's one agent, no line and no
redone work", with a clash that arrives while that agent runs folded into
it. Robert: "ding ding ding give this thinker a gold star".

The `claude` program, started with `--input-format stream-json`, reads one
message per line on standard input and answers each in the same session,
with the `--json-schema` answer for each message. This was checked on the
real program on Haiku before this record: a second message sent after the
first answer was answered in the same session, and a second message sent
while the first was still being worked on was taken into that turn, with one
answer for both.

## Options Considered

- **One after another.** Each clash on the same files waits for the merge
  before it, then gets its own agent on top. No redone work, but one agent
  for each hand-in and a line. Robert turned it down.
- **Gather the clashes before the agent starts.** Needs a wait of some length
  to see who else is coming, and a clash that comes after the agent started
  still needs another agent. Not chosen.
- **The running agent takes in each later clash as one more message.**
  Clashes from the same moment reach the merge step milliseconds apart, so
  this one path covers hand-ins that arrive together and those that arrive
  while the agent works. Chosen.

## Decision

1. The merge part keeps a list of the merges running, each with the files it
   covers. A hand-in whose clash names a file a running merge covers joins
   that merge: its files are added, its work is brought into the merge part's
   copy, the agent is sent one more message about it, and the hand-in's own
   thread waits for that merge's result. Any other clash starts a merge of its
   own, as ADR-0032 says. The log says when a hand-in joins.
2. The merge agent runs with `--input-format stream-json` and
   `--output-format stream-json`, so this replaces ADR-0032 Decision 3's one
   prompt on standard input with one message per work: the first holds what
   ADR-0032 Decision 3 gives, and each later one names the work's commit, the
   `git diff` that shows what it changed, and the full message of each of its
   commits. A message that reaches `claude` while it is still working is
   taken into that turn and answered with one result for both, so the server
   sends a message only when the turn before it has answered, and the works
   that joined during a turn go in one message after it. Standard input stays
   open until every message has its answer and no join is waiting; only
   then is the merge taken off the list, so a later clash starts a merge of
   its own on top of this one, and nothing starts over. A clash that comes
   after the last answer and before the combined work lands, under a second
   in a real run on December 13, 2026, also starts a merge of its own, on the
   shared branch as it was, and its work is merged again once this one
   lands. That costs one extra agent run and loses nothing. Robert accepted
   it on December 13, 2026, about 9:10 PM Eastern, asked "Is an extra merge
   agent run, for a clash in the last second before a merge lands,
   acceptable?": "yes". The limits of ADR-0032 Decision 4 are unchanged.
3. Each answer gives the tests the agent ran for that message. The log line
   of ADR-0032 Decision 7 lists every one of them, with the tokens of every
   answer added up.
4. A try that fails is replaced once, as ADR-0032 Decision 6 says, and the
   second try starts with every work that joined so far. The merge is put
   back on the list for the second try, so a clash in the same files during
   it joins it too. After the second
   failure, every hand-in in the merge is answered "not landed, needs a
   person", with the reason.
5. The combined commit has the shared commit and every work as its parents,
   and its message is `Land <work>, <work>, ...`, a blank line,
   `Combined by Landfall's merge agent.`, then the subjects of each work's
   own commits, work after work. This replaces ADR-0032 Decision 8 for a merge
   that took in more than one work.
6. Every hand-in in the merge is handed back the same combined commit. The
   flow lands it directly only when it holds the shared branch's tip
   (`GitWork::holds`); otherwise it merges it onto the tip as ADR-0032 Decision
   9 says. A hand-in whose combined commit the shared branch already holds,
   because another hand-in of the same merge landed it, is answered landed
   with the tip, and no second landing is made.

## Rationale

The flow already sends each hand-in that clashes to the merge step on its own
thread, so the merge step is where clashes meet, and it alone knows which
files its running agents cover. Holding a merge open for later clashes needs
no timer, and the agent that already read the clash keeps what it learned,
which is the "no redone work" Robert asked for.

## Architecture Alignment

- **The core and its points**: conforms. One call, `holds`, added to `GitWork`
  with its stand-in; no point added or taken away.
- **One way in and out of each body of data**: conforms. The merge part's copy
  keeps its one door, `crates/merge`.
- **The rules the architecture review holds**: conforms. The scenarios are
  tested through the real server against a local bare remote, in SHA-1 and
  SHA-256, with a stand-in `claude` on the server's `PATH`.

Builds: Linux x86_64 and Mac arm64. The merge agent is meant for the Mac, as
ADR-0032 says.

## Acceptance Criteria

- AC-1: A hand-in that clashes in the same file while a merge agent works is
  taken in by that agent, only one agent starts, and both hand-ins are
  answered landed with every side's change in the landing (LAND-60 S1).
- AC-2: A hand-in that does not clash lands while the merge agent still works
  (LAND-60 S2).

## You Are Done When

- AC-1 and AC-2: `a_text_clash_is_combined_by_one_merge_agent` in
  `crates/landfall/tests/remote.rs` passes in `cargo test --workspace --locked`,
  in SHA-1 and SHA-256.

## Falsifiability

If one merge agent asked to fold in several works leaves clashes that a
person must finish more often than separate agents would, or takes longer
than they would together, this record is revisited with the count, as
Robert's R4 asks.
