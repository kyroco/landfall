//! What a repository wants run after a landing: the `[after_landing]` table of
//! its `landfall.toml`, read from the landing itself (docs/adr/ADR-0055).

use std::collections::BTreeMap;

/// The settings file, at the top of the repository.
pub(crate) const FILE: &str = "landfall.toml";

/// How many runners work at once unless the repository says.
pub const RUNNERS: usize = 2;
/// How many tests one command is given at once unless the repository says.
pub const TOGETHER: usize = 50;

/// What to run after a landing.
#[derive(Clone)]
pub(crate) struct AfterLanding {
    /// The command that prints the name of each test in doubt, and the one that runs the tests it is given.
    pub tests: Option<(String, String)>,
    /// The checks run whole at every run, each its name and command.
    pub checks: BTreeMap<String, String>,
    pub runners: usize,
    pub together: usize,
    /// How many helpers the supervising agent may start to fix what broke, or `None` when Landfall fixes nothing here.
    pub helpers: Option<usize>,
}

/// What `bytes`, the content of a `landfall.toml`, says to run after a landing: nothing when it does not say, or why it cannot be read, quoting nothing from the file.
pub(crate) fn after_landing(bytes: &[u8]) -> Result<Option<AfterLanding>, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| format!("{FILE} should be text in UTF-8"))?;
    let line = |span: std::ops::Range<usize>| {
        text.get(..span.start)
            .map_or(1, |before| before.matches('\n').count() + 1)
    };
    let table = toml::de::DeTable::parse(text)
        .map_err(|e| format!("{FILE} line {} is not a setting", e.span().map_or(1, line)))?;
    let Some((key, after)) = table
        .get_ref()
        .iter()
        .find(|(key, _)| key.get_ref().as_ref() == "after_landing")
    else {
        return Ok(None);
    };
    let wrong =
        |at: std::ops::Range<usize>, right: &str| format!("{FILE} line {}: {right}", line(at));
    let after = after
        .get_ref()
        .as_table()
        .ok_or_else(|| wrong(key.span(), "[after_landing] should be a table"))?;
    let (mut list, mut run) = (None, None);
    let mut found = AfterLanding {
        tests: None,
        checks: BTreeMap::new(),
        runners: RUNNERS,
        together: TOGETHER,
        helpers: None,
    };
    for (name, value) in after {
        let at = name.span();
        let command = || {
            value
                .get_ref()
                .as_str()
                .filter(|command| !command.trim().is_empty())
                .map(str::to_string)
                .ok_or_else(|| wrong(name.span(), "should be a command in quotes"))
        };
        let count = || {
            value
                .get_ref()
                .as_integer()
                .and_then(|number| number.as_str().parse::<usize>().ok())
                .filter(|number| *number > 0)
                .ok_or_else(|| wrong(name.span(), "should be a whole number above 0"))
        };
        match name.get_ref().as_ref() {
            "list" => list = Some(command()?),
            "run" => run = Some(command()?),
            "runners" => found.runners = count()?,
            "together" => found.together = count()?,
            "helpers" => {
                // None at all is a choice too: the supervising agent then works alone.
                let number = value
                    .get_ref()
                    .as_integer()
                    .and_then(|number| number.as_str().parse::<usize>().ok())
                    .ok_or_else(|| wrong(name.span(), "should be a whole number, 0 or above"))?;
                found.helpers = Some(number);
            }
            "checks" => {
                let checks = value.get_ref().as_table().ok_or_else(|| {
                    wrong(at, "[after_landing.checks] should be a table of checks, each name = \"a command\"")
                })?;
                for (check, command) in checks {
                    let command = command.get_ref().as_str().ok_or_else(|| {
                        wrong(check.span(), "a check should be name = \"a command\"")
                    })?;
                    found
                        .checks
                        .insert(check.get_ref().to_string(), command.to_string());
                }
            }
            _ => {
                return Err(wrong(
                    at,
                    "not a setting of [after_landing], which holds list, run, runners, together, helpers and [after_landing.checks]",
                ));
            }
        }
    }
    found.tests = match (list, run) {
        (Some(list), Some(run)) => Some((list, run)),
        (None, None) => None,
        _ => {
            return Err(wrong(
                key.span(),
                "[after_landing] needs both list and run, or neither",
            ));
        }
    };
    Ok((found.tests.is_some() || !found.checks.is_empty()).then_some(found))
}
