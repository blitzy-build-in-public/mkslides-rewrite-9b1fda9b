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

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::Context;
use walkdir::WalkDir;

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

/// Creates the temporary site directory `serve` builds into, reachable only by its owner (`FR-2`).
///
/// The tree holds the author's own deck sources — every page carries its deck's Markdown in full,
/// inside the `<textarea data-template>` reveal.js renders (`FR-6`) — so it belongs to the user
/// running `serve` and to no other account, for as long as it exists: a tree that a signal-killed
/// run leaves behind included, because the teardown that removes it runs only on the paths the
/// product controls (`FR-2`, AAP 0.9.1). `tempfile` creates a temp directory with mode `0o777`
/// before the process umask (its `Builder::permissions` documentation), never tightens it, and
/// under the usual umask `0o022` the tree would land at `0o755` with `0o644` pages that any local
/// account could list and read. `0o700` closes that at the directory, whose own mode is what
/// bounds every other account's reach into anything written beneath it, and it is set as the
/// directory is created rather than afterwards, so no instant exists in which the tree is wider.
///
/// Owner-only mode is a Unix notion, spelled through `std::os::unix::fs::PermissionsExt`: the
/// permission is asked for on Unix alone, and elsewhere the platform's own default for a temporary
/// directory stands exactly as `tempfile` chose it, which is what keeps the crate building on every
/// target `NFR-5` names.
///
/// The context that turns a failure into a diagnostic stays with the caller, because that
/// diagnostic is `serve`'s: no `D-` row covers a temporary directory that cannot be created.
fn create_temp_site_dir() -> std::io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(TEMP_DIR_PREFIX);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        // `tempfile` applies these bits through the creating syscall, so the umask can only narrow
        // them: `0o700` under any umask that leaves the owner's own bits alone, never `0o755`.
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder.tempdir()
}

/// The debounce `serve` arms its watcher with (`FR-12`).
///
/// Fixed at 200 ms because `DR-9` removes the option that used to change it: `serve` has no
/// `--debounce-interval` (AAP 0.4.1). Long enough to collapse an editor's save-and-rename burst
/// into one rebuild, short enough that the reload still reads as immediate.
pub const WATCH_DEBOUNCE: Duration = Duration::from_millis(200);

/// What one source file was like at the instant [`source_state`] looked at it (`FR-12`).
///
/// The two fields are the cheapest pair a rebuild can be made to react to: a change of either is a
/// change of the file. The modification time is the finer one, and it is an `Option` because a
/// filesystem is allowed not to report one, in which case the length still answers for anything
/// that changes the file's size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileState {
    /// The modification time the filesystem reported, when it reported one at all.
    modified: Option<SystemTime>,

    len: u64,
}

/// The state of every source file `serve` builds from, as of one walk of the sources (`FR-12`).
///
/// Keyed by the path as walked, so two snapshots of an unchanged tree compare equal by
/// construction: both walks visit the same entries in the same spelling.
type SourceState = BTreeMap<PathBuf, FileState>;

