//! Relay plugins (design/plugins-native.md).
//!
//! A plugin is an executable Relay starts and talks to with gRPC over Unix
//! socket files (`proto`), after a `Hello` handshake. Its manifest
//! (`manifest`) says what it serves, uses, exposes and adds to the UI.

pub mod gate;
pub mod index;
pub mod graph;
pub mod manifest;
pub mod page;
pub mod process;
pub mod proto;
pub mod registry;
pub mod sdk;
