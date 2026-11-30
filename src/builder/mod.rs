//! The build pipeline.
//!
//! [`discover`] turns a `PATH` into the ordered deck list the rest of the pipeline consumes
//! (`FR-5`), [`assets_copy`] finds the local files a deck references and copies them into the
//! site tree (`FR-8`), and [`render`] turns a deck into its page (`FR-6`).

pub mod assets_copy;
pub mod discover;
pub mod render;