/// Snapshots the current state of the sources `serve` builds from (`FR-12`).
///
/// This exists to close one interval, and only that: [`serve`] takes a snapshot before its initial
/// build and another one once its watcher has been armed, and a difference between them means
/// something changed while no watch was listening. Nothing here watches anything, so the snapshot
/// costs one walk of the sources and no polling at all — an idle preview stays under `NFR-2`'s 1%.
///
/// `input` is the deck source `PATH`. A directory is walked for every regular file beneath it — a
/// symbolic link to one included, read through its path so that its target's state is recorded —
/// and any entry whose name starts with `.` is pruned with its whole subtree below the root, so a
/// `.git` directory or an editor's `.#deck.md` lock file never contributes a spurious change. A
/// link is read through because that is what a rebuild reads: an asset reached through a link whose
/// target stays inside the source root is copied from the link, so the bytes the site receives are
/// its target's (`FR-8`, DR-23) — and a target rewritten between two builds publishes the new
/// bytes. Discovery decides the other way, and still does — every entry is judged by its own
/// type, so a symlinked file is never a deck (`FR-5`) — because this walk asks what a rebuild
/// would read, not which files are decks. A file `PATH` is the only deck whatever its extension,
/// so just that file is recorded. `config_file` is recorded too when the run resolved one, because
/// editing the configuration rebuilds the site (`FR-12`) and it usually sits outside the source
/// tree. `named` lists the custom templates the configuration names — `slides.template` and
/// `index.template`, as [`crate::builder::render::configured_template_paths`] resolves them — for
/// the same reason, and more sharply: a template path resolves against the config file's
/// directory, so a custom template normally sits outside the source tree as well, where no walk
/// of `input` would ever reach it.
///
/// A `named` path is recorded only when it resolves to a regular file, the best-effort rule the rest
/// of this snapshot follows: a path that is a directory, missing or unreadable is left out rather
/// than turned into an error, because the build that follows is what reports a template it cannot
/// use (`D-12`).
///
/// Best effort throughout: an entry that cannot be read is left out rather than turned into an
/// error or a diagnostic, because every failure this walk can meet — an unreadable directory, a
/// dangling link, a file removed between the walk's readdir and its metadata call — is either
/// reported by the build that follows with the diagnostic that owns it, or is exactly the change
/// the comparison exists to notice.
fn source_state(input: &Path, config_file: Option<&Path>, named: &[PathBuf]) -> SourceState {
    let mut state = SourceState::new();
    match fs::metadata(input) {
        // A file `PATH` is the only deck whatever its extension (FR-5), and there is no tree to
        // walk: the file the user named is the source, so just that file is recorded.
        Ok(metadata) if metadata.is_file() => record_file(&mut state, input, &metadata),
        Ok(_) => walk_sources(&mut state, input),
        Err(_) => {}
    }
    if let Some(config_file) = config_file {
        if let Ok(metadata) = fs::metadata(config_file) {
            record_file(&mut state, config_file, &metadata);
        }
    }
    for path in named {
        if let Ok(metadata) = fs::metadata(path) {
            if metadata.is_file() {
                record_file(&mut state, path, &metadata);
            }
        }
    }
    state
}

/// Records every source file below the directory `input`, pruning hidden entries like discovery
/// does (`FR-5`, `FR-12`).
fn walk_sources(state: &mut SourceState, input: &Path) {
    let walk = WalkDir::new(input)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| entry.depth() == 0 || !is_hidden(entry.file_name()));
    for entry in walk {
        // A directory the walker could not read is skipped here and reported by the build, if it is
        // reported at all; a snapshot is not the place to invent a diagnostic.
        let Ok(entry) = entry else { continue };
        if entry.file_type().is_dir() {
            // The walker descends into a directory itself, and only files are sources.
            continue;
        }
        // Read through the path rather than through the entry: `follow_links(false)` reports a link
        // itself, and what a rebuild reads is the link's target — an asset reached through a link
        // that stays inside the source root is copied from the link, so the site receives its
        // target's bytes (FR-8, DR-23) — so it is the target's state a snapshot must carry.
        // Discovery decides the other way and still does, judging every entry by its own type, so
        // no link is ever a deck (FR-5): this walk asks what a rebuild would read, not which files
        // are decks. A dangling link, a file that vanished mid-walk and a special file all answer
        // the same way — nothing about them can change a rebuild, so nothing is recorded.
        let Ok(metadata) = fs::metadata(entry.path()) else {
            continue;
        };
        if metadata.is_file() {
            record_file(state, entry.path(), &metadata);
        }
    }
}

/// Records `path`'s state as `metadata` reports it, replacing whatever was held for that path.
fn record_file(state: &mut SourceState, path: &Path, metadata: &fs::Metadata) {
    state.insert(
        path.to_path_buf(),
        FileState {
            modified: metadata.modified().ok(),
            len: metadata.len(),
        },
    );
}

/// Whether `name` starts with the `.` that marks a hidden entry, which discovery prunes (`FR-5`).
///
/// Discovery owns the rule, and its copy is private to `builder::discover`: this module needs the
/// one comparison rather than that module's walk, so it is spelled again here as `src/watcher.rs`
/// spells the deck extension — reading a neighbour's rule, not redefining it.
fn is_hidden(name: &OsStr) -> bool {
    name.as_encoded_bytes().first() == Some(&b'.')
}

