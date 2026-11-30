//! `mkslides` — a Rust reimplementation of the Python `mkslides` static site generator.
//!
//! The package carries two targets, both named `mkslides`: this library and the binary in
//! `src/main.rs`, which parses the command line and hands it to [`cli::run`]. The library target
//! exists because an integration test under `tests/` can only import a library, and the contract
//! those tests exercise is the same contract the binary drives: `build`, which renders decks into a
//! static reveal.js site, and `serve`, which does the same into a temporary directory and shows it
//! in a native Webview window.
//!
//! Every module is `pub` and each entry point is re-exported at the root, so a caller writes
//! `mkslides::builder::build_site` or `mkslides::preview::protocol::resolve` rather than reaching
//! through a private path.
//!
//! The crate contains no `unsafe` code (`NFR-6`), no async runtime, no HTTP server, no subprocess
//! and no Markdown parser: reveal.js renders the Markdown in the browser, so a deck body is
//! embedded as text and never parsed here (`A3`).
//!
//! `#![forbid(unsafe_code)]` is written as the first item so the ban is a compile error rather than
//! a review note, and `#![warn(missing_docs)]` turns an undocumented public item into a failure of
//! `clippy -- -D warnings` in CI.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod assets;
pub mod builder;
pub mod cli;
pub mod config;
pub mod error;
pub mod preview;
pub mod watcher;

pub use builder::{build_site, BuildOptions, BuildOutcome};
pub use config::load;
pub use preview::protocol::{handle, resolve, Resolution};
