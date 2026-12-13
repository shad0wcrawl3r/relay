//! Relay's Dev.to plugin (design/plugins-native.md §7, step 3): local posts
//! and the Forem articles API, serving PostService as Go did.

pub mod disclosure;
pub mod drift;
pub mod forem;
pub mod posts;
pub mod service;
