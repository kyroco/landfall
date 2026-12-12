//! The command line's side of the front door: it hands one request to the
//! helper beside the agent and writes the answer as plain text an agent reads.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;

use crate::wire::{Ask, Back, CheckTold, Copy, Heard, Said, Told};

/// Hands `ask` to the helper listening at `socket` and gives back its answer.
pub fn ask(socket: &Path, ask: &Ask) -> Back {
    let carried = (|| {
        let mut stream = UnixStream::connect(socket)?;
        let mut line = serde_json::to_vec(ask).expect("plain values");
        line.push(b'\n');
        stream.write_all(&line)?;
        let mut answer = String::new();
        BufReader::new(stream).read_line(&mut answer)?;
        Ok::<_, std::io::Error>(answer)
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
        Err(e) => Back::Problem(format!(
            "No Landfall helper answers at {} ({e}); start one with `landfall helper` in a clone of the repository, on your work branch, then try again.",
            socket.display()
        )),
    }
}

/// How the command ends: 0 when the request did what was asked, 1 when the
/// answer reports a problem with the work, 2 when the request did not get through.
pub fn render(back: &Back) -> (String, i32) {
    match back {
        Back::Problem(sentence) => (format!("{sentence}\n"), 2),
        Back::Reply(said) => render_said(said),
    }
}

fn render_said(said: &Said) -> (String, i32) {
    let (mut out, code) = match &said.answer {
        Told::Started { folder, checks } => {
            let checks = if checks.is_empty() {
                "The repository lists no checks.".to_string()
            } else {
                format!("Its checks: {}.", checks.join(", "))
            };
            (
                format!("Your folder is {folder}. It holds the newest shared branch. {checks}\n"),
                0,
            )
        }
        Told::Checks { checks } => render_checks(checks),
        Told::Landed { commit } => (
            format!(
                "Landed: your work is on the shared branch as commit {commit}. Start work again for your next change.\n"
            ),
            0,
        ),
        Told::Clash { files, with } => (
            format!(
                "Not landed: your work and {} changed the same lines in {}; copy out what you need of your change, then start work, which says how to drop these commits before it gives you a folder with the newest shared branch, and make your change there.\n",
                whose(with),
                files.join(", ")
            ),
            1,
        ),
        Told::CheckFailed {
            check,
            printed,
            with,
        } => (
            format!(
                "Not landed: check {check} failed on your work together with {}; fix the work in your folder, commit, and say done again. It printed:\n{}",
                whose(with),
                indent(printed)
            ),
            1,
        ),
        Told::RunChecks { on, checks } => (
            format!(
                "Not landed: the shared branch moved in files these checks read, and no result is kept for your work on top of it: {}. Merge shared commit {on} into your work, run those checks, and hand in again.\n",
                checks.join(", ")
            ),
            1,
        ),
        Told::State {
            shared,
            open_work,
            others,
            copy,
        } => (render_state(shared, open_work, others, copy), 0),
        Told::News { news } if news.is_empty() => (
            "No news came before the wait ended; wait again.\n".to_string(),
            0,
        ),
        Told::News { .. } => (String::new(), 0),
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

fn render_checks(checks: &[CheckTold]) -> (String, i32) {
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
            (true, true) => format!("passed {} (already known, nothing ran)\n", check.check),
            (true, false) => format!("passed {}\n", check.check),
            (false, _) => format!(
                "failed {}. It printed:\n{}",
                check.check,
                indent(&check.printed)
            ),
        };
        out.push_str(&line);
    }
    (out, if failed > 0 { 1 } else { 0 })
}

fn render_state(
    shared: &str,
    open_work: &Option<(String, usize)>,
    others: &[(String, Vec<String>)],
    copy: &Copy,
) -> String {
    let mut out = format!("The shared branch is at commit {shared}.\n");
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
    if others.is_empty() {
        out.push_str("No other agent has open work.\n");
    }
    for (agent, checks) in others {
        out.push_str(&if checks.is_empty() {
            format!("{agent} has open work, and shares no check with you.\n")
        } else {
            format!(
                "{agent} has open work, and you are both changing files these checks read: {}.\n",
                checks.join(", ")
            )
        });
    }
    out.push_str(match copy {
        Copy::NotSet => "No copy to GitHub is set.\n",
        Copy::NotReached => "GitHub's copy has not answered since the server started.\n",
        Copy::UpToDate => "GitHub's copy is up to date.\n",
        Copy::Behind(_) => "",
        Copy::HasOtherCommits => {
            "GitHub's copy holds commits Landfall does not, so Landfall leaves it alone.\n"
        }
    });
    if let Copy::Behind(landings) = copy {
        out.push_str(&format!("GitHub's copy is {landings} landings behind.\n"));
    }
    out
}

fn render_news(heard: &Heard) -> String {
    match heard {
        Heard::Landed { commit } => format!("News: your work landed as commit {commit}.\n"),
        Heard::Clash { files, with } => format!(
            "News: your work and {} changed the same lines in {}, {}.\n",
            met(with),
            files.join(", "),
            not_landed(with)
        ),
        Heard::CheckFailed {
            check,
            printed,
            with,
        } => format!(
            "News: check {check} failed on your work together with {}, {}. It printed:\n{}",
            met(with),
            not_landed(with),
            indent(printed)
        ),
        Heard::Nearby { check, with } => format!(
            "News: you and {} are each changing files that check {check} reads.\n",
            with.join(", ")
        ),
        Heard::LandedNear {
            commit,
            check,
            files,
        } => format!(
            "News: the shared branch moved to commit {commit}, which changed {} that check {check} reads; to work on top of it, run git pull in your folder.\n",
            files.join(", ")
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

/// The other side a piece of news is about, which may not have landed.
fn met(with: &[String]) -> String {
    if with.is_empty() {
        "the shared branch".to_string()
    } else {
        format!("the work of {}", with.join(", "))
    }
}

/// Which side the news kept off the shared branch.
fn not_landed(with: &[String]) -> &'static str {
    if with.is_empty() {
        "so your work was not landed"
    } else {
        "and the later of the two was not landed"
    }
}

fn indent(printed: &str) -> String {
    printed
        .lines()
        .map(|line| format!("    {line}\n"))
        .collect()
}
