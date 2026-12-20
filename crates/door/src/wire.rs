//! The shapes requests and answers take as JSON between the command line,
//! the helper and the remote, and how each turns into the core's values.

use landfall_core::{AgentName, Answer, CheckRun, Input, KeptRed, News, OtherWork, OwnWork, Reply};
use serde::{Deserialize, Serialize};

/// One of the five requests, as the command line hands it to the helper.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "request", rename_all = "snake_case")]
pub enum Ask {
    StartWork,
    /// One check by name, or every check when there is no name.
    RunCheck {
        check: Option<String>,
    },
    Done,
    State,
    WaitForNews,
    /// A report of a red by the agent, `landfall red <check>`.
    Red {
        check: String,
    },
    /// A claim of red `red` by the agent, `landfall claim <red>`.
    Claim {
        red: u64,
    },
    /// A release of every red `holder` holds, `landfall release <branch>`.
    Release {
        holder: String,
    },
    /// The helper cleans up after the agent and ends, `landfall stop`.
    Stop,
}

/// What the helper hands back to the command line: the server's reply, or one
/// sentence saying what went wrong on the way and what to do next.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Back {
    Reply(Said),
    Problem(String),
    /// Something that happened while the request is still being carried out; the reply comes after.
    Step(Step),
}

/// One thing that happened while "I am done" waits, said as it happens.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum Step {
    /// The work went in on the agent's branch, once, and the server's answer is awaited.
    HandedIn,
}

/// The server's reply to one request: the answer, and the news kept for the agent.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Said {
    pub answer: Told,
    pub news: Vec<Heard>,
}

impl From<Reply> for Said {
    fn from(reply: Reply) -> Self {
        Said {
            answer: reply.answer.into(),
            news: reply.news.into_iter().map(Heard::from).collect(),
        }
    }
}

/// The flow's answer, with plain strings for its names and ids.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum Told {
    Started {
        folder: String,
        checks: Vec<String>,
        /// The folder was kept with its commits not handed in, rather than made afresh.
        #[serde(default)]
        kept: bool,
    },
    Checks {
        checks: Vec<CheckTold>,
        /// How long the checks took, when the helper timed them.
        #[serde(default)]
        seconds: Option<u64>,
    },
    Landed {
        commit: String,
    },
    Clash {
        files: Vec<String>,
        with: Vec<String>,
    },
    State {
        shared: String,
        /// The shared commit the asker's open work started from, and the landings since.
        open_work: Option<(String, usize)>,
        /// Every other agent with open work, and the checks the asker shares with it.
        others: Vec<(String, Vec<String>)>,
        /// Whether "I am done" is carrying the asker's hand-in.
        #[serde(default)]
        handing_in: bool,
        /// Every open red on the shared branch.
        #[serde(default)]
        reds: Vec<RedTold>,
        /// What became of the last hand-in a merge agent took, as the helper last read it.
        #[serde(default)]
        merge: Option<Merge>,
        /// The commit the asker's last work landed as, until work starts again.
        #[serde(default)]
        landed: Option<String>,
    },
    News {
        news: Vec<Heard>,
    },
    /// The server took a red report and announced it as red `red`.
    Reported {
        red: u64,
        check: String,
    },
    /// The asker now holds red `red`.
    Claimed {
        red: u64,
        check: String,
    },
    /// Someone else holds red `red`.
    Taken {
        red: u64,
        check: String,
        by: String,
    },
    /// A landing fixed red `red`, so no claim was taken.
    AlreadyFixed {
        red: u64,
        check: String,
        commit: String,
    },
    /// Red `red` is closed as false by `by`, for the reason `why`.
    Closed {
        red: u64,
        check: String,
        by: String,
        why: String,
    },
    /// The reds `holder` held are open and unclaimed again in `reds`, and `with_fix` lists the reds kept with the fix `holder` handed in.
    Released {
        holder: String,
        reds: Vec<u64>,
        /// The reds that stay with the holder's handed-in fix, which has no answer yet.
        #[serde(default)]
        with_fix: Vec<u64>,
    },
    Refused {
        why: String,
    },
    /// The server has the hand-in and a merge agent is combining it, so the agent has nothing more to do.
    Combining,
    /// The helper took away what it kept for the agent and ends.
    Stopped,
}

/// What became of a hand-in that was taken for a merge agent, as the helper last read it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "merge", rename_all = "snake_case")]
pub enum Merge {
    Combining,
    Landed { commit: String },
    NotLanded { why: String },
}

/// How one check went.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CheckTold {
    pub check: String,
    pub passed: bool,
    pub already_known: bool,
    pub printed: String,
}

/// One open red on the shared branch, as the remote and the helper say it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RedTold {
    /// Its number on the server.
    pub red: u64,
    pub check: String,
    pub printed: String,
    pub landings: Vec<String>,
    /// When it was reported, in seconds since 1970.
    pub since: u64,
    /// The branch that holds it, when one does.
    #[serde(default)]
    pub claimed_by: Option<String>,
    /// The landing that fixed it, once one has.
    #[serde(default)]
    pub fixed: Option<String>,
    /// The branch that closed it as false, once one has.
    #[serde(default)]
    pub closed_by: Option<String>,
    /// Why it was closed as false.
    #[serde(default)]
    pub closed_why: Option<String>,
}

impl From<KeptRed> for RedTold {
    fn from(kept: KeptRed) -> Self {
        RedTold {
            red: kept.number,
            check: kept.red.check.0,
            printed: kept.red.printed,
            landings: kept
                .red
                .landings
                .into_iter()
                .map(|commit| commit.0)
                .collect(),
            since: kept.since,
            claimed_by: kept.claimed.map(|agent| agent.0),
            fixed: kept.fixed.map(|commit| commit.0),
            closed_by: kept.closed.as_ref().map(|(by, _)| by.0.clone()),
            closed_why: kept.closed.map(|(_, why)| why),
        }
    }
}

