//! What a landing commit says, written as plain text from plain values, so
//! every part that writes a landing writes it the same way (LAND-152).

use crate::points::{AgentName, CommitId};

/// The longest title GitHub's commit lists show whole.
pub const TITLE_WIDTH: usize = 72;

/// The trailer that names each piece of work a landing brought in.
pub const WORK_TRAILER: &str = "Landfall-Work";

/// The trailer that names each agent whose name the title does not hold whole.
const AGENT_TRAILER: &str = "Landfall-Agent";

/// One agent's work in a landing: who handed it in, the commit it handed in,
/// and the subjects of its own commits, oldest first.
pub struct LandedWork {
    pub agent: AgentName,
    pub work: CommitId,
    pub subjects: Vec<String>,
}

impl LandedWork {
    /// `work`, a commit the merge step combined with the message `message`, as
    /// the agents it names and the subject its title gives, so combining it
    /// again still names each of them.
    pub fn combined(message: &str, work: CommitId) -> LandedWork {
        let title = message.lines().next().unwrap_or("");
        let subject = title.split_once(": ").map_or("", |(_, subject)| subject);
        LandedWork {
            agent: AgentName(names_in(message).join(", ")),
            work,
            subjects: vec![subject.to_string()],
        }
    }
}

/// The message of a landing of `works`. The title is each agent's name and
/// the longest subject of their own commits, the one most likely to say what
/// the work did, cut at a word to fit `TITLE_WIDTH`. The other subjects follow
/// as a list, after `note` when there is one, and each work's commit ends the
/// message as a `Landfall-Work` trailer, with a `Landfall-Agent` trailer for
/// each agent when the title cannot hold their names.
pub fn landing_message(works: &[LandedWork], note: Option<&str>) -> String {
    // The same work brought in by two agents' threads is named once.
    let mut seen = vec![];
    let works: Vec<&LandedWork> = works
        .iter()
        .filter(|work| {
            let new = !seen.contains(&&work.work);
            seen.push(&work.work);
            new
        })
        .collect();
    let names: Vec<String> = works.iter().map(|work| one_line(&work.agent.0)).collect();
    // Each subject as one line of plain text, with Landfall's own commits left out, beside the work it came from.
    let subjects: Vec<(usize, String)> = works
        .iter()
        .enumerate()
        .flat_map(|(at, work)| {
            work.subjects
                .iter()
                .map(|subject| one_line(subject))
                .filter(|subject| !subject.is_empty() && !subject.starts_with("landfall: "))
                .map(move |subject| (at, subject))
        })
        .collect();
    let mut chosen: Option<usize> = None;
    for (index, (_, subject)) in subjects.iter().enumerate() {
        let longest = chosen.map_or(0, |best| subjects[best].1.chars().count());
        if subject.chars().count() > longest {
            chosen = Some(index);
        }
    }
    let said = |index: usize| {
        let (at, subject) = &subjects[index];
        without_name(subject, &names[*at])
    };
    let joined = names.join(", ");
    let whole = match chosen.map(said) {
        Some(subject) if !subject.is_empty() => format!("{joined}: {subject}"),
        _ => joined.clone(),
    };
    let title = cut(&whole, joined.chars().count());
    let mut message = title.clone();
    message.push('\n');
    let mut listed: Vec<String> = vec![];
    for (index, (at, _)) in subjects.iter().enumerate() {
        // The chosen subject is listed again only when the title had to be cut.
        if Some(index) == chosen && title == whole {
            continue;
        }
        let subject = said(index);
        listed.push(if works.len() > 1 {
            format!("- {}: {subject}", names[*at])
        } else {
            format!("- {subject}")
        });
    }
    if let Some(note) = note {
        message.push('\n');
        message.push_str(note);
        message.push('\n');
    }
    if !listed.is_empty() {
        message.push('\n');
        for line in listed {
            message.push_str(&line);
            message.push('\n');
        }
    }
    message.push('\n');
    let mut agents: Vec<String> = vec![];
    for work in works {
        message.push_str(&format!("{WORK_TRAILER}: {}\n", one_line(&work.work.0)));
        // Combined work names its agents as a title does.
        agents.extend(work.agent.0.split(", ").map(str::to_string));
    }
    message.push_str(&agent_trailers(&title, &agents));
    message
}

/// The agents whose work a landing with this `message` brought in.
/// A message with no `Landfall-Work` trailer is no landing's, such as that of a change saved on the settings screen.
/// A name that holds a space is no branch's, as in the title of a fix.
pub fn landed_agents(message: &str) -> Vec<AgentName> {
    let mut agents: Vec<AgentName> = vec![];
    let lands = |line: &str| {
        line.strip_prefix(WORK_TRAILER)
            .is_some_and(|rest| rest.starts_with(": "))
    };
    if !message.lines().skip(1).any(lands) {
        return agents;
    }
    for name in names_in(message) {
        let agent = AgentName(name);
        if !agent.0.is_empty() && !agent.0.contains(' ') && !agents.contains(&agent) {
            agents.push(agent);
        }
    }
    agents
}