/// Everything `mkslides serve` needs above the window.
///
/// `src/cli.rs` builds this value after applying the checks that belong to the command line — `D-1`
/// for a missing `PATH`, `D-2` for a missing `-f` target, `D-5` for an unknown config key and `D-14`
/// for an input inside the site dir — so nothing here re-validates them.
///
/// The configuration travels in two spellings, because a rebuild needs a different one from the
/// initial build: the values in [`ServeOptions::config`] with the file they came from
/// ([`ServeOptions::config_file`]) are what the initial build reads, while
/// [`ServeOptions::config_file_argument`] — the `-f` value as the user gave it — is what the window
/// carries, so every rebuild re-resolves the file the way the command line did. That is what keeps
/// a deleted `-f` target `D-2` and a deleted default `mkslides.yml` silent (`FR-12`, AAP 0.4.7,
/// 0.4.9).
#[derive(Debug, Clone)]
pub struct ServeOptions {
    /// The deck source `PATH`: a directory of decks or a single `.md` file.
    pub input: PathBuf,

    /// The typed config `config::load` returned (AAP 0.4.4), used by the initial build.
    pub config: Config,

    /// The config file `config::load` read, resolved the way the command line resolves it; `None`
    /// when the run used the built-in defaults.
    ///
    /// The initial build uses it, and it is the file that build names among its watch paths, so
    /// editing it rebuilds the served site (`FR-12`). It is deliberately not what the window
    /// carries: a rebuild must re-resolve the default rather than demand the file this run
    /// happened to resolve (see [`ServeOptions::config_file_argument`]).
    pub config_file: Option<PathBuf>,

