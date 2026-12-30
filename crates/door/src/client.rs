//! The command line's side of the front door: it hands one request to the
//! helper beside the agent and writes the answer as plain text an agent reads.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;

use crate::wire::{Ask, Back, CheckTold, Heard, Merge, RedTold, Said, Step, Told};

/// Hands `ask` to the helper listening at `socket` and gives back its answer,
/// handing each step the helper tells of on the way to `on_step` as a line of text.
pub fn ask(socket: &Path, ask: &Ask, on_step: &mut dyn FnMut(&str)) -> Back {
    let carried = (|| {
        let mut stream = UnixStream::connect(socket)?;
        let mut line = serde_json::to_vec(ask).expect("plain values");
        line.push(b'\n');
        stream.write_all(&line)?;
        let mut stream = BufReader::new(stream);
        loop {
            let mut answer = String::new();
            stream.read_line(&mut answer)?;
            match serde_json::from_str(&answer) {
                Ok(Back::Step(step)) => on_step(&render_step(&step)),
                _ => return Ok::<_, std::io::Error>(answer),
            }
        }
    })();
    match carried {
        Ok(answer) if answer.is_empty() => Back::Problem(
            "The helper stopped before it answered; start it again with `landfall helper` in a clone of the repository, on your work branch, then try again.".to_string(),
        ),
        Ok(answer) => serde_json::from_str(&answer).unwrap_or_else(|_| {
            Back::Problem(
                "The helper answered in a form this command cannot read; check that the helper and this command are the same version of Landfall.".to_string(),
            )
        }),
        // Someone who types stop with no helper running most likely means the server.
        Err(e) if matches!(ask, Ask::Stop) => Back::Problem(format!(
            "No Landfall helper answers at {} ({e}), so there is no helper to stop; to stop the server, run landfall-server stop in the clone it keeps.",
            socket.display()
        )),
        Err(e) => Back::Problem(format!(
            "No Landfall helper answers at {} ({e}); start one with `landfall helper` in a clone of the repository, on your work branch, then try again.",
            socket.display()
        )),
    }
}

/// One step as a line an agent reads.
pub fn render_step(step: &Step) -> String {
    match step {
        Step::HandedIn => {
            "Handed in on your branch; waiting for the server's answer.\n".to_string()
        }
    }
}

/// How the command ends: 0 when the request did what was asked, 1 when the
/// answer reports a problem with the work, 2 when the request did not get through.
/// What start says of the checks when it names none: on Linux the helper read the list, and elsewhere it never looks (ADR-0038).
#[cfg(target_os = "linux")]
const NO_CHECKS: &str = "The repository lists no checks.";
#[cfg(not(target_os = "linux"))]
const NO_CHECKS: &str = "On this machine Landfall runs no checks: pick the tests your change can affect and run them yourself in your folder.";

pub fn render(back: &Back) -> (String, i32) {
    match back {
        Back::Problem(sentence) => (format!("{sentence}\n"), 2),
        Back::Step(step) => (render_step(step), 0),
        Back::Reply(said) => render_said(said),
    }
}

