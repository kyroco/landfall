//! Landfall's front door. On the server, `server` is the web front door that
//! fills the core's `FrontDoor` point, and `link` is the link to the agents'
//! helpers, with one fill for `AgentFiles` and one for `CheckRunner`, so the
//! server reaches an agent's folder and checks only through that agent's
//! helper, which asks the server for calls and is never reached from outside.
//! On the agent's machine, `helper` carries the agent's requests and answers
//! those calls, `client` is the command line's side, and `mcp` offers the
//! same five requests as MCP tools through `client`. `remote` is the door that
//! takes work in through the repository's remote instead (ADR-0024), and on
//! the agent's machine `branch` is the helper for it, which talks to no server.

pub mod branch;
pub mod client;
pub mod helper;
pub mod link;
pub mod mcp;
pub mod remote;
pub mod server;
pub mod wire;
