//! Crate root for the library-embedding integration suite.
//!
//! The suite lives in `tests/library_embedding/` so its exec support stays
//! colocated; this root wires the directory into Cargo's test discovery.

#[path = "library_embedding/mod.rs"]
mod library_embedding;
