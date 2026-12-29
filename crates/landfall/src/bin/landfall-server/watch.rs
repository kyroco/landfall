//! `landfall-server watch`: a screen in the terminal that shows what the
//! repository's server is doing now and what it did lately (ADR-0072). The
//! server fills the core's `Board` with `Showing`, which keeps this in memory
//! and answers it, when asked, on a socket only its owner can reach. Neither
//! side ever holds what a file or a test says, only names, steps and times, and
//! the reason a test's command gives for not running it here.

use std::collections::{BTreeMap, VecDeque};
use std::io::{IsTerminal, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use landfall_core::{Board, CommitId, Event, FIXER, Job, JobKind, NewsDesk, Untested};
use serde::{Deserialize, Serialize};

use crate::saved::Options;

/// How many finished things the server remembers, which is days of work and little memory.
const REMEMBERED: usize = 5000;
/// How long either side waits for the other to read or write.
const PATIENCE: Duration = Duration::from_secs(5);
/// How often the screen is drawn again.
const REDRAW: Duration = Duration::from_secs(1);
/// How many rows one kind of worker gets.
const ROWS: usize = 8;
/// How long after the next look for work was due the screen points out that there was none.
const LATE: u64 = 30;

/// What the server answers: everything the screen shows. Times are how many seconds ago, but for `Done::at`.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Told {
    repository: String,
    branch: String,
    up: u64,
    /// How long the server waits between two looks for work, 0 from an older server, which does not say.
    every: u64,
    looked: Option<u64>,
    /// The tests that failed when they last ran, with a red or without one.
    failing: Vec<String>,
    /// The tests there is no result for, and those that cannot run on the server's machine, each with why.
    no_result: Vec<(String, String)>,
    not_here: Vec<(String, String)>,
    jobs: Vec<Doing>,
    reds: Vec<Open>,
    done: Vec<Done>,
    /// The options the server runs with, its branch always among them, or None from an older server, which does not say.
    pub(crate) options: Option<Options>,
}

/// One worker now.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Doing {
    kind: String,
    name: String,
    files: Vec<String>,
    /// What it is doing, and since when it does that.
    doing: String,
    doing_for: u64,
    /// How long it has been at work.
    at_work: u64,
}

/// One open red.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Open {
    number: u64,
    check: String,
    held_by: Option<String>,
}

/// One thing that was done.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Done {
    /// When, in seconds since 1970.
    at: u64,
    who: String,
    said: String,
    color: Color,
}

#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub(crate) enum Color {
    #[default]
    Plain,
    Bold,
    Dim,
    Green,
    Blue,
    Yellow,
    Red,
    Purple,
}

