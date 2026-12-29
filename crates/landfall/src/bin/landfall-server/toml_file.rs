//! The settings of a repository's `landfall.toml`, read for the screen of
//! `landfall-server config` and changed one at a time, so that its comments and
//! the settings nobody touched stay as they were.

use toml_edit::{Document, DocumentMut, Item, Table, TableLike, Value, value};

/// The table of what runs after a landing, and its checks.
pub(crate) const AFTER: &[&str] = &["after_landing"];
pub(crate) const AFTER_CHECKS: &[&str] = &["after_landing", "checks"];
/// The checks agents run, one by one and by two commands.
pub(crate) const CHECKS: &[&str] = &["checks"];
pub(crate) const CHECKS_FROM: &[&str] = &["checks_from"];

/// What one setting becomes.
#[derive(Clone)]
pub(crate) enum To {
    Number(usize),
    Command(String),
    /// Not set at all.
    Gone,
}

/// One setting, by its table and its name there, and what it becomes.
#[derive(Clone)]
pub(crate) struct Change {
    pub table: &'static [&'static str],
    pub name: String,
    pub to: To,
}

/// The line and the mistake, as the server says it, when `text` is no `landfall.toml` it can read.
pub(crate) fn checked(text: &str) -> Result<(), String> {
    landfall_checks::check_settings(text.as_bytes()).map_err(|fault| fault.0)?;
    landfall_merge::check_settings(text.as_bytes())
}

/// The table at `path`, when the file has it.
fn table<'a>(file: &'a Table, path: &[&str]) -> Option<&'a dyn TableLike> {
    let mut at: &dyn TableLike = file;
    for name in path {
        at = at.get(name)?.as_table_like()?;
    }
    Some(at)
}

/// The settings of a file `checked` finds nothing wrong with.
pub(crate) struct Settings(DocumentMut);

impl Settings {
    pub fn read(text: &str) -> Result<Self, String> {
        checked(text)?;
        text.parse().map(Settings).map_err(|_| unlike())
    }

    pub fn number(&self, path: &[&str], name: &str) -> Option<usize> {
        let number = table(self.0.as_table(), path)?.get(name)?.as_integer()?;
        usize::try_from(number).ok()
    }

    pub fn command(&self, path: &[&str], name: &str) -> Option<String> {
        let command = table(self.0.as_table(), path)?.get(name)?.as_str()?;
        Some(command.to_string())
    }

    /// Every check of the table at `path`, each its name and its command, in the file's order.
    pub fn checks(&self, path: &[&str]) -> Vec<(String, String)> {
        table(self.0.as_table(), path)
            .into_iter()
            .flat_map(|table| table.iter())
            .filter_map(|(name, command)| Some((name.to_string(), command.as_str()?.to_string())))
            .collect()
    }
}

fn unlike() -> String {
    "landfall.toml is written in a way this screen cannot change; change it by hand.".to_string()
}

/// `text`, a `landfall.toml` or nothing when there is none yet, with `changes` made and all else as it was, or why the server could not read what it would become.
pub(crate) fn changed(text: &str, changes: &[Change]) -> Result<String, String> {
    checked(text)?;
    // The library ends every line it writes in one way, so a file from Windows gets its own line ends back.
    let windows = text.contains("\r\n");
    let mut text = text.replace("\r\n", "\n");
    for change in changes {
        text = match &change.to {
            To::Number(number) => {
                let number = i64::try_from(*number).unwrap_or(i64::MAX);
                set(&text, change, value(number))
            }
            To::Command(command) => set(&text, change, value(command)),
            To::Gone => without(&text, change.table, &change.name),
        }?;
    }
    // The server takes a [checks_from] with neither of its two commands for a mistake, so it goes with the last.
    let bare = Document::parse(text.as_str())
        .ok()
        .and_then(|file| Some(table(file.as_table(), CHECKS_FROM)?.is_empty()));
    if bare == Some(true) {
        text = without(&text, &[], CHECKS_FROM[0])?;
    }
    if windows {
        text = text.replace('\n', "\r\n");
    }
    checked(&text)?;
    Ok(text)
}

fn set(text: &str, change: &Change, to: Item) -> Result<String, String> {
    let mut file: DocumentMut = text.parse().map_err(|_| unlike())?;
    // A table with no line of its own yet goes at the very end, since the library would put it above comments that are about another.
    let mut unwritten = Some(file.as_table());
    for name in change.table {
        unwritten = unwritten.and_then(|at| at.get(name)?.as_table());
    }
    let unwritten = match unwritten {
        Some(table) => table.is_implicit(),
        None => table(file.as_table(), change.table).is_none(),
    };
    if !text.trim().is_empty() && unwritten {
        let new = set("", change, to.clone())?;
        let longer = format!("{}\n\n{new}", text.trim_end_matches('\n'));
        if longer.parse::<DocumentMut>().is_ok() {
            return Ok(longer);
        }
    }
    let mut at: &mut dyn TableLike = file.as_table_mut();
    for (depth, name) in change.table.iter().enumerate() {
        let new = || {
            let mut new = Table::new();
            // [after_landing.checks] alone says all there is to say of [after_landing].
            new.set_implicit(depth + 1 < change.table.len());
            if !text.trim().is_empty() {
                new.decor_mut().set_prefix("\n");
            }
            Item::Table(new)
        };
        at = at
            .entry(name)
            .or_insert_with(new)
            .as_table_like_mut()
            .ok_or_else(unlike)?;
    }
    let old = at.get_mut(&change.name).and_then(Item::as_value_mut);
    match (old, to) {
        // What is written beside the old value stays beside the new one.
        (Some(old), Item::Value(mut to)) => {
            *to.decor_mut() = old.decor().clone();
            *old = to;
        }
        (_, to) => {
            at.insert(&change.name, to);
        }
    }
    Ok(file.to_string())
}

