//! Relay's Dev.to plugin (design/plugins-native.md §7, step 3): local posts
//! and the Forem articles API, serving PostService as Go did.

pub mod disclosure;
pub mod drift;
pub mod events;
pub mod forem;
pub mod posts;
pub mod service;

/// The `articles` capability: the PostService methods other plugins may
/// call through it (design/plugins-native.md §5b). Sending, publishing and
/// deleting stay with the user, in the editor. `CreateDraft` only makes a
/// new local post (Ship, in the Plane plugin).
pub const ARTICLES: &[&str] =
    &["List", "Get", "PublishedURL", "PromotionURL", "RecordPromotion", "Article", "ArticleBody", "CreateDraft"];
