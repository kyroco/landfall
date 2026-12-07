//! Landfall's core. It knows only the flow of landing work: take work in, merge it,
//! look up the checks, land it or tell the agent. Every job it hands out is a point
//! declared in `points`, and every part plugs in by filling one. The core names no part.

pub mod flow;
pub mod points;
pub mod stand_in;

pub use flow::{Answer, CheckAnswer, Checks, Flow, OtherWork, OwnWork, Reply, Request};
pub use points::*;