impl Color {
    fn code(self) -> &'static str {
        match self {
            Color::Plain => "",
            Color::Bold => "1",
            Color::Dim => "2",
            Color::Green => "32",
            Color::Blue => "1;34",
            Color::Yellow => "1;33",
            Color::Red => "1;31",
            Color::Purple => "1;35",
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The server's side: what it is doing and has done, kept in memory.
pub(crate) struct Showing {
    repository: String,
    branch: String,
    every: Duration,
    options: Options,
    began: Instant,
    news: Arc<dyn NewsDesk>,
    kept: Mutex<Kept>,
}

#[derive(Default)]
struct Kept {
    last_id: u64,
    jobs: BTreeMap<u64, At>,
    done: VecDeque<Done>,
    /// Whose work each landing was, so a red can name it.
    landed: VecDeque<(CommitId, String)>,
    looked: Option<Instant>,
    failing: Vec<String>,
    untested: Untested,
}

/// One job, since when it is at work, and what it does since when.
struct At {
    job: Job,
    began: Instant,
    doing: String,
    since: Instant,
}

impl Showing {
    pub(crate) fn new(
        repository: &str,
        branch: &str,
        every: Duration,
        options: Options,
        news: Arc<dyn NewsDesk>,
    ) -> Self {
        Showing {
            repository: repository.to_string(),
            branch: branch.to_string(),
            every,
            options,
            began: Instant::now(),
            news,
            kept: Mutex::default(),
        }
    }

    /// Whether the server has nothing in hand, so it can start again without cutting anything short.
    pub(crate) fn idle(&self) -> bool {
        lock(&self.kept).jobs.is_empty()
    }

    fn told(&self) -> Told {
        let reds = self
            .news
            .reds()
            .unwrap_or_default()
            .into_iter()
            .filter(|kept| kept.fixed.is_none() && kept.closed.is_none())
            .map(|kept| Open {
                number: kept.number,
                check: kept.red.check.0,
                held_by: kept.claimed.map(|agent| named(&agent.0)),
            })
            .collect();
        let kept = lock(&self.kept);
        Told {
            repository: self.repository.clone(),
            branch: self.branch.clone(),
            up: self.began.elapsed().as_secs(),
            every: self.every.as_secs(),
            looked: kept.looked.map(|at| at.elapsed().as_secs()),
            failing: kept.failing.clone(),
            no_result: kept.untested.no_result.clone(),
            not_here: kept.untested.not_here.clone(),
            jobs: kept
                .jobs
                .values()
                .map(|at| Doing {
                    kind: kind(at.job.kind).to_string(),
                    name: named(&at.job.name),
                    files: at.job.files.clone(),
                    doing: at.doing.clone(),
                    doing_for: at.since.elapsed().as_secs(),
                    at_work: at.began.elapsed().as_secs(),
                })
                .collect(),
            reds,
            done: kept.done.iter().cloned().collect(),
            options: Some(self.options.clone()),
        }
    }

    /// Answers whoever asks on the socket of each of `repositories`, the names the repository goes by, for as long as the server runs. The lock the server holds for each name means no other server listens there, so a socket found there was left by one that ended.
    pub(crate) fn answer(self: &Arc<Self>, repositories: &[String]) -> Result<(), String> {
        for repository in repositories {
            let at = socket(repository)?;
            let _ = std::fs::remove_file(&at);
            // The folder is closed to others first, since a socket is open to whoever the umask lets in until its own mode is set.
            let closed = at.parent().map_or(Ok(()), |folder| {
                std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700))
            });
            let listener = closed
                .and_then(|()| UnixListener::bind(&at))
                .and_then(|listener| {
                    std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o600))?;
                    Ok(listener)
                })
                .map_err(|e| {
                    format!(
                        "landfall-server watch cannot show this server, since it could not listen at {} ({e}); everything else works.",
                        at.display()
                    )
                })?;
            let showing = self.clone();
            std::thread::spawn(move || {
                for asker in listener.incoming() {
                    let Ok(mut asker) = asker else {
                        // Refused for now, as when too many files are open.
                        std::thread::sleep(REDRAW);
                        continue;
                    };
                    let _ = asker.set_write_timeout(Some(PATIENCE));
                    if let Ok(told) = serde_json::to_vec(&showing.told()) {
                        let _ = asker.write_all(&told);
                    }
                }
            });
        }
        Ok(())
    }
}

impl Board for Showing {
    fn began(&self, job: Job) -> u64 {
        let now = Instant::now();
        let mut kept = lock(&self.kept);
        kept.last_id += 1;
        let id = kept.last_id;
        kept.jobs.insert(
            id,
            At {
                job,
                began: now,
                doing: String::new(),
                since: now,
            },
        );
        id
    }

    fn now(&self, id: u64, doing: &str) {
        if let Some(at) = lock(&self.kept).jobs.get_mut(&id) {
            at.doing = doing.to_string();
            at.since = Instant::now();
        }
    }

    fn renamed(&self, id: u64, job: Job) {
        if let Some(at) = lock(&self.kept).jobs.get_mut(&id) {
            at.job = job;
        }
    }

    fn ended(&self, id: u64) {
        lock(&self.kept).jobs.remove(&id);
    }

    fn failing(&self, tests: Vec<String>) {
        lock(&self.kept).failing = tests;
    }

    fn untested(&self, tests: Untested) {
        lock(&self.kept).untested = tests;
    }

    fn looked(&self) {
        lock(&self.kept).looked = Some(Instant::now());
    }