    /// The `-f/--config-file` value exactly as the user gave it, and `None` when the run fell back
    /// to the default (AAP 0.4.3).
    ///
    /// Every rebuild re-resolves this, and the provenance is the diagnostic: `-f` names a file that
    /// does not exist is `D-2` (`error: config file not found: <file>`, exit 1), while a default
    /// `mkslides.yml` that is absent — at startup or after being deleted while `serve` runs — is
    /// ignored silently and the built-in defaults apply (AAP 0.4.7 `D-2`, AAP 0.4.9).
    pub config_file_argument: Option<PathBuf>,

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
    /// The build options for the initial build of this site.
    ///
    /// A rebuild does not come through here: `window::rebuild_options` loads the configuration again
    /// before it builds (`FR-12`), which is why this command keeps the values a build takes rather
    /// than only the file they came from. `live` is the only one this command decides:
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
/// 1. The WebView runtime is probed first (`D-16`): a host with no windowing system is refused
///    before the build — whose result could never be displayed here — and before the `tao` event
///    loop, which would abort before any diagnostic could be printed (see the module header of
///    `window.rs`).
/// 2. A fresh temporary directory named with [`TEMP_DIR_PREFIX`] becomes the site dir, created
///    owner-only by `create_temp_site_dir` because it holds the author's own deck sources. It is
///    removed before the process exits, by the window's teardown path (`FR-2`). Unless
///    `--no-reload` asked for no watcher at all, the state of every source is captured here
///    (`source_state`): the deck source tree, the config file, and the custom templates the
///    configuration names — which usually sit outside that tree, because a template path resolves
///    against the config file's directory (AAP 0.4.1). This is the last instant before the build
///    reads them, and step 6 compares that snapshot against one taken once the watcher has been
///    armed (`FR-12`).
/// 3. One build runs, with the live client enabled unless `--no-reload` (`FR-10`). A failure is the
///    command's error: it propagates as exit `1` and takes the temporary directory with it.
/// 4. The event loop is built through [`window::build_event_loop`], which wraps that construction
///    because it initialises the display backend too and a `tao` loop reports a failure there by
///    panicking: the wrapper is `D-16`'s second reach, so a display that is set but unreachable
///    exits `1` with the guidance line rather than at `101` with a backtrace. Its proxy is then
///    handed to the watcher, which is armed over the deck source `PATH` and the paths the build
///    reported — the decks, the config file, the referenced assets and the user templates — and
///    never over the site dir, whose every rebuild would trigger the next (`FR-12`).
/// 5. When the watcher cannot start, `D-17` is reported and the preview continues without hot
///    reload: a preview without hot reload is still useful, while a preview that refuses to open is
///    not, so the warning stays non-fatal even under `--strict` (AAP 0.4.8, PF-5).
/// 6. The interval between the build and the armed watcher is closed explicitly. No watch exists
///    before step 4, and the loop's construction alone takes hundreds of milliseconds, so a source
///    written in that interval would produce no event, no rebuild, no reload and no diagnostic until
///    the next change. The same sources are therefore snapshot again here — the deck source tree,
///    the config file, and the custom templates the configuration names, which sit outside that
///    tree as they usually do — and a difference from step 2 queues exactly one
///    [`CustomEvent::Changed`], which the loop delivers as soon as it starts and which the window
///    turns into one rebuild and one reload (`FR-12`). It happens whether or not a watcher started:
///    the comparison is a snapshot, not a watch, and a preview showing a stale page is no better off
///    for having lost the edit to `D-17` instead of to the gap.
/// 7. Control passes to [`window::run`], which never returns. Every rebuild it runs loads the config
///    file again from the `-f` argument as the user gave it — `None` re-resolves the default — so a
///    change to the configuration takes effect in the preview, a change that no longer loads is
///    reported on the rebuild that reads it, and a deleted default `mkslides.yml` stays silent while
///    a deleted `-f` target is `D-2` (`FR-12`, AAP 0.4.7, 0.4.9). Each successful rebuild also
///    retargets the watcher's tracked set with the paths that build reported, so a custom template or
///    a referenced asset the configuration names only after startup is watched from the rebuild that
///    uses it rather than never (`FR-12`); a failed rebuild retargets nothing, leaving the last good
///    site's watch set beside the site itself.
///
/// The window owns the watcher below, because it is the frame that ends the process: its teardown
/// drops the handle — stopping the debouncer and joining both of the watcher's threads — before it
/// removes the temporary site directory, so no callback outlives the tree it reports on (`AAP 0.9.1`).
///
/// # Errors
///
/// Returns the initial build's diagnostic — `D-1`, `D-4`, `D-7`, `D-12`, `D-13`, `D-14` or an
/// escalation of a warning under `--strict` — [`MkslidesError::NoWebviewRuntime`] (`D-16`), or
/// [`MkslidesError::Other`] when the temporary directory cannot be created. Once the loop is
/// entered there is no error path left: a failed rebuild is `stderr` plus the in-window overlay,
/// never an exit (`FR-12`).
///
/// The typed error is this module's concrete spelling of AAP 0.9.1's key item, written
/// `fn serve(&ServeOptions) -> Result<()>` in a column that elides the error type on every row:
/// `Result<(), MkslidesError>` is kept because `src/main.rs` prints the diagnostic's `Display` and
/// maps its `exit_code()` at the process boundary, and the typed error lifts through `?`, so no
/// behaviour differs from the sketch.
pub fn serve(options: &ServeOptions) -> Result<(), MkslidesError> {
    let mut diagnostics = Diagnostics::new(options.strict);

    // `D-16` before anything else, and in particular before the loop is built. This is the half of
    // the check that needs no loop — a host with no windowing system at all; a display that is set
    // but unreachable is `window::build_event_loop`'s to report, when it builds one.
    window::ensure_webview_available()?;

    // No `D-` row covers a temporary directory that cannot be created, so it is reported as an
    // unexpected failure rather than given invented wording. The directory's owner-only mode is
    // `create_temp_site_dir`'s; only the context that reports the failure is this call's.
    let temp_dir = create_temp_site_dir().context("creating the temporary site directory")?;
    let site_dir = temp_dir.path().to_path_buf();

    // The custom templates the configuration names, resolved once for both snapshots below. They are
    // sources of the served site like any deck (`FR-12`), and because `slides.template` and
    // `index.template` resolve against the config file's directory they usually sit outside the deck
    // source tree, where the walk below can never reach them. The build reports the same files among
    // its `watch_paths`, but only once it has returned — too late to be the "before" half of the
    // arming-gap comparison, which is taken before the build reads anything.
    let named_templates = crate::builder::render::configured_template_paths(
        &options.config,
        options.config_dir.as_deref(),
    );

    // What every source looked like before the build below reads it. This is the "before" half of
    // the arming-gap comparison that follows the watcher's arm attempt: an edit that lands from
    // here until that point is invisible to a watch, and only this snapshot can tell that it
    // happened. `--no-reload` takes neither half, because it arms no watcher and must not rebuild
    // at all (AAP 0.4.1).
    let sources_before = if options.no_reload {
        None
    } else {
        Some(source_state(
            &options.input,
            options.config_file.as_deref(),
            &named_templates,
        ))
    };

    let outcome = build_site(&options.build_options(&site_dir), &mut diagnostics)?;

    // The loop is built here rather than in `window.rs` because the watcher needs an
    // `EventLoopProxy`, a proxy exists only once the loop does, and the loop cannot start until the
    // site and the watcher are ready. Constructing it initialises the display backend, and `tao`'s
    // constructor reports a failure there by panicking rather than returning an error, so
    // `window::build_event_loop` wraps the call and turns the abort into `D-16`: a `DISPLAY` that no
    // server answers exits 1 with the guidance line instead of panicking at exit 101.
    let event_loop = window::build_event_loop()?;

    // The watcher is the sender of `CustomEvent::Changed` (AAP 0.9.2), and the arming-gap
    // comparison below is the only other one. The handle travels into the window below rather than
    // staying here: this frame never runs again, so the window's teardown is the only place the
    // watcher can be stopped, and it drops the handle before it removes the served tree. The route
    // to the watcher's tracked set travels beside it: it is `Some` exactly when a watcher started,
    // so a rebuild retargets the watcher that exists and nothing at all under `--no-reload` or after
    // `D-17` (`FR-12`).
    let (watcher, tracked) = if options.no_reload {
        (None, None)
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
            Ok(handle) => {
                let tracked = handle.tracked_set();
                (Some(handle), Some(tracked))
            }
            Err(error) => {
                // The `?` is kept so that a warning which does escalate under `--strict` still
                // stops the run; `D-17` itself is strict-exempt and returns `Ok`, so the window
                // opens and stays usable without hot reload (AAP 0.4.8).
                diagnostics.warn(Warning::WatcherUnavailable {
                    detail: error.to_string(),
                })?;
                (None, None)
            }
        }
    };

