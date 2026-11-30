//! The `serve` lifecycle: the temporary site, its build, its watcher, and the hand-off to the
//! preview window (`FR-2`, `FR-12`).
//!
//! [`serve`] is everything `mkslides serve` does above the window: it creates the temporary
//! directory the site is built into ([`TEMP_DIR_PREFIX`]), builds it once with the live client
//! enabled, arms the filesystem watcher that turns source edits into [`CustomEvent::Changed`], and
//! then hands control to [`window::run`]. The event loop itself lives in `window.rs` and never
//! returns: it removes the temporary directory and ends the process from inside its close handler,
//! so nothing in this module runs after the hand-off (AAP 0.3.2, 0.9.1).
//!
//! Three boundaries hold the module together:
//!
//! * **No WebView here.** Nothing in this module builds, scripts or touches a `wry::WebView`; that
//!   belongs to `window.rs` alone, which keeps the WebView's `!Send` state on the thread that owns
//!   the event loop.
//! * **No output here.** Every diagnostic `serve` produces — the initial build's warnings, and the
//!   one warning this module raises itself, `D-17` — goes through [`Diagnostics::warn`], so
//!   `--strict` stays the single switch that decides what is fatal (AAP 0.16.1).
//! * **No socket here.** The site reaches the window through the `mkslides` custom protocol in
//!   [`protocol`], never through HTTP, so `serve` opens no listening port (`FR-2`, `NFR-4`, DR-10).

pub mod protocol;
pub mod window;

pub use protocol::{handle, resolve, Resolution};
pub use window::{CustomEvent, WindowConfig};

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use tao::event_loop::EventLoopBuilder;

use crate::builder::{build_site, BuildOptions};
use crate::config::schema::Config;
use crate::error::{Diagnostics, MkslidesError, Warning};
use crate::watcher;

/// Prefix of the temporary site directory `serve` builds into (AAP 0.9.1).
///
/// A contract rather than a preference: `tests/webview_smoke.rs` identifies the directory `serve`
/// must remove before the process exits by matching this prefix among the entries of
/// `std::env::temp_dir()`, so changing it silently disables that assertion.
pub const TEMP_DIR_PREFIX: &str = "mkslides-";

/// The debounce `serve` arms its watcher with (`FR-12`).
///
/// Fixed at 200 ms because `DR-9` removes the option that used to change it: `serve` has no
/// `--debounce-interval` (AAP 0.4.1). Long enough to collapse an editor's save-and-rename burst
/// into one rebuild, short enough that the reload still reads as immediate.
pub const WATCH_DEBOUNCE: Duration = Duration::from_millis(200);

/// Everything `mkslides serve` needs above the window.
///
/// `src/cli.rs` builds this value after applying the checks that belong to the command line — `D-1`
/// for a missing `PATH`, `D-2` for a missing `-f` target, `D-5` for an unknown config key and `D-14`
/// for an input inside the site dir — so nothing here re-validates them. The config is loaded once
/// and reused by the initial build and by every rebuild: a preview re-reads sources when they
/// change, not configuration (`FR-12`).
#[derive(Debug, Clone)]
pub struct ServeOptions {
    /// The deck source `PATH`: a directory of decks or a single `.md` file.
    pub input: PathBuf,

    /// The typed config `config::load` returned (AAP 0.4.4).
    pub config: Config,

    /// The config file that was loaded, when one was; `None` for the built-in defaults.
    pub config_file: Option<PathBuf>,

    /// The directory that relative `index.template`, `slides.template` and `slides.favicon` resolve
    /// against — the config file's directory (AAP 0.4.1).
    pub config_dir: Option<PathBuf>,

    /// `-s/--strict`, applied to the initial build and to every rebuild (`FR-13`).
    pub strict: bool,

    /// `--no-reload`: start no watcher and build with the live client unset, so neither the reload
    /// script nor the error overlay is emitted (`FR-2`, AAP 0.4.1).
    pub no_reload: bool,
}

