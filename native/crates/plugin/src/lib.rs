//! Relay plugins (design/plugins-native.md).
//!
//! A plugin is an executable the host starts with one end of a socketpair as
//! fd 3, speaking JSON lines (`wire`), after a `Plugin.Hello` handshake. Its
//! manifest (`manifest`) says what it serves, needs and adds to the UI.

pub mod gate;
pub mod graph;
pub mod manifest;
pub mod process;
pub mod registry;
pub mod sdk;
pub mod wire;
