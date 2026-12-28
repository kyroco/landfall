//! The five requests as MCP tools: `landfall mcp` speaks MCP over its standard
//! input and output to the agent, and hands each tool call to the helper the
//! same way the command line does, so a tool answers in the same words.

use std::io::{BufRead, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::client;
use crate::wire::Ask;

/// The MCP versions this speaks; the last is the newest.
const VERSIONS: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

/// Reads MCP messages, one JSON object per line, from `input` until it ends,
/// and writes each answer to `output`. Each tool call runs on a thread of its
/// own, so a wait for news does not hold up the agent's other calls.
pub fn serve(socket: &Path, input: impl BufRead, output: impl Write + Send + 'static) {
    let output = Arc::new(Mutex::new(output));
    let mut calls = vec![];
    for line in input.lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            send(
                &output,
                &json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "This line is not JSON."}}),
            );
            continue;
        };
        // A message with no id is a notification and gets no answer.
        let Some(id) = message.get("id").cloned() else {
            continue;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match message.get("method").and_then(Value::as_str) {
            Some("tools/call") => {
                let (socket, output) = (socket.to_path_buf(), output.clone());
                calls.push(std::thread::spawn(move || {
                    send(&output, &answer(id, call(&socket, &params)));
                }));
            }
            method => send(&output, &answer(id, reply(method, &params))),
        }
    }
    for call in calls {
        let _ = call.join();
    }
}

fn send(output: &Mutex<impl Write>, message: &Value) {
    let mut output = output.lock().unwrap_or_else(|e| e.into_inner());
    let mut line = serde_json::to_vec(message).expect("plain values");
    line.push(b'\n');
    let _ = output.write_all(&line).and_then(|()| output.flush());
}

fn answer(id: Value, result: Result<Value, (i64, String)>) -> Value {
    match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err((code, message)) => {
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
        }
    }
}

fn reply(method: Option<&str>, params: &Value) -> Result<Value, (i64, String)> {
    match method {
        Some("initialize") => {
            let asked = params.get("protocolVersion").and_then(Value::as_str);
            let version = asked
                .filter(|asked| VERSIONS.contains(asked))
                .unwrap_or(VERSIONS[VERSIONS.len() - 1]);
            Ok(json!({
                "protocolVersion": version,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "landfall", "version": env!("CARGO_PKG_VERSION")},
                "instructions": instructions()
            }))
        }
        Some("ping") => Ok(json!({})),
        Some("tools/list") => Ok(json!({"tools": tools()})),
        _ => Err((
            -32601,
            "Landfall offers only its five tools; list them with tools/list.".to_string(),
        )),
    }
}

/// How an agent uses Landfall from start to end, since these words are all an agent with no other instructions learns.
fn instructions() -> String {
    [
        "Landfall lands your work on the shared branch at once, with no waiting line. ",
        "These tools need `landfall helper` running in your clone of the repository, on a work branch of your own; ",
        "if another agent runs on this machine, start your helper with its own `--socket <path>` and `--folders <folder>`, and add the same `--socket` to `landfall mcp`. ",
        "Call start_work to get a folder holding the newest shared branch, and make and commit your change in that folder. ",
        RUN_CHECKS,
        "Call done to hand your work in, and read the answer: it landed; or a merge agent took it and you are finished; or it clashed, and the answer says what to do. ",
        "state tells you where your work stands and lists the reds, and wait_for_news tells you of landings that touch your checks and of reds. ",
        "When your session ends, run `landfall stop` with the same `--socket`, which takes away your folder and ends the helper.",
    ]
    .concat()
}

/// What the agent does about tests, which differs where the folder cannot see what a check reads (ADR-0038).
#[cfg(target_os = "linux")]
const RUN_CHECKS: &str = "Call run_check to run the repository's checks on your work; a check that already passed on exactly these files is not run again. ";
#[cfg(not(target_os = "linux"))]
const RUN_CHECKS: &str = "On this machine Landfall runs no checks: pick the tests your change can affect, run them yourself in your folder, and fix what fails before you call done. ";

#[cfg(target_os = "linux")]
const RUN_CHECK_TOOL: &str = "Run one check by name, or every check when no name is given, in your folder. A check that already passed on exactly these files is not run again.";
#[cfg(not(target_os = "linux"))]
const RUN_CHECK_TOOL: &str = "Refuses on this machine, where Landfall runs no checks: run the tests your change can affect yourself, in your folder.";

#[cfg(target_os = "linux")]
const START_WORK_TOOL: &str = "Start work: get a folder holding the newest shared branch, and the names of the repository's checks. Make and commit your change in that folder.";
#[cfg(not(target_os = "linux"))]
const START_WORK_TOOL: &str = "Start work: get a folder holding the newest shared branch. Make and commit your change in that folder.";

fn tools() -> Value {
    let none = json!({"type": "object", "properties": {}});
    json!([
        {
            "name": "start_work",
            "description": START_WORK_TOOL,
            "inputSchema": none,
        },
        {
            "name": "run_check",
            "description": RUN_CHECK_TOOL,
            "inputSchema": {
                "type": "object",
                "properties": {"name": {"type": "string", "description": "The check to run; leave it out to run every check."}},
            },
        },
        {
            "name": "done",
            "description": "I am done: hand in the commits in your folder. Landfall merges them onto the newest shared branch and lands them at once, with no check run, or says they clash.",
            "inputSchema": none,
        },
        {
            "name": "state",
            "description": "What is the state: the shared branch's newest commit, your open work and how many landings came since, whether a hand-in is in flight, what became of work a merge agent took, and every red.",
            "inputSchema": none,
        },
        {
            "name": "wait_for_news",
            "description": "Wait for news about your work: it answers as soon as any comes. News is that your work landed, that the shared branch moved with a change to files one of your checks read, or a red: a check that fails on the shared branch, which someone reported. With no news after about 30 seconds, it says so and you can wait again.",
            "inputSchema": none,
        },
    ])
}

/// One tool call: the same request and the same words as the command line,
/// marked as an error whenever the command line would end with a code other than 0.
fn call(socket: &Path, params: &Value) -> Result<Value, (i64, String)> {
    let arguments = params.get("arguments");
    let ask = match params.get("name").and_then(Value::as_str) {
        Some("start_work") => Ask::StartWork,
        Some("run_check") => Ask::RunCheck {
            check: arguments
                .and_then(|arguments| arguments.get("name"))
                .and_then(Value::as_str)
                .map(str::to_string),
        },
        Some("done") => Ask::Done,
        Some("state") => Ask::State,
        Some("wait_for_news") => Ask::WaitForNews,
        _ => {
            return Err((
                -32602,
                "Landfall has no such tool; the tools are start_work, run_check, done, state and wait_for_news.".to_string(),
            ));
        }
    };
    // A tool answers once, so the steps said on the way come first in its text.
    let mut steps = String::new();
    let back = client::ask(socket, &ask, &mut |step| steps.push_str(step));
    let (text, code) = client::render(&back);
    let text = steps + &text;
    Ok(json!({
        "content": [{"type": "text", "text": text}],
        "isError": code != 0,
    }))
}