/// The answer to a close, read from the red as it stands after it: closed, or fixed before the close came.
pub fn close_told(kept: KeptRed) -> Told {
    let red = kept.number;
    let check = kept.red.check.0;
    match (kept.fixed, kept.closed) {
        (Some(commit), _) => Told::AlreadyFixed {
            red,
            check,
            commit: commit.0,
        },
        (None, Some((by, why))) => Told::Closed {
            red,
            check,
            by: by.0,
            why,
        },
        (None, None) => Told::Refused {
            why: "the server did not take the close".to_string(),
        },
    }
}

/// The answer to a claim by `asker`, read from the red as it stands after the claim.
pub fn claim_told(kept: KeptRed, asker: &str) -> Told {
    let red = kept.number;
    let check = kept.red.check.0;
    // A red closed as false is not there to be claimed, and the asker is told who closed it and why.
    if let Some((by, why)) = kept.closed {
        return Told::Closed {
            red,
            check,
            by: by.0,
            why,
        };
    }
    match (kept.fixed, kept.claimed) {
        (Some(commit), _) => Told::AlreadyFixed {
            red,
            check,
            commit: commit.0,
        },
        (None, Some(by)) if by.0 == asker => Told::Claimed { red, check },
        (None, Some(by)) => Told::Taken {
            red,
            check,
            by: by.0,
        },
        (None, None) => Told::Refused {
            why: "the server did not take the claim".to_string(),
        },
    }
}

/// One piece of news.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "news", rename_all = "snake_case")]
pub enum Heard {
    Landed {
        commit: String,
    },
    Clash {
        files: Vec<String>,
        with: Vec<String>,
    },
    Nearby {
        check: String,
        with: Vec<String>,
    },
    /// The shared branch moved to `commit` with a change to `files`, which `checks` read.
    LandedNear {
        commit: String,
        checks: Vec<String>,
        files: Vec<String>,
    },
    /// A red on the shared branch, announced to every listener.
    Red(RedTold),
    /// A red told before is now held by `by`.
    RedClaimed {
        red: u64,
        check: String,
        by: String,
    },
    /// A red told before is now fixed by the landing `commit`.
    RedFixed {
        red: u64,
        check: String,
        commit: String,
    },
    /// A red told before is open and unclaimed again.
    RedReleased {
        red: u64,
        check: String,
    },
    /// A red told before is closed as false by `by`, for the reason `why`.
    RedClosed {
        red: u64,
        check: String,
        by: String,
        why: String,
    },
}

fn names(agents: Vec<AgentName>) -> Vec<String> {
    agents.into_iter().map(|agent| agent.0).collect()
}

impl From<Answer> for Told {
    fn from(answer: Answer) -> Self {
        match answer {
            Answer::Started { folder, checks } => Told::Started {
                folder: folder.0,
                checks: checks.into_iter().map(|check| check.0).collect(),
                kept: false,
            },
            Answer::Checks(checks) => Told::Checks {
                checks: checks
                    .into_iter()
                    .map(|answer| CheckTold {
                        check: answer.check.0,
                        passed: answer.passed,
                        already_known: answer.already_known,
                        printed: answer.printed,
                    })
                    .collect(),
                seconds: None,
            },
            Answer::Landed { commit } => Told::Landed { commit: commit.0 },
            Answer::Clash { files, with } => Told::Clash {
                files,
                with: names(with),
            },
            Answer::State {
                shared,
                open_work,
                others,
            } => Told::State {
                shared: shared.0,
                open_work: open_work.map(
                    |OwnWork {
                         started,
                         landings_since,
                     }| (started.0, landings_since),
                ),
                others: others
                    .into_iter()
                    .map(
                        |OtherWork {
                             agent,
                             shared_checks,
                         }| {
                            (
                                agent.0,
                                shared_checks.into_iter().map(|check| check.0).collect(),
                            )
                        },
                    )
                    .collect(),
                handing_in: false,
                reds: vec![],
                merge: None,
                landed: None,
            },
            Answer::News(news) => Told::News {
                news: news.into_iter().map(Heard::from).collect(),
            },
            Answer::Refused(why) => Told::Refused { why },
        }
    }
}

impl From<News> for Heard {
    fn from(news: News) -> Self {
        match news {
            News::Landed(commit) => Heard::Landed { commit: commit.0 },
            News::Clash { files, with } => Heard::Clash {
                files,
                with: names(with),
            },
            News::Nearby { check, with } => Heard::Nearby {
                check: check.0,
                with: names(with),
            },
        }
    }
}

/// One run of a check, as an agent reports it with a hand-in.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Ran {
    pub passed: bool,
    /// Each input: its path, its content id or none, and whether it was only looked at.
    pub inputs: Vec<(String, Option<String>, bool)>,
    pub printed_last: String,
}

impl From<CheckRun> for Ran {
    fn from(run: CheckRun) -> Self {
        Ran {
            passed: run.passed,
            inputs: run
                .inputs
                .into_iter()
                .map(|input| (input.path, input.content, input.looked))
                .collect(),
            printed_last: run.printed_last,
        }
    }
}

impl From<Ran> for CheckRun {
    fn from(ran: Ran) -> Self {
        CheckRun {
            passed: ran.passed,
            inputs: ran
                .inputs
                .into_iter()
                .map(|(path, content, looked)| Input {
                    path,
                    content,
                    looked,
                })
                .collect(),
            printed_last: ran.printed_last,
        }
    }
}