    fn happened(&self, event: Event) {
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        let mut kept = lock(&self.kept);
        if let Event::Landed { agent, landed, .. } = &event {
            let agent = named(&agent.0);
            kept.landed.push_back((landed.clone(), agent));
            if kept.landed.len() > REMEMBERED {
                kept.landed.pop_front();
            }
        }
        let (who, said, color) = in_words(event, |commit| {
            kept.landed
                .iter()
                .rev()
                .find(|(landed, _)| landed == commit)
                .map(|(_, agent)| agent.clone())
        });
        kept.done.push_back(Done {
            at,
            who,
            said,
            color,
        });
        if kept.done.len() > REMEMBERED {
            kept.done.pop_front();
        }
    }
}

/// An event as the screen words it: who, what and its color. `whose` says whose landing a commit was.
fn in_words(event: Event, whose: impl Fn(&CommitId) -> Option<String>) -> (String, String, Color) {
    let long = |took: Duration| match took.as_secs() {
        0 => "under 1 s".to_string(),
        secs => span(secs),
    };
    let tests = "tests".to_string();
    let red = |number: u64| format!("red {number}");
    match event {
        Event::Landed {
            agent,
            took,
            combined,
            ..
        } => match combined {
            None => (
                named(&agent.0),
                format!("landed in {}", long(took)),
                Color::Green,
            ),
            Some(combined) => (
                named(&agent.0),
                format!(
                    "clashed, combined by a merge agent in {}, landed",
                    long(combined)
                ),
                Color::Yellow,
            ),
        },
        Event::NotLanded { agent, why } => {
            (named(&agent.0), format!("not landed: {why}"), Color::Red)
        }
        Event::Tested {
            landings,
            passed,
            failed,
            no_result,
            took,
        } => {
            let on = format!("on {}, in {}", counted(landings, "landing"), long(took));
            let without = match no_result {
                0 => String::new(),
                some => format!(", {some} with no result"),
            };
            if failed > 0 {
                let said = format!("{failed} failed, {passed} passed{without} {on}");
                (tests, said, Color::Red)
            } else if no_result > 0 {
                (
                    tests,
                    format!("{passed} passed{without} {on}"),
                    Color::Yellow,
                )
            } else if passed == 0 {
                (tests, format!("nothing to run {on}"), Color::Green)
            } else {
                (tests, format!("passed {on}"), Color::Green)
            }
        }
        Event::NotTested { landings, why } => (
            tests,
            format!("not run on {}: {why}", counted(landings, "landing")),
            Color::Red,
        ),
        Event::Broke { number, check, on } => {
            let on = on
                .and_then(|commit| whose(&commit))
                .map_or(String::new(), |agent| format!(" on {agent}"));
            (red(number), format!("{} failed{on}", check.0), Color::Red)
        }
        Event::Fixed { number, check } => {
            (red(number), format!("{} is fixed", check.0), Color::Green)
        }
        Event::Closed { number, check } => (
            red(number),
            format!("{} was closed as a false alarm", check.0),
            Color::Green,
        ),
        Event::Fixing { reds, made, took } => {
            let numbers: Vec<String> = reds.iter().map(u64::to_string).collect();
            let what = if reds.len() == 1 { "red" } else { "reds" };
            let on = format!("{what} {} after {}", numbers.join(", "), long(took));
            let (said, color) = if made {
                (format!("handed in a fix for {on}"), Color::Purple)
            } else {
                (format!("made no fix for {on}"), Color::Yellow)
            };
            (named(FIXER), said, color)
        }
    }
}

/// A name as the screen shows it, where the fixer is called what the rows call it.
fn named(name: &str) -> String {
    name.replace(FIXER, "fixing agent")
}

/// The word a kind of worker goes by between the server and the screen.
fn kind(kind: JobKind) -> &'static str {
    match kind {
        JobKind::Landing => "landing",
        JobKind::Merging => "merging",
        JobKind::Waiting => "waiting",
        JobKind::Testing => "testing",
        JobKind::Runner => "runner",
        JobKind::Fixing => "fixing",
        JobKind::Helper => "helper",
    }
}

fn counted(number: usize, what: &str) -> String {
    if number == 1 {
        format!("1 {what}")
    } else {
        format!("{number} {what}s")
    }
}

/// So many seconds, in words.
fn span(secs: u64) -> String {
    match (secs / 3600, secs / 60 % 60, secs % 60) {
        (0, 0, secs) => format!("{secs} s"),
        (0, minutes, secs) => format!("{minutes} min {secs:02} s"),
        (hours, minutes, _) => format!("{hours} h {minutes} min"),
    }
}