    // The arming gap is closed here, and this is the only place that needs to know it exists. The
    // build above and the loop construction take hundreds of milliseconds between the last source
    // read and the moment a watch can report anything, and nothing signals a write that lands in
    // between: it would produce no event, no rebuild, no reload and no diagnostic, and the served
    // page would keep the stale output until some later change happened to be observed. Comparing
    // the snapshot taken before the build against one taken now catches exactly that, and one
    // `CustomEvent::Changed` is queued for it. `tao` buffers a proxy event sent before `run` and
    // delivers it as soon as the loop starts, so the path the watcher would have driven — shell
    // `changed`, the rebuild worker, the reload — runs once (`FR-12`).
    //
    // It runs whether or not a watcher started. A watcher that failed is `D-17`, whose preview is
    // still a preview and shows a stale page just as badly as a watched one would; the comparison
    // costs one walk of the sources and no polling, so it neither weakens `D-17`'s degradation nor
    // `NFR-2`'s idle budget.
    if let Some(before) = sources_before {
        if source_state(
            &options.input,
            options.config_file.as_deref(),
            &named_templates,
        ) != before
        {
            let _ = event_loop.create_proxy().send_event(CustomEvent::Changed);
        }
    }

    // Nothing follows the hand-off: `run` ends the process from inside the event loop, so the
    // temporary directory is removed and the watcher stopped by that loop's teardown rather than by
    // a destructor of this frame, which never runs (AAP 0.3.2, 0.9.1). The `TempDir` and the
    // `WatchHandle` both move into the window for exactly that reason; do not close or drop either
    // here.
    //
    // The window receives the `-f` argument, not the path this run resolved from it: a rebuild
    // re-resolves the default itself, so a default `mkslides.yml` deleted while serving falls back
    // to the built-in defaults instead of becoming the `D-2` its absence is explicitly not
    // (AAP 0.4.7, 0.4.9).
    window::run(WindowConfig {
        event_loop,
        site_dir,
        temp_dir,
        input: options.input.clone(),
        config_file: options.config_file_argument.clone(),
        strict: options.strict,
        live: !options.no_reload,
        tracked,
        watcher,
    })
}