fn render_said(said: &Said) -> (String, i32) {
    // The time is read here, so render_state is a plain function of what it is given.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let (mut out, code) = match &said.answer {
        Told::Started {
            folder,
            checks,
            kept,
        } => {
            let checks = if checks.is_empty() {
                NO_CHECKS.to_string()
            } else {
                format!("Its checks: {}.", checks.join(", "))
            };
            (
                if let Some((from, shared)) = kept {
                    format!(
                        "Your folder is {folder}. It holds your commits that are not handed in, which are your open work; check them and hand them in with landfall done. To drop them instead, as after a clash, copy out what you need, run git fetch origin {shared} and then git reset --hard {from} in the folder, then start work again for a folder with the newest shared branch. {checks}\n"
                    )
                } else {
                    format!(
                        "Your folder is {folder}. It holds the newest shared branch. {checks}\n"
                    )
                },
                0,
            )
        }
        Told::Checks { checks, seconds } => render_checks(checks, *seconds),
        Told::Landed { commit } => (
            format!(
                "Landed: your work is on the shared branch as commit {commit}. Start work again for your next change.\n"
            ),
            0,
        ),
        Told::Clash { files, with } => (
            format!(
                "Not landed: your work and {} changed the same lines in {}; start work, which says how to drop these commits and get a folder with the newest shared branch, then make your change again there.\n",
                whose(with),
                files.join(", ")
            ),
            1,
        ),
        state @ Told::State { .. } => (render_state(state, now), 0),
        Told::Stopped => (
            "Stopped: the helper took away your folder, its copy of the repository, its notes and its socket, and ended.\n".to_string(),
            0,
        ),
        Told::Combining => (
            "Taken: the server has your work, and a merge agent is combining it with the work it clashed with, then lands it. There is nothing more for you to do; landfall state says landed once it has.\n".to_string(),
            0,
        ),
        Told::Queued => (
            "Waiting: the server has your work, and lands it once a merge agent has landed your earlier hand-in. There is nothing more for you to do; landfall state says how each ended.\n".to_string(),
            0,
        ),
        Told::News { news } if news.is_empty() => (
            "No news came before the wait ended; wait again.\n".to_string(),
            0,
        ),
        Told::News { .. } => (String::new(), 0),
        Told::Reported { red, check } => (
            format!(
                "Reported: check {check} is red {red} on the shared branch, and every listener is told.\n"
            ),
            0,
        ),
        Told::Claimed {
            red,
            check,
            why_left,
        } => (
            format!(
                "Claimed: red {red} (check {check}) is yours to fix, and every listener is told you have it. Hand the fix in with landfall done.\n{}",
                tries(why_left)
            ),
            0,
        ),
        Told::Taken { red, check, by } => (
            format!(
                "Taken: red {red} (check {check}) is already claimed by {by}; leave it to them.\n"
            ),
            1,
        ),
        Told::AlreadyFixed { red, check, commit } => (
            format!(
                "Already fixed: red {red} (check {check}) was fixed by landing {commit}; run landfall start for a folder that holds the fix.\n"
            ),
            1,
        ),
        Told::Closed { red, check, by, why } => (
            format!(
                "Closed: red {red} (check {check}) was closed as false by {by}: {why}. It needs no fix, so leave it.\n"
            ),
            1,
        ),
        Told::Released {
            holder,
            reds,
            with_fix,
        } => (release_told(holder, reds, with_fix), 0),
        Told::Refused { why } => (format!("Refused: {why}.\n"), 1),
    };
    let news = match &said.answer {
        Told::News { news } => news.iter().chain(&said.news).collect::<Vec<_>>(),
        _ => said.news.iter().collect(),
    };
    for heard in news {
        out.push_str(&render_news(heard));
    }
    (out, code)
}

fn render_checks(checks: &[CheckTold], seconds: Option<u64>) -> (String, i32) {
    let mut out = String::new();
    let failed = checks.iter().filter(|check| !check.passed).count();
    if failed > 0 {
        out.push_str(&format!(
            "{failed} of {} checks failed; what each failing check printed is below, so fix the work and run them again.\n",
            checks.len()
        ));
    }
    for check in checks {
        let line = match (check.passed, check.already_known) {
            (true, true) => format!("passed {} (kept result, nothing ran)\n", check.check),
            (true, false) => format!("passed {} (ran)\n", check.check),
            (false, _) => format!(
                "failed {} (ran). It printed:\n{}",
                check.check,
                indent(&check.printed)
            ),
        };
        out.push_str(&line);
    }
    let kept = checks.iter().filter(|check| check.already_known).count();
    let took = seconds.map_or(String::new(), |seconds| format!(", in {seconds} s"));
    out.push_str(&format!(
        "{} checks: {kept} kept, {} ran{took}.\n",
        checks.len(),
        checks.len() - kept
    ));
    (out, if failed > 0 { 1 } else { 0 })
}

