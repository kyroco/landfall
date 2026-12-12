//! The shapes requests, answers and calls take as JSON between the command
//! line, the helper and the server, and how each turns into the core's values.

use base64::Engine;
use landfall_core::{
    AgentName, Answer, CheckName, CheckRun, Checks, CommitId, CopyState, Fault, Folder, Input,
    News, OtherWork, OwnWork, Reply, Request,
};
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

/// A request as the helper sends it to the server: "I am done" carries the
/// agent's new commits as a git pack, in base64.
#[derive(Debug, Serialize, Deserialize)]
pub struct Sent {
    /// Names the request, so one sent again after its answer was lost is not done twice.
    pub ticket: String,
    #[serde(flatten)]
    pub ask: Ask,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack: Option<String>,
}

impl Sent {
    /// The core's request this stands for.
    pub fn request(self) -> Result<Request, Fault> {
        Ok(match self.ask {
            Ask::StartWork => Request::StartWork,
            Ask::RunCheck { check: Some(name) } => Request::RunCheck(Checks::One(CheckName(name))),
            Ask::RunCheck { check: None } => Request::RunCheck(Checks::Every),
            Ask::Done => Request::Done(unpack(self.pack.as_deref().unwrap_or_default())?),
            Ask::State => Request::State,
            Ask::WaitForNews => Request::WaitForNews,
        })
    }
}

/// The ticket a request was sent under, as the helper asks for its answer.
#[derive(Debug, Serialize, Deserialize)]
pub struct Ticket {
    pub ticket: String,
}

/// What the helper hands back to the command line: the server's reply, or one
/// sentence saying what went wrong on the way and what to do next.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Back {
    Reply(Said),
    Problem(String),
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
    },
    Checks {
        checks: Vec<CheckTold>,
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
        copy: Copy,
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

/// How GitHub's copy stands.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Copy {
    NotSet,
    NotReached,
    UpToDate,
    Behind(usize),
    HasOtherCommits,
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
    /// The shared branch moved to `commit` with a change to `files`, which `check` read.
    LandedNear {
        commit: String,
        check: String,
        files: Vec<String>,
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
                copy,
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
                copy: match copy {
                    CopyState::NotSet => Copy::NotSet,
                    CopyState::NotReached => Copy::NotReached,
                    CopyState::UpToDate => Copy::UpToDate,
                    CopyState::Behind(landings) => Copy::Behind(landings),
                    CopyState::HasOtherCommits => Copy::HasOtherCommits,
                },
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

/// A job the server hands the helper of one agent: the calls of the
/// `AgentFiles` and `CheckRunner` points the flow makes. A pack holds the
/// commits the helper lacks, in base64, and is empty when it lacks none.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "call", rename_all = "snake_case")]
pub enum Call {
    Give {
        at: String,
        pack: String,
    },
    HandedIn,
    Content {
        path: String,
    },
    Contents {
        paths: Vec<String>,
    },
    Checks,
    RunInFolder {
        check: String,
    },
    ChecksOn {
        at: String,
        pack: String,
    },
    RunOn {
        check: String,
        at: String,
        pack: String,
    },
}

impl Call {
    /// What the call is, for a log line, with no path, name or content in it.
    pub fn kind(&self) -> &'static str {
        match self {
            Call::Give { .. } => "give a folder",
            Call::HandedIn => "say which commit the folder holds",
            Call::Content { .. } => "name a path's content",
            Call::Contents { .. } => "name many paths' content",
            Call::Checks => "list the checks",
            Call::RunInFolder { .. } => "run a check in the folder",
            Call::ChecksOn { .. } => "list the checks of a merge",
            Call::RunOn { .. } => "run a check on a merge",
        }
    }
}

/// The helper's answer to one call: a plain value or the fault's words.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Done {
    Folder(String),
    Commit(String),
    Content(Option<String>),
    Contents(Vec<Option<String>>),
    Names(Vec<String>),
    Run(Ran),
    Fault(String),
}

/// One run of a check, as the helper hands it back.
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

impl Done {
    /// The answer to a call that hands back a folder.
    pub fn folder(answer: Result<Folder, Fault>) -> Self {
        answer.map_or_else(|f| Done::Fault(f.0), |folder| Done::Folder(folder.0))
    }

    pub fn commit(answer: Result<CommitId, Fault>) -> Self {
        answer.map_or_else(|f| Done::Fault(f.0), |commit| Done::Commit(commit.0))
    }

    pub fn content(answer: Result<Option<String>, Fault>) -> Self {
        answer.map_or_else(|f| Done::Fault(f.0), Done::Content)
    }

    pub fn contents(answer: Result<Vec<Option<String>>, Fault>) -> Self {
        answer.map_or_else(|f| Done::Fault(f.0), Done::Contents)
    }

    pub fn names(answer: Result<Vec<CheckName>, Fault>) -> Self {
        answer.map_or_else(
            |f| Done::Fault(f.0),
            |names| Done::Names(names.into_iter().map(|name| name.0).collect()),
        )
    }

    pub fn run(answer: Result<CheckRun, Fault>) -> Self {
        answer.map_or_else(|f| Done::Fault(f.0), |run| Done::Run(run.into()))
    }
}

/// The plain value of `done`, or a fault when the helper failed or answered
/// with another kind of value than the call asks for.
pub fn expect<T>(done: Done, take: impl FnOnce(Done) -> Option<T>) -> Result<T, Fault> {
    match done {
        Done::Fault(words) => Err(Fault(words)),
        other => take(other).ok_or_else(|| {
            Fault("the helper answered a call with the wrong kind of value".to_string())
        }),
    }
}

pub fn pack(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub fn unpack(text: &str) -> Result<Vec<u8>, Fault> {
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(|_| Fault("a git pack came in a form that is not base64".to_string()))
}