#[cfg(test)]
mod tests {
    // The pure parts of this module, which is all of it that a test can reach without a display:
    // the two constants other tests and requirements pin, the one decision `serve` makes about what
    // a build receives, and the source snapshot its arming-gap comparison rests on. Everything else
    // here ends in an event loop that never returns, which is `tests/webview_smoke.rs`'s job.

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

    /// The served tree carries the author's own deck sources, page text included, so the directory
    /// `serve` builds into must be reachable only by the user running it, for as long as it exists —
    /// a tree left behind by a signal-killed run included (`FR-2`). `tempfile`'s own default is
    /// `0o777` before the umask and it never tightens that, so this pins the mode the helper asks
    /// for rather than the crate's default. Pinning the directory is enough: a page inside it is
    /// reached through the directory, so `0o700` on the tree is what a second account runs into
    /// first, whatever the file modes beneath it happen to be.
    ///
    /// The name is pinned here too, because the smoke test recognises `serve`'s tree by
    /// [`TEMP_DIR_PREFIX`] and this helper now creates it (AAP 0.9.1).
    #[cfg(unix)]
    #[test]
    fn the_temporary_site_dir_is_reachable_only_by_its_owner() {
        use std::os::unix::fs::PermissionsExt;

        let dir = create_temp_site_dir().expect("a temporary directory is creatable");
        let mode = fs::metadata(dir.path())
            .expect("the temporary directory is statable")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            mode, 0o700,
            "only the user running serve may reach the tree it serves"
        );

        let name = dir
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        assert!(name.starts_with(TEMP_DIR_PREFIX), "{name}");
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
            // No `-f`: the file above is the default resolution, which is the pairing that must
            // keep a deleted default silent in a rebuild (AAP 0.4.7 `D-2`).
            config_file_argument: None,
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

