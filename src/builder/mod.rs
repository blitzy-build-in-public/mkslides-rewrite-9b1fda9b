//! The build pipeline.
//!
//! [`discover`] turns a `PATH` into the ordered deck list the rest of the pipeline consumes
//! (`FR-5`), [`assets_copy`] finds the local files a deck references and copies them into the
//! site tree (`FR-8`), [`render`] turns a deck into its page (`FR-6`), and [`index`] renders the
//! listing page that links every deck (`FR-9`).

pub mod assets_copy;
pub mod discover;
pub mod index;
pub mod render;
