//! The Webview preview surface.
//!
//! [`protocol`] maps a request path on the `mkslides` custom scheme onto a file inside the served
//! site, and answers 404 for anything that escapes it (`FR-11`, `NFR-4`). [`window`] owns the
//! native window that scheme is registered on, its event loop and its teardown (`FR-2`, `FR-12`).

pub mod protocol;
pub mod window;
