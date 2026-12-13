//! The shapes requests and answers take as JSON between the command line,
//! the helper and the remote, and how each turns into the core's values.

use landfall_core::{AgentName, Answer, CheckRun, Input, News, OtherWork, OwnWork, Reply};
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
    /// The work went in on the agent's branch, after its checks were looked up or run here.
    HandedIn {
        round: usize,
        kept: usize,
        ran: usize,
        seconds: u64,
    },
    /// The shared branch moved to `on`, which the helper merged into the work, and `checks` run again on top.
    Moved {
        on: String,
        round: usize,
        checks: Vec<String>,
    },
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
    CheckFailed {
        check: String,
        printed: String,
        with: Vec<String>,
    },
    RunChecks {
        on: String,
        checks: Vec<String>,
    },
    State {
        shared: String,
        /// The shared commit the asker's open work started from, and the landings since.
        open_work: Option<(String, usize)>,
        /// Every other agent with open work, and the checks the asker shares with it.
        others: Vec<(String, Vec<String>)>,
        /// The round the asker's hand-in is on, while "I am done" carries it.
        #[serde(default)]
        handing_in: Option<usize>,
    },
    News {
        news: Vec<Heard>,
    },
    Refused {
        why: String,
    },
}

/// How one check went.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CheckTold {
    pub check: String,
    pub passed: bool,
    pub already_known: bool,
    pub printed: String,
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
    CheckFailed {
        check: String,
        printed: String,
        with: Vec<String>,
    },
    Nearby {
        check: String,
        with: Vec<String>,
    },
    /// The shared branch moved to `commit` with a change to `files`, which `checks` read;
    /// `taken_up` says a hand-in in flight merges it by itself.
    LandedNear {
        commit: String,
        checks: Vec<String>,
        files: Vec<String>,
        #[serde(default)]
        taken_up: bool,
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
            Answer::CheckFailed {
                check,
                printed,
                with,
            } => Told::CheckFailed {
                check: check.0,
                printed,
                with: names(with),
            },
            Answer::RunChecks { on, checks } => Told::RunChecks {
                on: on.0,
                checks: checks.into_iter().map(|check| check.0).collect(),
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
                handing_in: None,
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
            News::CheckFailed {
                check,
                printed,
                with,
            } => Heard::CheckFailed {
                check: check.0,
                printed,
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
