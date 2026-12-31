//! Dependency injection: who provides what, who needs it, and the order in
//! which it starts.
//!
//! Everything is decided once, before the application serves. A mistake stops
//! it with a message that says what to change. What is left for a request is a
//! `Plan`: short lists of steps with numbers in them, and nothing to look up.
//!
//! This crate knows no language. The bridge describes the application through
//! `World`, and makes the values that the plan asks for.

mod borders;
mod choose;
mod circles;
mod graph;
mod late;
pub mod imports;
pub mod layers;
mod plan;
mod replace;
mod roles;
mod world;

pub use graph::Graph;
pub use late::{Late, closure, late};
pub use plan::{From, Plan, Request, Step};
pub use world::{
    Found, Kind, Offer, Provider, Role, Scope, SourceId, TypeId, TypeInfo, Want, World,
};

/// A provider in the graph.
pub type NodeId = usize;