/// Where the server of `repository` answers: beside its lock, and short, since a socket's path may be only about 100 characters long.
pub(crate) fn socket(repository: &str) -> Result<PathBuf, String> {
    Ok(super::servers()?.join(format!("{:016x}.sock", super::fnv(repository.as_bytes()))))
}

/// Asks the server at the first of `sockets` where one answers. An answer this version cannot read is an error that says what to do.
pub(crate) fn ask(sockets: &[PathBuf]) -> Result<Option<Told>, String> {
    for at in sockets {
        let Ok(mut server) = UnixStream::connect(at) else {
            continue;
        };
        let _ = server.set_read_timeout(Some(PATIENCE));
        let mut told = Vec::new();
        if server.read_to_end(&mut told).is_err() || told.is_empty() {
            continue;
        }
        return serde_json::from_slice(&told).map(Some).map_err(|_| {
            "The server that runs is another version of Landfall; stop it and start it again."
                .to_string()
        });
    }
    Ok(None)
}

/// Shows the server of the first of `repositories` that answers, with what it did in the `last` seconds: again and again in a terminal, and once anywhere else. `log` is where a server of this clone started with --stay-up writes its log.
pub(crate) fn watch(repositories: &[String], last: Duration, log: &Path) -> Result<(), String> {
    let sockets = repositories
        .iter()
        .map(|repository| socket(repository))
        .collect::<Result<Vec<_>, _>>()?;
    let mut out = std::io::stdout();
    let terminal = out.is_terminal();
    let color = terminal && std::env::var_os("NO_COLOR").is_none_or(|set| set.is_empty());
    loop {
        let (columns, rows) = size();
        // The tests listed by name get at most a third of the terminal, so that what was done still shows, and a name half its width, so that what is said of it does. Where the output is no terminal, every test is listed, and whole.
        let (tests, wide) = if terminal {
            (ROWS.max(rows / 3), columns / 2)
        } else {
            (usize::MAX, usize::MAX)
        };
        let lines = match ask(&sockets)? {
            Some(told) => screen(&told, last.as_secs(), tests, wide),
            None => not_answering(&repositories[0], log),
        };
        let mut drawn = String::new();
        if terminal {
            // The screen is written over in place, so it does not flicker, and never past its last row, which would scroll it.
            drawn.push_str("\x1b[H");
            for line in lines.iter().take(rows.saturating_sub(1)) {
                drawn.push_str(&painted(line, columns, color));
                drawn.push_str("\x1b[K\n");
            }
            drawn.push_str("\x1b[J");
        } else {
            for line in &lines {
                drawn.push_str(&painted(line, usize::MAX, color));
                drawn.push('\n');
            }
        }
        let written = out.write_all(drawn.as_bytes()).and_then(|()| out.flush());
        // A closed pipe or terminal is somebody done watching.
        if written.is_err() || !terminal {
            return Ok(());
        }
        std::thread::sleep(REDRAW);
    }
}

/// How many columns and rows the terminal has.
pub(crate) fn size() -> (usize, usize) {
    // SAFETY: the call only writes `size`, which outlives it.
    let size = unsafe {
        let mut size: libc::winsize = std::mem::zeroed();
        (libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut size) == 0).then_some(size)
    };
    size.filter(|size| size.ws_col > 0 && size.ws_row > 0)
        .map_or((80, 24), |size| (size.ws_col.into(), size.ws_row.into()))
}

/// One line of the screen: pieces of text, each in its color.
pub(crate) type Line = Vec<(Color, String)>;

/// How many columns `letter` takes on the terminal: none for one that would steer it or turn the text around it, which is never written.
pub(crate) fn wide(letter: char) -> usize {
    unicode_width::UnicodeWidthChar::width(letter).unwrap_or(0)
}

/// `line` as the terminal takes it, at most `columns` wide.
pub(crate) fn painted(line: &Line, columns: usize, color: bool) -> String {
    let mut left = columns;
    let mut out = String::new();
    for (paint, text) in line {
        // Branches, files and tests are named by whoever pushes, so nothing in a name may steer the terminal.
        let mut fits = String::new();
        for letter in text.chars().filter(|letter| wide(*letter) > 0) {
            if wide(letter) > left {
                left = 0;
                break;
            }
            left -= wide(letter);
            fits.push(letter);
        }
        let text = fits;
        if color && *paint != Color::Plain && !text.is_empty() {
            out.push_str(&format!("\x1b[{}m{text}\x1b[0m", paint.code()));
        } else {
            out.push_str(&text);
        }
    }
    out
}

