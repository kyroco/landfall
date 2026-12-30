# Decision records

Each decision about Landfall is one short record in this folder, named
`ADR-NNNN-short-name.md`. A record lands like any other change.

## Writing or changing a record

1. A new record takes the next unused number and follows the shape of
   ADR-0001: Status, Principle Alignment, Context, Options Considered,
   Decision, Rationale, Architecture Alignment, Acceptance Criteria, You Are
   Done When, and Falsifiability.
2. When its status changes, change the Status line and its row below. The
   file never moves or changes its name, so links hold.
3. A record can be revised in place. Add a line under its Status saying what
   changed and when.
4. Numbers are never reused.

## Records

| Record | Title | Status |
|---|---|---|
| [ADR-0001](ADR-0001-core-and-points.md) | The core knows only the flow, and every part plugs in through a declared point | Accepted |
| [ADR-0002](ADR-0002-git-part.md) | The git part uses gitoxide and takes an agent's work in as a git pack | Accepted |
| [ADR-0003](ADR-0003-results-in-one-sqlite-file.md) | The results of checks are kept in one SQLite file, found by a key of their exact inputs | Accepted |
| [ADR-0004](ADR-0004-agent-folder-on-linux.md) | An agent's folder on Linux is a FUSE mount over a plain checkout, and the kernel moves file contents | Accepted, revised by ADR-0038 |
| [ADR-0005](ADR-0005-the-lander.md) | The lander takes the pack in with "I am done", and names the agents whose landed work it met | Accepted, revised by ADR-0029 |
| [ADR-0006](ADR-0006-copy-out-to-github.md) | Each landing is copied out by pushing the newest landed commit to GitHub, forward only | Replaced by ADR-0026 |
| [ADR-0007](ADR-0007-checks-run-through-the-helper.md) | Checks are listed in landfall.toml and run with sh in a folder, and at landing in a second folder made from a pack | Accepted, revised by ADR-0029 |
| [ADR-0008](ADR-0008-names-looked-at.md) | A name a check only looked at is an input: a file by its content, anything else by its kind | Accepted |
| [ADR-0009](ADR-0009-news-at-once.md) | News reaches an agent at once, with its open wait or its next request, and is kept in one SQLite file | Accepted, revised by ADR-0052 |
| [ADR-0010](ADR-0010-inputs-as-the-run-found-them.md) | A check's inputs are named as the run found them, noted just before its first change to each path | Accepted |
| [ADR-0011](ADR-0011-ignored-files-are-not-inputs.md) | A path git ignores is not an input of a check | Accepted |
| [ADR-0012](ADR-0012-front-door-and-helper.md) | The server takes the five requests over HTTP with a name and token per agent, and reaches each agent's folder through its helper, which asks for calls | Replaced by ADR-0026 |
| [ADR-0013](ADR-0013-five-requests-as-mcp-tools.md) | The five requests are MCP tools through `landfall mcp`, which talks to the helper as the command line does | Accepted |
| [ADR-0014](ADR-0014-owner-commands-and-settings.md) | The owner starts Landfall in a repository with one command, adds and takes away agents with one more, and settings live in two files | Replaced by ADR-0026 |
| [ADR-0015](ADR-0015-open-work-kept-across-a-restart.md) | Each agent's open work is kept in one SQLite file, and a start keeps commits not handed in as the open work | Accepted, revised by LAND-46 and ADR-0052 |
| [ADR-0016](ADR-0016-install-from-a-release.md) | Landfall installs from a released download with one command, and an agent's machine connects with one more | Accepted, revised by ADR-0026 |
| [ADR-0017](ADR-0017-every-request-answered-within-a-minute.md) | The server answers every request within 20 seconds, the helper asks again until the answer comes, and a lookup reads its paths in one call | Replaced by ADR-0026 |
| [ADR-0018](ADR-0018-start-refused-while-a-program-is-inside-the-folder.md) | "Start work" is refused while a program sits inside the agent's folder, and the answer says to leave it | Accepted |
| [ADR-0019](ADR-0019-one-command-sets-up-a-mac.md) | One command makes a Mac serve a GitHub repository to cloud agents, and stops only where the owner's own hands are needed | Replaced by ADR-0026 |
| [ADR-0020](ADR-0020-one-server-token-for-every-agent.md) | One server token that every agent sends with a name of its own | Replaced by ADR-0023, then ADR-0026 |
| [ADR-0021](ADR-0021-stop-and-start-on-the-mac.md) | `landfall-server stop` and `start` turn the server and tunnel setup made off and on | Replaced by ADR-0026 |
| [ADR-0022](ADR-0022-machine-key-lock-at-cloudflare.md) | A machine key at Cloudflare's edge in front of the tunnel, which checks Access too | Replaced by ADR-0026 |
| [ADR-0023](ADR-0023-one-key-at-cloudflare.md) | One key, the machine key at Cloudflare, and the server on this Mac only | Replaced by ADR-0026 |
| [ADR-0024](ADR-0024-work-comes-in-through-the-remote.md) | Work comes in through the repository's remote, and the answer goes back there | Accepted, revised by ADR-0029, ADR-0032 and LAND-81 |
| [ADR-0025](ADR-0025-the-agent-hands-in-on-its-own-branch.md) | The agent's side hands in on its own branch of the remote and reads the answer there, talking to no server | Accepted, revised by ADR-0030 and ADR-0044 |
| [ADR-0026](ADR-0026-one-command-in-a-clone.md) | One command in a clone starts the server, and the web door and the Cloudflare setup are gone | Accepted, revised by LAND-43 and ADR-0075 |
| [ADR-0027](ADR-0027-say-when-landfall-is-out-of-date.md) | Landfall says at start when a newer one is out or another copy hides it, and the install leaves one copy on PATH | Accepted |
| [ADR-0028](ADR-0028-say-each-step-while-an-agent-waits.md) | The helper says each step while an agent checks and waits | Accepted, revised by ADR-0030 |
| [ADR-0029](ADR-0029-work-lands-at-once.md) | Work lands the moment git can merge it, with no check at the door, and a text clash goes to the merge step | Accepted, revised by ADR-0030, ADR-0032 and ADR-0034 |
| [ADR-0030](ADR-0030-the-agent-hands-in-once.md) | The agent hands in once, runs no check to do it, and is told landed or clash | Accepted |
| [ADR-0031](ADR-0031-a-red-is-announced-through-the-remote.md) | A red reported to the server is announced to every listener through the remote | Accepted, built on by ADR-0033, revised by ADR-0048 |
| [ADR-0032](ADR-0032-one-merge-agent-for-a-text-clash.md) | A text clash starts one merge agent on the Mac, which combines the work, and the server lands it | Accepted, revised by ADR-0036, ADR-0037, ADR-0053, ADR-0059 and ADR-0071 |
| [ADR-0033](ADR-0033-the-first-claim-on-a-red-wins.md) | The first claim on a red wins, and its test says when the fix worked | Accepted, built on by ADR-0049, revised by ADR-0053, ADR-0056 and ADR-0076, and in LAND-164 |
| [ADR-0034](ADR-0034-one-check-agent-after-a-clean-merge-on-new-work.md) | After a clean merge on top of new work, one check agent runs the tests the two changes share, and notes what it found on the landing | Replaced by ADR-0055 |
| [ADR-0035](ADR-0035-the-check-agent-reports-each-failed-test-as-a-red.md) | The check agent reports each test it found failing to the server as a red | Accepted, revised by ADR-0053 |
| [ADR-0036](ADR-0036-one-merge-agent-for-every-clash-on-the-same-files.md) | Hand-ins that clash on the same files are combined by one merge agent, which takes in each later clash as one more message | Accepted |
| [ADR-0037](ADR-0037-a-taken-hand-in-ends-done.md) | An agent whose work is taken by a merge agent is done at once, and state says when it lands | Accepted, revised by ADR-0059 |
| [ADR-0038](ADR-0038-the-helper-runs-on-a-mac-in-a-plain-folder.md) | The helper runs on a Mac in a plain folder, and there the agent picks and runs its own tests | Accepted |
| [ADR-0039](ADR-0039-a-setup-agent-learns-once-how-a-folder-is-made-ready.md) | A setup agent learns once how a folder is made ready, and each merge or check agent starts in a folder set up that way | Accepted, revised by ADR-0040 and ADR-0050 and ADR-0055 and ADR-0058 and ADR-0071 |
| [ADR-0040](ADR-0040-agents-start-in-copies-kept-built.md) | Merge and check agents start in copies of the repository that are kept built and used again | Accepted, revised by ADR-0045 and ADR-0050 and ADR-0055, and in LAND-165 |
| [ADR-0041](ADR-0041-the-server-pushes-with-a-key-of-its-own.md) | The server can push with an SSH key of its own, and a landing the remote refuses is taken back | Accepted, revised by ADR-0043 and ADR-0054 |
| [ADR-0042](ADR-0042-every-clean-landing-gets-one-check-agent.md) | Every clean landing gets one check agent, which runs only the tests it picks | Replaced by ADR-0055 |
| [ADR-0043](ADR-0043-a-landing-is-told-of-only-once-the-remote-has-it.md) | A landing is told of only once the remote has it | Accepted |
| [ADR-0044](ADR-0044-a-late-answer-is-read-at-the-next-ask.md) | An answer that comes after done stops waiting is read at the agent's next ask | Accepted |
| [ADR-0045](ADR-0045-one-check-agent-at-a-time.md) | One check agent runs at a time, in a copy whose setup brings up what the tests need | Replaced by ADR-0055 |
| [ADR-0046](ADR-0046-a-check-on-new-work-runs-the-change-s-own-tests-too.md) | A check on new work also runs the tests the change alone could break | Replaced by ADR-0055 |
| [ADR-0047](ADR-0047-every-clean-landing-ends-with-a-note.md) | Every clean landing ends with a note, and a check the server stopped is found by its note and run again | Accepted, revised by ADR-0053 and ADR-0055 |
| [ADR-0048](ADR-0048-an-agent-s-folder-has-the-remote-s-tags.md) | An agent's folder has the remote's tags, and an open red takes each later failure of its check | Accepted |
| [ADR-0049](ADR-0049-a-red-can-be-closed-as-false.md) | Anyone who can push a branch can close a red as false, with the reason | Accepted, revised in LAND-163 |
| [ADR-0050](ADR-0050-the-server-owns-what-the-tests-need-running.md) | The server owns what a repository's tests need running, in one folder of its own, and takes it down only on stop | Replaced by ADR-0055 |
| [ADR-0051](ADR-0051-a-server-takes-away-the-locks-a-dead-one-left.md) | A server takes away the lock files a dead one left in its copy of the repository | Accepted |
| [ADR-0052](ADR-0052-the-helper-answers-checks-state-and-news.md) | The helper alone answers checks, the state and the wait for news, and the core only starts work and lands it | Accepted |
| [ADR-0053](ADR-0053-a-red-is-proved-before-it-opens.md) | Landfall runs a failed test again before it opens a red, and a passing test ends one | Replaced by ADR-0055 |
| [ADR-0054](ADR-0054-a-landing-beaten-to-the-remote-lands-again.md) | A landing that someone else's push beat to the remote is landed again on top of it | Accepted |
| [ADR-0055](ADR-0055-runners-clear-landings-with-no-database.md) | Several runners clear the landings that wait, with what the repository names and no database | Accepted, revised in LAND-149, LAND-160 and LAND-163 |
| [ADR-0056](ADR-0056-one-supervising-agent-fixes-what-nobody-took-on.md) | One supervising agent, with helpers that divide the work themselves, fixes what a landing broke and nobody took on | Accepted, revised by ADR-0076 |
| [ADR-0057](ADR-0057-an-agent-works-in-a-built-copy-outside-git.md) | Built copies are kept outside the .git folder, and a merge agent's folder is set up before the work is merged in | Accepted, narrowed by ADR-0071 |
| [ADR-0058](ADR-0058-what-a-failed-setup-printed-stays-in-the-server-s-log.md) | What a failed setup printed stays in the server's log, and the remote is told only which command failed | Accepted |
| [ADR-0059](ADR-0059-work-a-merge-agent-took-is-answered-down-a-chain.md) | Work a merge agent took is answered down a chain, and no later hand-in or server loses it | Accepted |
| [ADR-0068](ADR-0068-a-run-ends-with-what-it-left-running.md) | A run in an agent's folder ends with every program it left running | Accepted |
| [ADR-0069](ADR-0069-an-agent-is-not-told-of-a-later-clash-with-its-landed-work.md) | An agent is not told when later work clashes with its landed work | Accepted |
| [ADR-0071](ADR-0071-each-agent-runs-only-what-it-needs.md) | Each agent runs only what it needs, in Claude Code's sandbox where the machine has one | Accepted, added to by ADR-0078 |
| [ADR-0072](ADR-0072-the-server-shows-what-it-is-doing.md) | The server keeps what it is doing in memory, and `landfall-server watch` asks it on a socket | Accepted, revised in LAND-160 |
| [ADR-0073](ADR-0073-an-agent-cannot-change-what-landfall-trusts-in-the-store.md) | An agent's commands cannot change what Landfall trusts in the store | Accepted |
| [ADR-0074](ADR-0074-a-running-server-goes-on-as-the-new-version.md) | Homebrew installs Landfall, and a running server goes on as the newly installed version by itself | Accepted, revised by ADR-0075 |
| [ADR-0075](ADR-0075-the-owner-changes-every-setting-on-one-screen.md) | The owner changes every setting on one screen, and the server remembers its options | Accepted, added to by ADR-0078 |
| [ADR-0076](ADR-0076-the-agent-that-broke-a-test-can-take-it-over.md) | The agent whose landing broke a test can take the red over from the fixing agent | Accepted, revised in LAND-163 |
| [ADR-0077](ADR-0077-why-the-fixing-agent-left-a-red-is-kept-with-it.md) | Why the fixing agent did not fix a red is kept with the red | Accepted |
| [ADR-0078](ADR-0078-the-owner-lists-more-commands-for-the-fixing-agent.md) | The owner lists more commands the fixing agent may run, on the server's computer | Accepted |
