//! Landfall's core. It knows only the flow of landing work: take work in, merge it,
//! land it or tell the agent. Every job it hands out is a point
//! declared in `points`, and every part plugs in by filling one. The core names no part.

pub mod flow;
pub mod landing_message;
pub mod points;
pub mod stand_in;

pub use flow::{Answer, FIXER, Flow, Reply, Request};
pub use landing_message::{LandedWork, combined_landing_message, landed_agents, landing_message};
pub use points::*;