/// The repository without the host everybody knows, and what that host is called.
pub(crate) fn title(repository: &str) -> (&str, &str) {
    match repository.strip_prefix("github.com/") {
        Some(short) => (short, "GitHub"),
        None => (repository, "the remote"),
    }
}

fn not_answering(repository: &str, log: &Path) -> Vec<Line> {
    let mut lines = vec![
        vec![
            (Color::Bold, title(repository).0.to_string()),
            (Color::Plain, "   ".to_string()),
            (Color::Red, "Landfall · not answering".to_string()),
        ],
        vec![],
        plain("  If it is not running, start it with: landfall-server start --stay-up".to_string()),
    ];
    if log.is_file() {
        lines.push(plain(format!("  Its log: {}", log.display())));
    }
    lines
}

fn plain(text: String) -> Line {
    vec![(Color::Plain, text)]
}

/// Everything the screen shows of `told`, with `most` rows for the tests listed by name, each name at most `wide`, and what was done in the `last` seconds.
fn screen(told: &Told, last: u64, most: usize, wide: usize) -> Vec<Line> {
    let (repository, host) = title(&told.repository);
    let (state, color) = match (told.reds.len(), told.failing.len()) {
        (0, 0) => ("green".to_string(), Color::Green),
        // No red is opened for a test that failed before Landfall first ran it, since no landing broke it.
        (0, failing) => (
            format!("has {}", counted(failing, "failing test")),
            Color::Yellow,
        ),
        _ => ("red".to_string(), Color::Red),
    };
    let looked = match told.looked {
        Some(ago) if ago >= told.every + LATE => (
            Color::Yellow,
            format!("last reached {host} {} ago", span(ago)),
        ),
        Some(ago) => (Color::Plain, format!("looked at {host} {} ago", span(ago))),
        None => (Color::Yellow, format!("has not reached {host} yet")),
    };
    let mut lines = vec![
        vec![
            (Color::Bold, repository.to_string()),
            (Color::Plain, "   ".to_string()),
            (color, format!("{} {state}", told.branch)),
            (Color::Plain, format!("   up {}   ", span(told.up))),
            looked,
        ],
        vec![],
        vec![(Color::Bold, "NOW".to_string())],
    ];
    let of =
        |kind: &str| -> Vec<&Doing> { told.jobs.iter().filter(|job| job.kind == kind).collect() };
    // One worker is told on the row itself, and more each on a row below it.
    let shared = |rows: Vec<(String, String)>| match &rows[..] {
        [(name, more)] => (format!("{name}, {more}"), vec![]),
        _ => (String::new(), rows),
    };

    let landing = of("landing");
    let (beside, rows) = shared(
        landing
            .iter()
            .map(|job| (job.name.clone(), span(job.at_work)))
            .collect(),
    );
    section(&mut lines, "Landing", landing.len(), Color::Blue, beside);
    below(&mut lines, rows);

    let merging = of("merging");
    section(
        &mut lines,
        "Merge agents",
        merging.len(),
        Color::Yellow,
        String::new(),
    );
    let merges = merging.iter().map(|job| {
        let mut more = vec![job.files.join(", "), span(job.at_work), job.doing.clone()];
        more.retain(|part| !part.is_empty());
        (format!("{} + {}", job.name, told.branch), more.join(", "))
    });
    below(&mut lines, merges.collect());

    let runners = of("runner");
    let run = of("testing").first().map_or(String::new(), |run| {
        let done = if run.doing.is_empty() {
            String::new()
        } else {
            format!("{}, ", run.doing)
        };
        format!("{done}for {}", run.name)
    });
    section(&mut lines, "Test runners", runners.len(), Color::Blue, run);
    let each = runners.iter().map(|job| {
        let more = if job.doing == "done" {
            job.doing.clone()
        } else {
            format!("{}, {}", job.doing, span(job.doing_for))
        };
        (job.name.clone(), more)
    });
    below(&mut lines, each.collect());

    let fixing = of("fixing");
    let on = fixing.first().map_or(String::new(), |job| {
        format!("{}, {}, {}", job.name, span(job.at_work), job.doing)
    });
    section(&mut lines, "Fixing agent", fixing.len(), Color::Purple, on);
    let helpers = of("helper");
    let each = helpers
        .iter()
        .map(|job| (job.name.clone(), job.doing.clone()));
    below(&mut lines, each.collect());

    let waiting = of("waiting").len();
    let what = match waiting {
        0 => "",
        1 => "landing not tested yet",
        _ => "landings not tested yet",
    };
    section(
        &mut lines,
        "Waiting",
        waiting,
        Color::Blue,
        what.to_string(),
    );

    // Each failing test is on a row of its own, first those with an open red.
    let reds = told.reds.iter().map(|red| {
        let held = match &red.held_by {
            Some(agent) if agent == "fixing agent" => "held by the fixing agent".into(),
            Some(agent) => format!("held by {agent}"),
            None => "nobody has claimed it".to_string(),
        };
        let said = format!("red {}, {held}", red.number);
        (Color::Red, red.check.clone(), said)
    });
    let others = told
        .failing
        .iter()
        .filter(|test| told.reds.iter().all(|red| red.check != **test))
        .map(|test| (Color::Yellow, test.clone(), "no open red".to_string()));
    let tests: Vec<_> = reds.chain(others).collect();
    let color = tests.first().map_or(Color::Green, |(color, ..)| *color);
    section(
        &mut lines,
        "Failing tests",
        tests.len(),
        color,
        String::new(),
    );
    let why = |color: Color, tests: &[(String, String)]| -> Vec<_> {
        let rows = tests.iter();
        rows.map(|(test, why)| (color, test.clone(), why.clone()))
            .collect()
    };
    let no_result = why(Color::Yellow, &told.no_result);
    let not_here = why(Color::Dim, &told.not_here);
    // The first lists come first, but each later one keeps two rows, for a name and how many more there are, and the quiet one never takes over half.
    let room = most.saturating_sub(no_result.len().min(2) + not_here.len().min(2));
    let left = most.saturating_sub(tests.len().min(room));
    tests_below(&mut lines, tests, room, wide);

    let room = left.saturating_sub(not_here.len().min(2));
    let left = left.saturating_sub(no_result.len().min(room));
    if !no_result.is_empty() {
        let count = no_result.len();
        section(&mut lines, "No result", count, Color::Yellow, String::new());
        tests_below(&mut lines, no_result, room, wide);
    }

    // Skipped on purpose, so the whole list is quiet.
    let from = lines.len();
    section(
        &mut lines,
        "Can't run here",
        not_here.len(),
        Color::Dim,
        String::new(),
    );
    tests_below(&mut lines, not_here, left.min(most / 2), wide);
    if !told.not_here.is_empty() {
        for (color, _) in lines[from..].iter_mut().flatten() {
            *color = Color::Dim;
        }
    }

    lines.push(vec![]);
    lines.push(vec![(Color::Bold, format!("LAST {}", heading(last)))]);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let from = now.saturating_sub(last);
    let done: Vec<&Done> = told.done.iter().filter(|done| done.at >= from).collect();
    if done.is_empty() {
        lines.push(vec![(Color::Dim, "  nothing".to_string())]);
    }
    let wide = done
        .iter()
        .map(|done| done.who.chars().count())
        .max()
        .unwrap_or(0)
        .min(40);
    let today = clock(now, "%F");
    // The day is said only when some of it was not today.
    let format = if done.iter().all(|done| clock(done.at, "%F") == today) {
        "%-I:%M %p"
    } else {
        "%b %-d %-I:%M %p"
    };
    let width = format.len().max(8);
    for done in done.iter().rev() {
        lines.push(vec![
            (Color::Dim, format!("  {:>width$}", clock(done.at, format))),
            (Color::Plain, format!("  {:<wide$}  ", done.who)),
            (done.color, done.said.clone()),
        ]);
    }
    lines
}