impl ServeOptions {
    /// The build options for one build of this site.
    ///
    /// The site is built once at startup here and once per change from `window.rs`, and both builds
    /// must agree on the six inputs a build takes. `live` is the only one this command decides:
    /// `--no-reload` unsets it, so `FR-10`'s client and the overlay it defines are absent together
    /// with the watcher that would have driven them.
    fn build_options(&self, site_dir: &Path) -> BuildOptions {
        BuildOptions {
            input: self.input.clone(),
            site_dir: site_dir.to_path_buf(),
            config: self.config.clone(),
            config_file: self.config_file.clone(),
            config_dir: self.config_dir.clone(),
            live: !self.no_reload,
        }
    }
}

/// Builds the site into a temporary directory and previews it in a native window (`FR-2`).
///
/// In order:
///
/// 1. The WebView runtime is checked first (`D-16`). The check precedes both the build — whose
///    result could never be displayed here — and the `tao` event loop, because constructing that
///    loop is itself a display-backend initialisation and would abort before any diagnostic could
///    be printed (see the module header of `window.rs`).
/// 2. A fresh temporary directory named with [`TEMP_DIR_PREFIX`] becomes the site dir. It is
///    removed before the process exits, by the window's teardown path (`FR-2`).
/// 3. One build runs, with the live client enabled unless `--no-reload` (`FR-10`). A failure is the
///    command's error: it propagates as exit `1` and takes the temporary directory with it.
/// 4. The event loop is built and its proxy handed to the watcher, which is armed over the deck
///    source `PATH` and the paths the build reported — the decks, the config file, the referenced
///    assets and the user templates — and never over the site dir, whose every rebuild would
///    trigger the next (`FR-12`).
/// 5. When the watcher cannot start, `D-17` is reported and the preview continues without hot
///    reload: a preview without hot reload is still useful, while a preview that refuses to open is
///    not, so the warning stays non-fatal even under `--strict` (AAP 0.4.8, PF-5).
/// 6. Control passes to [`window::run`], which never returns.
///
/// # Errors
///
/// Returns the initial build's diagnostic — `D-1`, `D-4`, `D-7`, `D-12`, `D-13`, `D-14` or an
/// escalation of a warning under `--strict` — [`MkslidesError::NoWebviewRuntime`] (`D-16`), or
/// [`MkslidesError::Other`] when the temporary directory cannot be created. Once the loop is
/// entered there is no error path left: a failed rebuild is `stderr` plus the in-window overlay,
/// never an exit (`FR-12`).
pub fn serve(options: &ServeOptions) -> Result<(), MkslidesError> {
    let mut diagnostics = Diagnostics::new(options.strict);

    // `D-16` before anything else, and in particular before the loop is built.
    window::ensure_webview_available()?;

    // No `D-` row covers a temporary directory that cannot be created, so it is reported as an
    // unexpected failure rather than given invented wording.
    let temp_dir = tempfile::Builder::new()
        .prefix(TEMP_DIR_PREFIX)
        .tempdir()
        .context("creating the temporary site directory")?;
    let site_dir = temp_dir.path().to_path_buf();

    let outcome = build_site(&options.build_options(&site_dir), &mut diagnostics)?;

    // The loop is built here rather than in `window.rs` because the watcher needs an
    // `EventLoopProxy`, a proxy exists only once the loop does, and the loop cannot start until the
    // site and the watcher are ready. `build` cannot fail in tao 0.34 — its constructor aborts
    // instead of returning an error — which is why `D-16` is checked above rather than here.
    let mut builder = EventLoopBuilder::<CustomEvent>::with_user_event();
    let event_loop = builder.build();

    // This is the only thing that ever sends `CustomEvent::Changed` (AAP 0.9.2). The handle is
    // bound rather than dropped: while it lives the watcher keeps watching, and it must stay alive
    // until the loop takes over, which is why this local is never dropped early.
    let _watcher = if options.no_reload {
        None
    } else {
        let proxy = event_loop.create_proxy();
        // The loop may already have ended while the watcher was shutting down; there is then no
        // event to deliver and nothing a failure would change.
        let spec = watcher::WatchSpec {
            tracked: outcome.watch_paths.clone(),
            source: options.input.clone(),
            site_dir: Some(site_dir.clone()),
        };
        match watcher::spawn(&spec, WATCH_DEBOUNCE, move || {
            let _ = proxy.send_event(CustomEvent::Changed);
        }) {
            Ok(handle) => Some(handle),
            Err(error) => {
                // The `?` is kept so that a warning which does escalate under `--strict` still
                // stops the run; `D-17` itself is strict-exempt and returns `Ok`, so the window
                // opens and stays usable without hot reload (AAP 0.4.8).
                diagnostics.warn(Warning::WatcherUnavailable {
                    detail: error.to_string(),
                })?;
                None
            }
        }
    };

    // Nothing follows the hand-off: `run` ends the process from inside the event loop, so the
    // temporary directory is removed and the watcher stopped by that loop's teardown rather than by
    // a destructor of this frame, which never runs (AAP 0.3.2, 0.9.1). The `TempDir` moves into
    // the window for exactly that reason; do not close it here.
    window::run(WindowConfig {
        event_loop,
        site_dir,
        temp_dir,
        input: options.input.clone(),
        config: options.config.clone(),
        config_file: options.config_file.clone(),
        config_dir: options.config_dir.clone(),
        strict: options.strict,
        live: !options.no_reload,
    })
}

