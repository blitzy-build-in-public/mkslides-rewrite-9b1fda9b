//! The build pipeline.
//!
//! [`discover`] turns a `PATH` into the ordered deck list the rest of the pipeline consumes
//! (`FR-5`), and [`assets_copy`] finds the local files a deck references and copies them into the
//! site tree (`FR-8`).

pub mod assets_copy;
pub mod discover;
