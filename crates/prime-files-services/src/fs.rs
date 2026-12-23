//! Directory listing with stable, case-insensitive ordering and cursor paging,
//! plus synchronous file mutation operations (see [`ops`]) and the trash
//! (see [`trash`]).

/// Synchronous directory listing.
pub mod listing;
/// Synchronous file mutation operations with cross-volume and conflict handling.
pub mod ops;
/// Listing, restoring from, and emptying the trash.
pub mod trash;

/// Transfer admission from typed storage and volume observations.
pub mod transfer_admission;

/// Bounded staged-prefix verification for resumable transfers.
pub mod verified_resume;

/// Exclusive Unix staged-copy ownership.
#[cfg(unix)]
pub mod owned_stage;
