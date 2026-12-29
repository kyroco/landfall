//! What an agent is doing, read from the JSON lines it prints as it works, for
//! the owner to see. Only the kind of each step, the name of a file and the
//! names of tests are kept: never what a file holds, or what the agent wrote.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use landfall_core::{Board, JobKind, Shown};
use serde_json::Value;

use super::{allowed, runners};

/// The helpers an agent started, each under the id of the call that started it.
pub(crate) struct Helpers {
    board: Arc<dyn Board>,
    /// The number of each helper seen so far, and its place on the board while it works.
    seen: BTreeMap<String, (usize, Option<Shown>)>,
}

impl Helpers {
    pub(crate) fn new(board: &Arc<dyn Board>) -> Self {
        Helpers {
            board: board.clone(),
            seen: BTreeMap::new(),
        }
    }

    /// The place of helper `id` on the board, which it is given again when it goes on after it was thought to have ended, as one left running in the background does.
    fn at(&mut self, id: &str) -> &Shown {
        let number = self.seen.len() + 1;
        let (number, shown) = self.seen.entry(id.to_string()).or_insert((number, None));
        shown.get_or_insert_with(|| {
            Shown::new(
                &self.board,
                JobKind::Helper,
                &format!("helper {number}"),
                &[],
            )
        })
    }

    fn ended(&mut self, id: &str) {
        if let Some((_, shown)) = self.seen.get_mut(id) {
            *shown = None;
        }
    }

    fn working(&self) -> bool {
        self.seen.values().any(|(_, shown)| shown.is_some())
    }
}

/// Shows on the board what `line`, one JSON line an agent at work in `folder` printed, says that it, or a helper it started, does.
pub(crate) fn show(line: &Value, folder: &Path, agent: &Shown, helpers: &mut Helpers) {
    let text =
        |value: &Value, key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
    let within = text(line, "parent_tool_use_id");
    let parts = line
        .pointer("/message/content")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    match text(line, "type").as_deref() {
        Some("assistant") => {
            for part in parts {
                let (Some(tool), Some(id)) = (text(part, "name"), text(part, "id")) else {
                    continue;
                };
                let step = step(&tool, part.get("input").unwrap_or(&Value::Null), folder);
                match &within {
                    Some(helper) => helpers.at(helper).now(&step),
                    // Older versions of Claude Code call the tool Task.
                    None if tool == "Agent" || tool == "Task" => {
                        helpers.at(&id).now("starting");
                        agent.now("waiting for its helpers");
                    }
                    None => agent.now(&step),
                }
            }
        }
        // A helper has ended once its call has its answer, or once Claude Code says so.
        Some("user") if within.is_none() => {
            for id in parts.iter().filter_map(|part| text(part, "tool_use_id")) {
                helpers.ended(&id);
            }
            if !helpers.working() {
                agent.now("thinking");
            }
        }
        Some("system") if text(line, "subtype").as_deref() == Some("task_notification") => {
            if let Some(id) = text(line, "tool_use_id") {
                helpers.ended(&id);
            }
        }
        _ => {}
    }
}

/// One use of `tool` with `input`, in a few words.
fn step(tool: &str, input: &Value, folder: &Path) -> String {
    let file = || {
        let path = input.get("file_path").and_then(Value::as_str).unwrap_or("");
        let path = Path::new(path);
        if path == folder.with_extension("taken") {
            // The file its helpers divide the work in.
            return "who fixes what".to_string();
        }
        // A file outside the folder is shown by its name alone.
        let shown = path
            .strip_prefix(folder)
            .or_else(|_| path.strip_prefix(allowed::real(folder)))
            .ok()
            .or_else(|| path.is_relative().then_some(path))
            .or_else(|| path.file_name().map(Path::new))
            .unwrap_or(path);
        runners::cut(&shown.display().to_string())
    };
    match tool {
        "Read" => format!("reading {}", file()),
        "Edit" | "Write" => format!("changing {}", file()),
        "Glob" | "Grep" => "searching the files".to_string(),
        "Bash" => ran(input.get("command").and_then(Value::as_str).unwrap_or("")),
        _ => "thinking".to_string(),
    }
}

/// A command an agent runs, in a few words: one that Landfall wrote for it by what it does, and any other by its kind, since the agent wrote its words.
fn ran(command: &str) -> String {
    let (program, rest) = command.trim().split_once(' ').unwrap_or((command, ""));
    let name = Path::new(program)
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    match name.as_ref() {
        // More than the names of tests is words the agent wrote.
        "run" if rest.contains([';', '&', '|', '<', '>', '$', '`', '\n']) => {
            "running tests".to_string()
        }
        "run" => {
            let tests: Vec<&str> = rest
                .split_whitespace()
                .map(|test| test.trim_matches(['\'', '"']))
                .collect();
            runners::cut(&format!("running tests: {}", tests.join(", ")))
        }
        "list" => "listing the tests".to_string(),
        name if name.starts_with("check-") => "running a check".to_string(),
        "git" if rest.starts_with("commit") => "committing".to_string(),
        "git"
            if ["log", "show", "status"]
                .iter()
                .any(|verb| rest.starts_with(verb)) =>
        {
            "looking at git history".to_string()
        }
        "git" => "running git".to_string(),
        _ => "running a command".to_string(),
    }
}
