//! Landfall's front door. It fills the core's `FrontDoor` point: the server
//! takes the five requests over HTTP, each with the token of one agent, and the
//! helper on each agent's machine carries the requests the agent makes on the
//! command line. The server reaches an agent's folder and checks only through
//! that agent's helper, which asks the server for calls, so the agent's machine
//! is never reached from outside.

pub mod agents;
pub mod client;
pub mod helper;
pub mod server;
pub mod wire;