/// What `landfall state` prints for the helper's state answer, `state`.
fn render_state(state: &Told, now: u64) -> String {
    let Told::State {
        shared,
        open_work,
        handing_in,
        reds,
        merge,
        landed,
    } = state
    else {
        unreachable!("render_state is handed only a state answer");
    };
    let handing_in = *handing_in;
    let mut out = format!("The shared branch is at commit {shared}.\n");
    out.push_str(&render_reds(reds, now));
    if handing_in {
        out.push_str(
            "Your hand-in is in flight; landfall done gives the server's answer when it comes.\n",
        );
    }
    for (work, merge) in merge {
        out.push_str(&match merge {
            Merge::Combining => format!(
                "Your hand-in of commit {work} is not answered yet: the server has it and lands it, so there is nothing more for you to do.\n"
            ),
            Merge::Landed { commit } => format!(
                "Your hand-in of commit {work} landed: a merge agent combined it, and it is on the shared branch as commit {commit}.\n"
            ),
            Merge::NotLanded { why } => format!(
                "Your hand-in of commit {work} was not landed: {why}. Its work is still on your branch on the remote, for you or a person to land again.\n"
            ),
        });
    }
    // A merge line already names the landing of work a merge agent took.
    if let (true, Some(commit)) = (merge.is_empty(), landed) {
        out.push_str(&format!(
            "Landed: your work is on the shared branch as commit {commit}.\n"
        ));
    }
    out.push_str(&match open_work {
        Some((started, 0)) => {
            format!("Your work started from commit {started}, and nothing has landed since.\n")
        }
        Some((started, 1)) => {
            format!("Your work started from commit {started}, and 1 landing came since.\n")
        }
        Some((started, landings)) => format!(
            "Your work started from commit {started}, and {landings} landings came since.\n"
        ),
        None => "You have no open work.\n".to_string(),
    });
    out
}

/// One line for each red, and a line saying the shared branch has no open red when none is open.
fn render_reds(reds: &[RedTold], now: u64) -> String {
    let mut out = String::new();
    if reds
        .iter()
        .all(|red| red.fixed.is_some() || red.closed_by.is_some())
    {
        out.push_str("The shared branch has no open red.\n");
    }
    for red in reds {
        if let Some(by) = &red.closed_by {
            out.push_str(&format!(
                "Red {}: check {} was closed as false by {by}: {}.\n",
                red.red,
                red.check,
                red.closed_why.as_deref().unwrap_or("no reason was kept")
            ));
            continue;
        }
        let line = match (&red.fixed, &red.claimed_by) {
            (Some(commit), _) => format!(
                "Red {}: check {} was fixed by landing {commit}.\n",
                red.red, red.check
            ),
            (None, Some(by)) => format!(
                "Red {}: check {} fails on the shared branch; claimed by {by}, open for {}.\n",
                red.red,
                red.check,
                open_for(now.saturating_sub(red.since))
            ),
            (None, None) => format!(
                "Red {}: check {} fails on the shared branch; open and unclaimed for {}.\n",
                red.red,
                red.check,
                open_for(now.saturating_sub(red.since))
            ),
        };
        out.push_str(&line);
        if red.fixed.is_none() {
            out.push_str(&tries(&red.why_left));
        }
        out.push_str(&take_over(red.red, red.can_take_over));
    }
    out
}

/// The lines under a red that say why each try of Landfall's own fixer did not fix it, and nothing when it gave no reason yet.
fn tries(why_left: &[String]) -> String {
    if why_left.is_empty() {
        return String::new();
    }
    let mut out = "  Landfall's fixing agent tried and did not fix it:\n".to_string();
    for (at, why) in why_left.iter().enumerate() {
        out.push_str(&format!("  {}. {why}\n", at + 1));
    }
    out
}

/// The words that tell an agent it can take red `red` over from Landfall's own fixer, when it `can`.
fn take_over(red: u64, can: bool) -> String {
    if !can {
        return String::new();
    }
    format!(
        "Your landing broke it. Landfall's fixing agent has started on it; landfall claim {red} takes it over.\n"
    )
}