#[cfg(test)]
mod tests {
    // The pure parts of this module, which is all of it that a test can reach without a display:
    // the two constants other tests and requirements pin, and the one decision `serve` makes about
    // what a build receives. Everything else here ends in an event loop that never returns, which
    // is `tests/webview_smoke.rs`'s job.

    use super::*;

    /// The prefix is how the smoke test recognises `serve`'s directory in the temp dir, so both the
    /// literal and a directory created from it are pinned here (AAP 0.9.1).
    #[test]
    fn the_temp_dir_prefix_is_the_one_the_smoke_test_matches() {
        assert_eq!(TEMP_DIR_PREFIX, "mkslides-");

        let dir = tempfile::Builder::new()
            .prefix(TEMP_DIR_PREFIX)
            .tempdir()
            .expect("a temporary directory is creatable");
        let name = dir
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        assert!(name.starts_with("mkslides-"), "{name}");
    }

    /// `FR-12` fixes the debounce; `DR-9` guarantees no option can change it.
    #[test]
    fn the_watch_debounce_is_two_hundred_milliseconds() {
        assert_eq!(WATCH_DEBOUNCE, Duration::from_millis(200));
    }

    /// The build options are the single place `serve` decides what a build receives, for the
    /// initial build and for every rebuild alike — `--no-reload` included (`FR-10`).
    #[test]
    fn the_build_options_carry_the_command_line_and_only_no_reload_removes_the_live_client() {
        let options = ServeOptions {
            input: PathBuf::from("deck.md"),
            config: Config::default(),
            config_file: Some(PathBuf::from("mkslides.yml")),
            config_dir: Some(PathBuf::from("config")),
            strict: true,
            no_reload: false,
        };

        let live = options.build_options(Path::new("site"));
        assert!(live.live, "serve emits the live client unless --no-reload");
        assert_eq!(live.input, options.input);
        assert_eq!(live.site_dir, PathBuf::from("site"));
        assert_eq!(live.config, options.config);
        assert_eq!(live.config_file, options.config_file);
        assert_eq!(live.config_dir, options.config_dir);

        let offline = ServeOptions {
            no_reload: true,
            ..options
        };
        assert!(
            !offline.build_options(Path::new("site")).live,
            "--no-reload emits no live client"
        );
    }
}