/// The row that counts one kind of worker, green at 0, with `beside` after the number.
fn section(lines: &mut Vec<Line>, name: &str, count: usize, color: Color, beside: String) {
    let color = if count == 0 { Color::Green } else { color };
    lines.push(vec![
        (Color::Plain, format!("  {name:<14}")),
        (color, format!("{count:>3}")),
        (Color::Plain, format!("  {beside}")),
    ]);
}

/// The rows below a count of workers: a name and what is said of it.
fn below(lines: &mut Vec<Line>, rows: Vec<(String, String)>) {
    let rows = rows
        .into_iter()
        .map(|(name, said)| (Color::Dim, name, said));
    listed(lines, rows.collect(), ROWS);
}

/// The tests of one list in at most `room` rows, the last of which says how many more there are when they do not fit. A name longer than `wide` keeps its end, which tells tests of one folder apart.
fn tests_below(
    lines: &mut Vec<Line>,
    mut rows: Vec<(Color, String, String)>,
    room: usize,
    wide: usize,
) {
    for (_, name, _) in &mut rows {
        let long = name.chars().count();
        if long > wide {
            let end: String = name.chars().skip(long - wide.saturating_sub(3)).collect();
            *name = format!("...{end}");
        }
    }
    let most = if rows.len() > room {
        room.saturating_sub(1).max(1)
    } else {
        room
    };
    listed(lines, rows, most);
}