/// How long a red has been open: whole seconds under two minutes, else whole minutes.
fn open_for(seconds: u64) -> String {
    if seconds < 120 {
        let word = if seconds == 1 { "second" } else { "seconds" };
        return format!("{seconds} {word}");
    }
    let minutes = seconds / 60;
    let word = if minutes == 1 { "minute" } else { "minutes" };
    format!("{minutes} {word}")
}

/// The words for a release: the reds the holder held, each open and unclaimed again, and the reds kept with its handed-in fix.
fn release_told(holder: &str, reds: &[u64], with_fix: &[u64]) -> String {
    let mut out = if reds.is_empty() {
        format!("{holder} holds no open red, so nothing was released.\n")
    } else {
        let list = red_words(reds);
        let verb = if reds.len() == 1 { "is" } else { "are" };
        format!(
            "Released: {list} held by {holder} {verb} open and unclaimed again, and every listener is told.\n"
        )
    };
    if !with_fix.is_empty() {
        let list = red_words(with_fix);
        let (verb, it, when) = if with_fix.len() == 1 {
            ("is", "it", "it is")
        } else {
            ("are", "them", "they are")
        };
        out.push_str(&format!(
            "{list} held by {holder} {verb} kept with the fix {holder} handed in, which has no answer yet, so no one else can claim {it}; when that fix lands, {when} fixed.\n"
        ));
    }
    out
}

/// Names reds as "red 1, red 2" for a line of words.
fn red_words(reds: &[u64]) -> String {
    reds.iter()
        .map(|red| format!("red {red}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn render_news(heard: &Heard) -> String {
    match heard {
        Heard::Landed { commit } => format!("News: your work landed as commit {commit}.\n"),
        Heard::Red(red) => {
            let holder = match &red.claimed_by {
                Some(by) => format!(
                    "{by} has claimed it.\n{}",
                    take_over(red.red, red.can_take_over)
                ),
                None => format!(
                    "Nobody has claimed it; landfall claim {} takes it. Your own harness decides who fixes it, unless Landfall fixes breaks in this repository.\n",
                    red.red
                ),
            };
            format!(
                "News: red {} on the shared branch: check {} fails there, found on {}. It printed:\n{}{}{holder}",
                red.red,
                red.check,
                red.landings.join(", "),
                indent(&red.printed),
                tries(&red.why_left)
            )
        }
        Heard::RedClaimed {
            red,
            check,
            by,
            can_take_over,
            why_left,
        } => format!(
            "News: red {red} (check {check}) is claimed by {by}.\n{}{}",
            tries(why_left),
            take_over(*red, *can_take_over)
        ),
        Heard::RedFixed { red, check, commit } => {
            format!("News: red {red} (check {check}) is fixed by landing {commit}.\n")
        }
        Heard::RedClosed {
            red,
            check,
            by,
            why,
        } => {
            format!(
                "News: red {red} (check {check}) was closed as false by {by}: {why}. It needs no fix.\n"
            )
        }
        Heard::RedReleased {
            red,
            check,
            why_left,
        } => format!(
            "News: red {red} (check {check}) is open and unclaimed again; landfall claim {red} takes it.\n{}",
            tries(why_left)
        ),
        Heard::Unknown => String::new(),
        Heard::LandedNear {
            commit,
            checks,
            files,
        } => format!(
            "News: the shared branch moved to commit {commit}, which changed {}, read by {} {}; to work on top of it, run git pull in your folder.\n",
            files.join(", "),
            if checks.len() == 1 { "check" } else { "checks" },
            checks.join(", "),
        ),
    }
}

fn whose(with: &[String]) -> String {
    if with.is_empty() {
        "the shared branch".to_string()
    } else {
        format!("the landed work of {}", with.join(", "))
    }
}

fn indent(printed: &str) -> String {
    printed
        .lines()
        .map(|line| format!("    {line}\n"))
        .collect()
}
