//! What a landing commit says, written as plain text from plain values, so
//! every part that writes a landing writes it the same way (LAND-152).

use crate::points::{AgentName, CommitId};

/// The longest title GitHub's commit lists show whole.
pub const TITLE_WIDTH: usize = 72;

/// The trailer that names each piece of work a landing brought in.
pub const WORK_TRAILER: &str = "Landfall-Work";

/// One agent's work in a landing: who handed it in, the commit it handed in,
/// and the subjects of its own commits, oldest first.
pub struct LandedWork {
    pub agent: AgentName,
    pub work: CommitId,
    pub subjects: Vec<String>,
}

impl LandedWork {
    /// `work`, a commit the merge step combined and titled `title`, as the
    /// agents its title names and the subject it gives, so combining it again
    /// still names each of them.
    pub fn combined(title: &str, work: CommitId) -> LandedWork {
        // A branch name holds no colon, so the first ": " ends the names.
        let (names, subject) = title.split_once(": ").unwrap_or((title, ""));
        LandedWork {
            agent: AgentName(names.to_string()),
            work,
            subjects: vec![subject.to_string()],
        }
    }
}

/// The message of a landing of `works`. The title is each agent's name and
/// the longest subject of their own commits, the one most likely to say what
/// the work did, cut at a word to fit `TITLE_WIDTH`. The other subjects follow
/// as a list, after `note` when there is one, and each work's commit ends the
/// message as a `Landfall-Work` trailer.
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
    for work in works {
        message.push_str(&format!("{WORK_TRAILER}: {}\n", one_line(&work.work.0)));
    }
    message
}

/// The agents whose work a landing with this `message` brought in, as its title names them, or its list where the names alone filled the title.
/// A name that holds a space is no agent's, as in the title of a fix or of a landing an older server made.
pub fn landed_agents(message: &str) -> Vec<AgentName> {
    let title = message.lines().next().unwrap_or("");
    let names: Vec<&str> = match title.split_once(": ") {
        Some((names, _)) => names.split(", ").collect(),
        // The list names an agent on each line only when there are several.
        None if title.ends_with("...") && title.contains(", ") => message
            .lines()
            .filter_map(|line| Some(line.strip_prefix("- ")?.split_once(": ")?.0))
            .collect(),
        None => title.split(", ").collect(),
    };
    let mut agents: Vec<AgentName> = vec![];
    for name in names {
        let agent = AgentName(name.to_string());
        if !name.is_empty() && !name.contains(' ') && !agents.contains(&agent) {
            agents.push(agent);
        }
    }
    agents
}

/// The message of a landing of `work`, a commit the merge step combined and
/// titled `title`: the same title, since it already names each agent, and the
/// work as a `Landfall-Work` trailer.
pub fn combined_landing_message(title: &str, work: &CommitId) -> String {
    format!(
        "{}\n\n{WORK_TRAILER}: {}\n",
        cut(&one_line(title), 0),
        one_line(&work.0)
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
