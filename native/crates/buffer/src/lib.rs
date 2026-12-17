//! Relay's Buffer plugin (design/plugins-native.md §7, step 3): Buffer's
//! OAuth sign-in and GraphQL API, ported from internal/buffer, and the
//! BufferService the UI calls.

pub mod api;
pub mod client;
pub mod oauth;
pub mod plan;
pub mod service;
