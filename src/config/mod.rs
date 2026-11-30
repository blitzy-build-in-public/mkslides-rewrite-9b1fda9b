//! Configuration: the typed YAML schema and the per-deck front matter.
//!
//! [`schema`] owns the config keys and their contract defaults (`FR-3`); [`frontmatter`] owns the
//! per-deck block that overrides those keys for one deck (`FR-4`).

pub mod frontmatter;
pub mod schema;