    /// `serve` decides "a source changed while nothing was watching" on this snapshot's equality and
    /// nothing else, so an unchanged tree must compare equal — otherwise every preview would rebuild
    /// once for no reason — and every way a source can change must compare unequal (`FR-12`).
    ///
    /// The cases share one tree and are folded into one test because each is the same question about
    /// a different mutation: the equality an arming-gap comparison rests on.
    #[test]
    fn source_state_is_equal_for_an_unchanged_tree_and_differs_for_every_kind_of_change() {
        let root = tempfile::Builder::new()
            .prefix("mkslides-source-state-")
            .tempdir()
            .expect("a temporary directory is creatable");
        let input = root.path().join("decks");
        let config = root.path().join("mkslides.yml");
        fs::create_dir_all(input.join("sub")).expect("the deck tree is creatable");
        fs::write(input.join("a.md"), "# A\n").expect("the deck is writable");
        fs::write(input.join("sub/c.md"), "# C\n").expect("the nested deck is writable");
        fs::write(input.join(".hidden.md"), "# Hidden\n").expect("the hidden deck is writable");
        fs::write(&config, "index:\n  title: Reference\n").expect("the config file is writable");

        let unchanged = source_state(&input, Some(&config), &[]);
        assert_eq!(
            unchanged,
            source_state(&input, Some(&config), &[]),
            "two snapshots of one untouched tree must compare equal"
        );
        assert!(
            unchanged.contains_key(&input.join("sub/c.md")),
            "a deck below the root is a source, nested ones included: {unchanged:?}"
        );
        assert!(
            !unchanged.contains_key(&input.join(".hidden.md")),
            "a hidden entry is pruned, so it is never a source: {unchanged:?}"
        );

        fs::write(input.join("a.md"), "# A\n\nsecond slide\n").expect("the deck is rewritable");
        let appended = source_state(&input, Some(&config), &[]);
        assert_ne!(appended, unchanged, "appending to a deck is a change");

        fs::write(input.join("sub/d.md"), "# D\n").expect("the new deck is writable");
        let added = source_state(&input, Some(&config), &[]);
        assert_ne!(added, appended, "a deck added below the root is a change");

        fs::write(input.join(".hidden.md"), "# Hidden\n\nmore\n")
            .expect("the hidden deck is rewritable");
        fs::write(input.join(".gitignore"), "/site\n").expect("the hidden file is writable");
        let hidden = source_state(&input, Some(&config), &[]);
        assert_eq!(
            hidden, added,
            "writing a hidden entry is not a change, because discovery prunes it"
        );

        fs::remove_file(input.join("sub/c.md")).expect("the nested deck is removable");
        let removed = source_state(&input, Some(&config), &[]);
        assert_ne!(removed, hidden, "removing a deck is a change");

        fs::write(&config, "index:\n  title: Renamed\n").expect("the config file is rewritable");
        assert_ne!(
            source_state(&input, Some(&config), &[]),
            removed,
            "editing the config file is a change, wherever it sits"
        );

        // A custom template the configuration names sits beside the config file, outside the deck
        // source tree this walk covers, so only the `named` list can record it — and an edit there
        // must read as a change, or an edit written before the watcher is armed is lost (`FR-12`).
        let templates = root.path().join("tpl");
        fs::create_dir_all(&templates).expect("the template directory is creatable");
        let template = templates.join("slide.j2");
        fs::write(&template, "<html>{{ title }}</html>\n").expect("the template is writable");
        assert!(
            !removed.contains_key(&template),
            "a path outside the deck source tree is not a source unless it is named: {removed:?}"
        );
        let named = source_state(&input, Some(&config), std::slice::from_ref(&template));
        assert!(
            named.contains_key(&template),
            "a named template outside the source tree is a source: {named:?}"
        );
        let directory_named = source_state(&input, Some(&config), std::slice::from_ref(&templates));
        assert!(
            !directory_named.contains_key(&templates),
            "a named path that is not a regular file is not a source: {directory_named:?}"
        );
        fs::write(&template, "<html>{{ title }} edited</html>\n")
            .expect("the template is rewritable");
        assert_ne!(
            source_state(&input, Some(&config), std::slice::from_ref(&template)),
            named,
            "editing a named template is a change, wherever it sits"
        );

        let single = root.path().join("only.md");
        fs::write(&single, "# Only\n").expect("the single deck is writable");
        let one_file = source_state(&single, None, &[]);
        assert_eq!(
            one_file.len(),
            1,
            "a file PATH is the only source, so its tree is not walked: {one_file:?}"
        );
        assert!(one_file.contains_key(&single));
    }

    /// A snapshot reads through a link where the walk meets it: the entry is a source of the
    /// rebuilt site under the link's own path — the path a deck references and the build copies
    /// from — and the state recorded for it is the state of the bytes that copy publishes, so a
    /// target rewritten between two snapshots reads as a change (`FR-8`, DR-23). Discovery
    /// answers a different question, judging every entry by its own type, so this same link is
    /// never a deck (`FR-5`); what is pinned here is the snapshot's answer, which the arming-gap
    /// comparison rests on (`FR-12`).
    #[cfg(unix)]
    #[test]
    fn a_link_to_a_file_inside_the_tree_is_recorded_where_it_sits() {
        use std::os::unix::fs::symlink;

        let root = tempfile::Builder::new()
            .prefix("mkslides-source-state-")
            .tempdir()
            .expect("a temporary directory is creatable");
        let input = root.path().join("decks");
        let image = input.join("img/pic.png");
        fs::create_dir_all(input.join("img")).expect("the asset directory is creatable");
        fs::write(&image, "png bytes\n").expect("the asset is writable");
        // Relative, so the link names its target the way a deck beside it would (`FR-8`).
        let link = input.join("img/alias.png");
        symlink("pic.png", &link).expect("a link to a file inside the tree");

        let before = source_state(&input, None, &[]);
        assert!(
            before.contains_key(&link),
            "the link is a source where it sits: {before:?}"
        );
        assert_eq!(
            before.get(&link),
            before.get(&image),
            "the link carries its target's state: {before:?}"
        );

        // A rebuild reads through the link, so a target rewritten between snapshots is a change.
        fs::write(&image, "png bytes, rewritten a little longer\n")
            .expect("the asset is rewritable");
        assert_ne!(
            source_state(&input, None, &[]),
            before,
            "rewriting the target of a link inside the tree is a change"
        );
    }
}
