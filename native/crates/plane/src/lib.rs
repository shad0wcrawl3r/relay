//! Relay's Plane plugin (design/plugins-native.md §7, step 3): the Plane
//! app-installation sign-in and REST API, ported from internal/plane, and
//! the PlaneService and ShipLogService the UI calls.
//!
//! Plane is the source of truth. Item content stays in memory and in the
//! encrypted display cache (the plugin's vault store); it never reaches the
//! logs, and locked projects and modules never reach the UI until unlocked.

pub mod api;
pub mod auth;
pub mod checklist;
pub mod client;
pub mod config;
pub mod host;
pub mod locks;
pub mod model;
pub mod plan;
pub mod service;
pub mod ship;
