//! Landfall's door: work comes in through the repository's remote (ADR-0024).
//! On the server, `remote` takes hand-ins from the agents' branches and fills
//! the core's `FrontDoor`, with one fill for `AgentFiles` and one for
//! `CheckRunner`. On the agent's machine, `branch` is the helper, which talks
//! to no server, `client` is the command line's side, and `mcp` offers the
//! same five requests as MCP tools through `client`.

pub mod branch;
pub mod client;
pub mod helper;
pub mod mcp;
pub mod remote;
pub mod wire;