/// `text` without the setting or the table `name` of the table at `path`. Only its own lines are cut, since the library would take the comments above it along.
fn without(text: &str, path: &[&str], name: &str) -> Result<String, String> {
    let file = Document::parse(text).map_err(|_| unlike())?;
    let mut parent = file.as_table();
    for step in path {
        match parent.get(step).and_then(Item::as_table) {
            Some(table) if !table.is_dotted() => parent = table,
            _ => return without_in_line(text, path, name),
        }
    }
    let Some((written, item)) = parent.get_key_value(name) else {
        return Ok(text.to_string());
    };
    let span = match item {
        Item::Value(Value::InlineTable(table)) if table.is_dotted() => None,
        Item::Value(value) => written
            .span()
            .zip(value.span())
            .map(|(written, value)| written.start..value.end),
        Item::Table(table) if !table.is_dotted() => table.span(),
        _ => None,
    };
    let Some(span) = span else {
        return without_in_line(text, path, name);
    };
    let start = text[..span.start].rfind('\n').map_or(0, |at| at + 1);
    // A comment beside it stays, on the line it was on.
    let rest = &text[span.end..];
    let line = rest.find('\n').map_or(rest.len(), |at| at + 1);
    let end = if rest[..line].trim().is_empty() {
        span.end + line
    } else {
        span.end + (rest.len() - rest.trim_start().len())
    };
    Ok(format!("{}{}", &text[..start], &text[end..]))
}

/// The same for a setting that shares its line with others, or whose table has no line of its own.
fn without_in_line(text: &str, path: &[&str], name: &str) -> Result<String, String> {
    let mut file: DocumentMut = text.parse().map_err(|_| unlike())?;
    let mut at: &mut dyn TableLike = file.as_table_mut();
    for step in path {
        match at.get_mut(step) {
            Some(item) => at = item.as_table_like_mut().ok_or_else(unlike)?,
            None => return Ok(text.to_string()),
        }
    }
    at.remove(name);
    Ok(file.to_string())
}

#[cfg(test)]
mod tests {
    use super::{AFTER, AFTER_CHECKS, CHECKS, CHECKS_FROM, Change, To, changed};

    #[pluck_rust::checks(super::changed)]
    #[test]
    fn land_158_s4_a_setting_changes_however_its_table_is_written() {
        let change = |table, name: &str, to| Change {
            table,
            name: name.to_string(),
            to,
        };
        let command = |text: &str| To::Command(text.to_string());
        for (file, changes, becomes) in [
            // Its table is on one line, or is named in front of each setting.
            (
                "after_landing = { runners = 2, helpers = 3 } # ours\n",
                vec![change(AFTER, "helpers", To::Gone)],
                "after_landing = { runners = 2} # ours\n",
            ),
            (
                "after_landing.runners = 2\nafter_landing.helpers = 3\n",
                vec![change(AFTER, "runners", To::Number(4))],
                "after_landing.runners = 4\nafter_landing.helpers = 3\n",
            ),
            // Its table is not there yet.
            (
                "[checks]\ntest = \"a\"\n",
                vec![change(AFTER_CHECKS, "lint", command("b"))],
                "[checks]\ntest = \"a\"\n\n[after_landing.checks]\nlint = \"b\"\n",
            ),
            // Comments after the last setting stay where they are.
            (
                "[checks]\none = \"a\"\n# two = \"b\"\n",
                vec![change(AFTER, "runners", To::Number(4))],
                "[checks]\none = \"a\"\n# two = \"b\"\n\n[after_landing]\nrunners = 4\n",
            ),
            // So do they when only a table under the new one is there.
            (
                "[checks]\none = \"a\"\n# two = \"b\"\n[after_landing.checks]\nlint = \"c\"\n",
                vec![change(AFTER, "runners", To::Number(4))],
                "[checks]\none = \"a\"\n# two = \"b\"\n[after_landing.checks]\nlint = \"c\"\n\n[after_landing]\nrunners = 4\n",
            ),
            // Its lines end as on Windows.
            (
                "[after_landing]\r\nrunners = 2\r\ntogether = 9\r\n",
                vec![change(AFTER, "runners", To::Number(4))],
                "[after_landing]\r\nrunners = 4\r\ntogether = 9\r\n",
            ),
            // The comment beside a check that goes stays.
            (
                "[checks]\n# One.\none = \"a\" # why\ntwo = \"b\"\n",
                vec![change(CHECKS, "one", To::Gone)],
                "[checks]\n# One.\n# why\ntwo = \"b\"\n",
            ),
            // The server takes no [checks_from] with neither command.
            (
                "[checks]\none = \"a\"\n\n[checks_from]\nlist = \"b\"\nrun = \"c\"\n",
                vec![
                    change(CHECKS_FROM, "list", To::Gone),
                    change(CHECKS_FROM, "run", To::Gone),
                ],
                "[checks]\none = \"a\"\n\n",
            ),
        ] {
            let new = changed(file, &changes);
            assert_eq!(new.as_deref(), Ok(becomes), "{file}");
        }
    }
}
