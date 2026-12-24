//! Application services: filesystem listing, full-text/regex search, and
//! optional syntax highlighting.

/// Synchronous filesystem listing services.
pub mod fs;
/// Full-text and regex file search services.
pub mod search;
/// Syntax highlighting backed by `syntect`, mapped to GPUI colors.
#[cfg(feature = "gui")]
pub mod syntax;

/// Native Prime Drop provider using the existing Ferry transport.
#[cfg(feature = "nearby")]
pub mod nearby_provider;
#[cfg(feature = "nearby")]
mod quickshare_provider;