/// Each agent's name in `message`: from its trailers when it has them, and else from its title.
fn names_in(message: &str) -> Vec<String> {
    let trailers: Vec<String> = message
        .lines()
        // The title is no trailer, whatever the branch is called.
        .skip(1)
        .filter_map(|line| line.strip_prefix(AGENT_TRAILER)?.strip_prefix(": "))
        .map(unescaped)
        .collect();
    if !trailers.is_empty() {
        return trailers;
    }
    let title = message.lines().next().unwrap_or("");
    // A branch name holds no colon, so the first ": " ends the names.
    let names = title.split_once(": ").map_or(title, |(names, _)| names);
    names.split(", ").map(str::to_string).collect()
}

/// A trailer for each of `names` when `title` does not give them back as they are, such as when they are too long for it.
fn agent_trailers(title: &str, names: &[String]) -> String {
    if names_in(title) == names {
        return String::new();
    }
    names
        .iter()
        .map(|name| format!("{AGENT_TRAILER}: {}\n", escaped(name)))
        .collect()
}

/// `name` with each control character and each space but the plain one written as its number, such as `\u{a0}`, so no reader takes it for a line's end or trims it. No branch name holds a backslash.
fn escaped(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            ' ' => c.to_string(),
            c if c.is_control() || c.is_whitespace() => c.escape_unicode().to_string(),
            c => c.to_string(),
        })
        .collect()
}

/// The name `escaped` wrote as `text`.
fn unescaped(text: &str) -> String {
    let mut parts = text.split("\\u{");
    let mut name = parts.next().unwrap_or("").to_string();
    for part in parts {
        let read = part.split_once('}').and_then(|(number, rest)| {
            let c = char::from_u32(u32::from_str_radix(number, 16).ok()?)?;
            Some(format!("{c}{rest}"))
        });
        name.push_str(&read.unwrap_or_else(|| part.to_string()));
    }
    name
}

/// The message of a landing of `work`, a commit the merge step combined with
/// the message `message`: the same title, since it already names each agent,
/// the work as a `Landfall-Work` trailer, and the names the title cannot hold.
pub fn combined_landing_message(message: &str, work: &CommitId) -> String {
    let title = cut(&one_line(message.lines().next().unwrap_or("")), 0);
    format!(
        "{title}\n\n{WORK_TRAILER}: {}\n{}",
        one_line(&work.0),
        agent_trailers(&title, &names_in(message))
    )
}

/// `text` on one line: every control character, a line break among them, is a
/// space, and each run of spaces is one.
fn one_line(text: &str) -> String {
    text.split(|c: char| c.is_control() || c.is_whitespace())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `subject` without the agent's name, or the issue key it carries, at its
/// start, so the title does not say it twice.
fn without_name(subject: &str, agent: &str) -> String {
    let last = agent.rsplit('/').next().unwrap_or(agent);
    let mut keys = vec![agent.to_string(), last.to_string()];
    // A branch such as "land-152-title-each-landing" or "issue-1418-export" starts with its issue's key.
    if let Some((team, rest)) = last.split_once('-') {
        let number: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if !number.is_empty() && team.chars().all(|c| c.is_ascii_alphanumeric()) {
            keys.push(format!("{team}-{number}"));
            if team == "issue" {
                keys.push(format!("#{number}"));
            }
        }
    }
    for key in keys.iter().filter(|key| !key.is_empty()) {
        let Some(head) = subject.get(..key.len()) else {
            continue;
        };
        let rest = &subject[key.len()..];
        if head.eq_ignore_ascii_case(key) && !rest.starts_with(|c: char| c.is_alphanumeric()) {
            return rest
                .trim_start_matches([' ', ':', '-', ',', '.'])
                .to_string();
        }
    }
    subject.to_string()
}

/// `title` cut to `TITLE_WIDTH` characters at the last space after the
/// agents' names, ending in "...", or `title` itself when it fits.
fn cut(title: &str, names: usize) -> String {
    if title.chars().count() <= TITLE_WIDTH {
        return title.to_string();
    }
    let room = TITLE_WIDTH - 3;
    let kept: String = title.chars().take(room).collect();
    // A cut that falls just before a space already ends at a word.
    if title.chars().nth(room) == Some(' ') {
        return format!("{}...", kept.trim_end());
    }
    let at_word = kept
        .char_indices()
        .filter(|(at, c)| *c == ' ' && kept[..*at].chars().count() > names + 1)
        .map(|(at, _)| at)
        .last();
    let kept = match at_word {
        Some(at) => &kept[..at],
        None => kept.as_str(),
    };
    format!("{}...", kept.trim_end())
}
