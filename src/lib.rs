//! `mkslides` — a Rust reimplementation of the `mkslides` static site generator.
//!
//! The crate root forbids `unsafe` (`NFR-6`) and declares the modules the binary and the
//! integration tests reach into. Each module is declared `pub` so callers write
//! `mkslides::preview::protocol::resolve` rather than reaching through a private path.
//!
//! Modules whose files are not in the tree yet are not declared here: their contents land with
//! them, and a declaration without a file behind it would stop the crate from compiling at all.

#![forbid(unsafe_code)]

pub mod assets;
pub mod builder;
pub mod cli;
pub mod config;
pub mod error;
pub mod preview;
pub mod watcher;