/// At most `most` rows below a count: a name in its color and what is said of it, the names all as wide as the widest.
fn listed(lines: &mut Vec<Line>, rows: Vec<(Color, String, String)>, most: usize) {
    let wide = rows
        .iter()
        .take(most)
        .map(|(_, name, _)| name.chars().count())
        .max()
        .unwrap_or(0)
        .clamp(14, 40);
    let more = rows.len().saturating_sub(most);
    for (color, name, said) in rows.into_iter().take(most) {
        lines.push(vec![
            (color, format!("    {name:<wide$}")),
            (Color::Plain, format!("  {said}")),
        ]);
    }
    if more > 0 {
        lines.push(vec![(Color::Dim, format!("    and {more} more"))]);
    }
}

/// So many seconds as the heading names them.
fn heading(secs: u64) -> String {
    let (number, unit) = match secs {
        secs if secs % 3600 == 0 => (secs / 3600, "HOUR"),
        secs if secs % 60 == 0 => (secs / 60, "MINUTE"),
        secs => (secs, "SECOND"),
    };
    if number == 1 {
        unit.to_string()
    } else {
        format!("{number} {unit}S")
    }
}

/// The local time at `at`, in seconds since 1970, as `format` says.
fn clock(at: u64, format: &str) -> String {
    jiff::Timestamp::from_second(i64::try_from(at).unwrap_or(i64::MAX))
        .unwrap_or_default()
        .to_zoned_datetime(jiff::tz::TimeZone::system())
        .strftime(format)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::{Color, Open, Options, Showing, Told, painted, screen};
    use landfall_core::stand_in::StandInNews;
    use std::sync::Arc;
    use std::time::Duration;

    #[pluck_rust::checks(super::painted)]
    #[test]
    fn a_name_can_neither_steer_the_terminal_nor_run_past_its_edge() {
        let line = vec![
            (Color::Plain, "land\x1b[2J\r\n-1  ".to_string()),
            (Color::Red, "broke it all".to_string()),
        ];
        assert_eq!(
            painted(&line, 16, true),
            "land[2J-1  \x1b[1;31mbroke\x1b[0m"
        );
        assert_eq!(painted(&line, 5, false), "land[");
        // A letter two columns wide counts as two, and one that turns the text around is left out.
        let line = vec![(Color::Plain, "\u{202e}漢字漢字".to_string())];
        assert_eq!(painted(&line, 5, false), "漢字");
    }

    #[pluck_rust::checks(super::screen)]
    #[test]
    fn land_157_s4_only_a_server_past_its_next_look_is_pointed_out_in_yellow() {
        let note = |every: u64, looked: u64| {
            let showing = Showing::new(
                "github.com/acme/shop",
                "main",
                Duration::from_secs(every),
                Options::default(),
                Arc::new(StandInNews::default()),
            );
            let told = Told {
                looked: Some(looked),
                ..showing.told()
            };
            screen(&told, 60, 8, 40)[0].last().unwrap().0
        };
        assert!(note(2, 5) == Color::Plain);
        assert!(note(2, 120) == Color::Yellow);
        assert!(note(60, 61) == Color::Plain);
        assert!(note(60, 120) == Color::Yellow);
    }

    #[pluck_rust::checks(super::screen)]
    #[test]
    fn each_failing_test_is_named_once_red_with_an_open_red_and_yellow_without() {
        let mut told = Told {
            branch: "main".to_string(),
            ..Told::default()
        };
        let heading = |told: &Told| painted(&screen(told, 60, 8, 40)[0], 200, false);
        assert!(heading(&told).contains("main green"));
        told.failing = vec!["old".to_string(), "totals".to_string()];
        assert!(heading(&told).contains("main has 2 failing tests"));
        told.reds.push(Open {
            number: 7,
            check: "totals".to_string(),
            held_by: None,
        });
        assert!(heading(&told).contains("main red"));
        let drawn = |most: usize| -> Vec<String> {
            let lines = screen(&told, 60, most, 40);
            lines.iter().map(|line| painted(line, 200, true)).collect()
        };
        let lines = drawn(8);
        let at = lines
            .iter()
            .position(|line| line.contains("Failing tests"))
            .unwrap();
        assert_eq!(
            lines[at..at + 4],
            [
                "  Failing tests \x1b[1;31m  2\x1b[0m  ",
                "\x1b[1;31m    totals        \x1b[0m  red 7, nobody has claimed it",
                "\x1b[1;33m    old           \x1b[0m  no open red",
                "  Can't run here\x1b[32m  0\x1b[0m  ",
            ]
        );
        assert_eq!(drawn(1)[at + 2], "\x1b[2m    and 1 more\x1b[0m");
    }

    #[pluck_rust::checks(super::screen)]
    #[test]
    fn land_160_tests_with_no_result_are_yellow_and_those_that_cannot_run_here_are_dim() {
        let of = |names: [&str; 3]| names.map(|name| (name.to_string(), "why".to_string()));
        let mut told = Told {
            no_result: of(["a", "b", "c"]).to_vec(),
            not_here: [of(["d", "e", "f"]), of(["shop/tests/db_test", "h", "i"])].concat(),
            ..Told::default()
        };
        let drawn = |told: &Told, most: usize| -> Vec<String> {
            let lines = screen(told, 60, most, 16);
            lines.iter().map(|line| painted(line, 200, true)).collect()
        };
        let lines = drawn(&told, 8);
        let at = lines
            .iter()
            .position(|line| line.contains("No result"))
            .unwrap();
        // All fit but for the quiet list, which gets half of the room when it is long.
        assert_eq!(
            lines[at..at + 9],
            [
                "  No result     \x1b[1;33m  3\x1b[0m  ",
                "\x1b[1;33m    a             \x1b[0m  why",
                "\x1b[1;33m    b             \x1b[0m  why",
                "\x1b[1;33m    c             \x1b[0m  why",
                "\x1b[2m  Can't run here\x1b[0m\x1b[2m  6\x1b[0m\x1b[2m  \x1b[0m",
                "\x1b[2m    d             \x1b[0m\x1b[2m  why\x1b[0m",
                "\x1b[2m    e             \x1b[0m\x1b[2m  why\x1b[0m",
                "\x1b[2m    f             \x1b[0m\x1b[2m  why\x1b[0m",
                "\x1b[2m    and 3 more\x1b[0m",
            ]
        );
        // A name too wide for its half keeps its end, so that the reason still shows.
        let lines = drawn(&told, usize::MAX);
        assert!(
            lines.contains(&"\x1b[2m    ...tests/db_test\x1b[0m\x1b[2m  why\x1b[0m".to_string())
        );
        // However long the lists are, a terminal of 24 rows names a test of each and has a row for what was done last.
        told.failing = (0..10).map(|number| format!("red-{number}")).collect();
        told.no_result = (0..30)
            .map(|number| (format!("lost-{number}"), "why".to_string()))
            .collect();
        let lines = drawn(&told, 8);
        let at = |what: &str| lines.iter().position(|line| line.contains(what)).unwrap();
        assert!(at("red-0") < at("lost-0") && at("lost-0") < at("    d "));
        assert!(at("LAST") < 22, "{lines:?}");
        told.no_result.clear();
        assert!(!drawn(&told, 8).concat().contains("No result"));
    }
}
