//! The preview window: one `tao` event loop wrapped around a single `wry` WebView (`FR-2`).
//!
//! `serve` builds the site into a temporary directory and hands control here. The window opens on
//! `mkslides://localhost/`, and every file it then displays — the index page, a deck page, the
//! embedded reveal.js payload, an image a deck references — arrives through
//! [`crate::preview::protocol::handle`], so the preview opens no listening socket and needs no HTTP
//! server (`FR-2`, `NFR-4`). The process lives exactly as long as the window: closing it removes the
//! temporary site directory and exits `0`, from inside the event loop, because `tao`'s `run` never
//! returns (AAP 0.3.2, 0.9.1).
//!
//! # Hot reload (`FR-12`, `FR-10`)
//!
//! The filesystem watcher lives in `src/watcher.rs` and is armed by `src/preview/mod.rs`; it sends
//! [`CustomEvent::Changed`] through an `EventLoopProxy`, and this loop answers by rebuilding the site
//! on a worker thread and then scripting the page. A successful rebuild calls
//! `window.__mkslidesClear()` and then [`reload_script`]'s payload: `location.reload()` while the
//! page the window is showing survived the rebuild — the URL hash survives a reload, so the current
//! slide is preserved — and the index page when the rebuild deleted the deck being viewed (AAP
//! 0.4.9). A failed rebuild keeps the last good page in place, prints the diagnostic on `stderr` and
//! paints it into the in-window overlay, which the next successful rebuild clears. Which of those
//! payloads a rebuild sends is `scripts_for`'s decision — a function of the outcome and the served
//! tree alone — so the loop itself only sends what it returns, and the choreography is testable
//! without a window (AAP 0.16.1). Neither the
//! watcher thread nor the rebuild worker ever touches the WebView: the watcher sends a user event,
//! and the worker puts its result on the channel this loop owns and then wakes the loop with
//! [`CustomEvent::Rebuilt`], because a `tao` loop with nothing queued does not resume on a deadline.
//!
//! A rebuild is a whole build, configuration included (AAP 0.3.2): the config file is in the watched
//! set because editing it must rebuild the served site, and `rebuild_options` loads it again for
//! every run, so an edit to `slides.theme`, `index.title`, `plugins` or `revealjs` takes effect in
//! the preview, and an edit that stops parsing is reported on the rebuild that reads it rather than
//! on the next restart (`FR-12`, AAP 0.4.9). That re-read is also why the watched set cannot be fixed
//! when the watcher is armed: a configuration that names a custom template or a local asset the
//! startup build never read would have every edit to it filtered out, so each successful rebuild
//! retargets the watcher's tracked set with the paths that build read (`FR-12`).
//!
//! # One rebuild at a time
//!
//! `building` marks a rebuild in flight and `pending` remembers that a change arrived while it ran,
//! so a burst of edits collapses into at most one extra build. Nothing builds on the loop thread: a
//! fifty-deck site would freeze the window for the whole build (`NFR-1`, AAP 0.16.1).
//!
//! # Where `serve` must check for a WebView runtime
//!
//! `tao`'s `EventLoop` is built by `src/preview/mod.rs` through [`build_event_loop`], before this
//! module is entered, and that construction initialises the display backend: on a machine with no
//! windowing system it aborts with `Failed to initialize gtk backend!` instead of returning an
//! error. Two things answer for it, so that `D-16` stays reachable on exactly the machines it
//! exists for: `serve` calls [`ensure_webview_available`] *before* it builds the loop, which
//! refuses a host with no windowing system at all, and [`build_event_loop`] wraps the construction
//! itself, which turns an abort — a `DISPLAY` no server answers, or any other display-backend
//! failure — into the same diagnostic. [`run`] calls [`ensure_webview_available`] again as its
//! first step, which covers the case where the loop was built successfully and the WebView runtime
//! is missing.
//!
//! # Page-driven window title (`AAP 0.9.4`)
//!
//! AAP 0.9.4 makes the window title the displayed page's own `<title>` — the index page's
//! `index.title`, a deck's deck title — driven by the page. `build_webview` registers `wry`'s
//! document-title-changed handler for that, and the handler applies every title the page reports to
//! the window through `tao`'s `Window::set_title`; `WINDOW_TITLE` is only what the window shows
//! until the first page has reported one.
//!
//! The window is held in an [`Rc`] because that handler is `'static` while `tao`'s `Window` is not
//! `Clone`: the one window this thread owns needs an owned handle that outlives the call which built
//! it. `Rc` rather than `Arc` because the handler never leaves the loop's thread, and neither does
//! the window. That is what makes `set_title` safe to reach from inside a page event: `wry` runs the
//! handler on the thread that owns the window on every platform — webkitgtk's `title` notify signal,
//! WebView2's `DocumentTitleChanged` event and WKWebView's title KVO all fire on the main thread,
//! which is the thread `tao`'s loop runs on — and on Linux `set_title` queues a window request for
//! that same loop instead of driving GTK re-entrantly. A page that carries no `<title>` reports the
//! empty string, which the handler ignores, so the window keeps the title it already had.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop, EventLoopBuilder, EventLoopProxy};
// Linux packs the WebView into the window's own GTK box, which is the construction `wry` documents
// for Wayland as well as X11 (AAP 0.3.3, 0.6.1). Both traits exist on Unix only, so both imports
// are gated exactly as their use is.
#[cfg(target_os = "linux")]
use tao::platform::unix::WindowExtUnix;
use tao::window::{Window, WindowBuilder};
use tempfile::TempDir;
#[cfg(target_os = "linux")]
use wry::WebViewBuilderExtUnix;
use wry::{WebView, WebViewBuilder};

use crate::builder::index::encode_path;
use crate::builder::{build_site, BuildOptions, BuildOutcome};
use crate::config::{load, report_unknown_keys};
use crate::error::{escaped, report_error, Diagnostics, MkslidesError, Warning};
use crate::preview::protocol;
use crate::watcher::{TrackedSet, WatchHandle};

/// The title the window opens with, until the displayed page has reported its own (`AAP 0.9.4`).
///
/// An initial title only, not the window's title for the run: [`build_webview`] registers `wry`'s
/// document-title-changed handler, and from the first page's `<title>` onward the title follows the
/// page. See the module header.
const WINDOW_TITLE: &str = "mkslides";

/// Initial window width in logical pixels.
const WINDOW_WIDTH: f64 = 1024.0;

/// Initial window height in logical pixels.
const WINDOW_HEIGHT: f64 = 768.0;

/// Scheme the WebView serves the built site on (`FR-2`, `FR-11`).
const PROTOCOL_SCHEME: &str = "mkslides";

/// The URL the window opens on; `/` is the site's `index.html` (AAP 0.9.3).
const ENTRY_URL: &str = "mkslides://localhost/";

/// The host Windows spells the site's own URL with (AAP 0.9.3).
///
/// `wry` rewrites `mkslides://localhost/…` to `http://mkslides.localhost/…` on WebView2, where the
/// custom scheme is registered under an `http` URL, so a navigation policy has to accept both
/// spellings to serve one rule on all three platforms (`NFR-5`).
const WINDOWS_PROTOCOL_HOST: &str = "mkslides.localhost";

/// Clears the in-window error overlay; defined by `templates/live.js` (`FR-10`).
const CLEAR_SCRIPT: &str = "window.__mkslidesClear()";

/// Reloads the page. The URL hash survives, so the current slide is preserved (`FR-12`).
const RELOAD_SCRIPT: &str = "location.reload()";

/// How long the loop asks to wait before looking at the rebuild channel again (`NFR-2`).
///
/// A backstop, not the delivery mechanism: the pinned `tao` Linux backend does not honour this
/// deadline (see [`CustomEvent::Rebuilt`]), so a finished rebuild reaches the page because the worker
/// wakes the loop, not because this interval elapsed.
const SETTLE_INTERVAL: Duration = Duration::from_millis(50);

/// Debug-build switch that makes `serve` report `D-16` instead of opening a window.
#[cfg(debug_assertions)]
const NO_WEBVIEW_ENV: &str = "MKSLIDES_NO_WEBVIEW";

/// Debug-build switch that closes the window after the given number of milliseconds.
#[cfg(debug_assertions)]
const CLOSE_AFTER_ENV: &str = "MKSLIDES_CLOSE_AFTER_MS";

/// The two environment variables a Linux display server is named by.
///
/// GTK — and therefore `tao`'s loop construction — needs one of them to point at a running server.
#[cfg(target_os = "linux")]
const DISPLAY_ENV: &str = "DISPLAY";

/// The Wayland half of [`DISPLAY_ENV`]: a Wayland session may set this and no `DISPLAY` at all.
#[cfg(target_os = "linux")]
const WAYLAND_DISPLAY_ENV: &str = "WAYLAND_DISPLAY";

/// `D-16` detail for a Linux host with no windowing system configured (`NFR-8`).
///
/// It names the two variables the user has to set or to fix, which is what NFR-8 asks of every
/// diagnostic; it says nothing about the libraries, because those are what the guidance line
/// covers.
#[cfg(target_os = "linux")]
const NO_DISPLAY_DETAIL: &str = "no display server: neither DISPLAY nor WAYLAND_DISPLAY is set";

/// `D-16` detail for a display backend that aborts while the loop is built (`NFR-8`).
///
/// A fixed sentence rather than the caught panic's payload: `tao`'s message carries cargo-registry
/// paths and a `BoolError` debug dump, none of which names anything the user can change, and NFR-8
/// requires the opposite.
const DISPLAY_BACKEND_DETAIL: &str = "the display backend could not be initialised";

/// Platform guidance line for `D-16` on Linux (AAP 0.6.1).
#[cfg(target_os = "linux")]
const PLATFORM_GUIDANCE: &str = crate::error::WEBVIEW_GUIDANCE_LINUX;

/// Platform guidance line for `D-16` on macOS (AAP 0.6.1).
#[cfg(target_os = "macos")]
const PLATFORM_GUIDANCE: &str = crate::error::WEBVIEW_GUIDANCE_MACOS;

/// Platform guidance line for `D-16` on Windows (AAP 0.6.1).
#[cfg(target_os = "windows")]
const PLATFORM_GUIDANCE: &str = crate::error::WEBVIEW_GUIDANCE_WINDOWS;

/// Platform guidance line for `D-16` on a platform NFR-5 does not name.
///
/// `wry` serves such a target through its WebKitGTK backend, so the Linux package guidance is the
/// sentence that helps there; naming it here keeps the crate buildable off the three supported
/// platforms instead of failing on a missing constant.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
const PLATFORM_GUIDANCE: &str = crate::error::WEBVIEW_GUIDANCE_LINUX;

/// The messages the `tao` event loop accepts from other threads (AAP 0.9.2).
///
/// Rebuild *results* deliberately do not travel this way: they come back on the channel the loop
/// owns, because a user event carrying a build's outcome would be indistinguishable from "a source
/// changed" and would make every build start the next one. [`CustomEvent::Rebuilt`] therefore carries
/// nothing; it only wakes a loop whose wait no other thread can end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomEvent {
    /// A tracked source changed, as reported by `src/watcher.rs` through an `EventLoopProxy`
    /// (`FR-12`). This is the only message the watcher thread ever sends.
    Changed,

    /// A rebuild's result is on the result channel; look at it (`FR-12`).
    ///
    /// Sent by the rebuild worker immediately after it puts its result on the channel, and carrying
    /// nothing: the loop reads the result from the channel it already owns, so this event cannot be
    /// mistaken for a source change. It exists because a finished rebuild must wake the loop itself.
    /// `tao` 0.34.8's Linux backend blocks in `gtk::main_iteration_do(true)` when no event is queued
    /// and does not honour a `ControlFlow::WaitUntil` deadline, so without this event a successful
    /// rebuild's reload, and a failed one's overlay, wait for unrelated user input instead of
    /// reaching the page as `FR-12` requires.
    Rebuilt,

    /// Close the window now, exactly as the user closing it does.
    ///
    /// Delivered only by the debug-build `MKSLIDES_CLOSE_AFTER_MS` hook; nothing else sends it.
    Close,
}

/// Everything [`run`] needs to own the preview window (AAP 0.9.1).
///
/// `src/preview/mod.rs` builds the event loop, because the watcher must be armed with a proxy that
/// only exists once the loop has been built, while the loop itself cannot start until the site and
/// the watcher are ready. It builds the initial site, creates the temporary directory and passes
/// both here, along with the four inputs every rebuild reuses, the armed watcher itself and the
/// route to its tracked set. The configuration is not among them: `rebuild_options` re-reads the
/// config file on every rebuild, so what travels here is the `-f` argument that selects it, not the
/// values read from it (`FR-12`).
#[derive(Debug)]
pub struct WindowConfig {
    /// The typed loop, already built so an `EventLoopProxy` could be handed to the watcher.
    pub event_loop: EventLoop<CustomEvent>,

    /// The served root: the temporary directory the site was built into.
    pub site_dir: PathBuf,

    /// That directory's owner. Removed in the teardown path, because the loop exits the process and
    /// no destructor would otherwise run.
    pub temp_dir: TempDir,

    /// The deck source `PATH`, read by every rebuild (`FR-12`).
    pub input: PathBuf,

    /// The `-f/--config-file` value **as the user gave it**, and `None` when the run used the
    /// default; every rebuild re-resolves it (`FR-12`).
    ///
    /// The provenance is the diagnostic, which is why the resolved path is not what travels here: a
    /// `-f` target that has gone is `D-2` — `-f` names a file that does not exist — while an absent
    /// default `mkslides.yml` is explicitly not that case and leaves the rebuild on the built-in
    /// defaults, silently (AAP 0.4.7 `D-2`, AAP 0.4.9).
    ///
    /// One consequence for the user: a default `mkslides.yml` *created* while the preview runs is
    /// picked up by the next rebuild, because `None` is re-resolved then — its creation alone
    /// triggers no rebuild, since a file that was absent at startup is in no watch set.
    pub config_file: Option<PathBuf>,

    /// `--strict`, applied to every rebuild as well as to the initial build (`FR-13`).
    pub strict: bool,

    /// Whether rebuilds emit the live client (`FR-10`); false under `--no-reload`.
    pub live: bool,

    /// The route to the running watcher's tracked set, `None` when no watcher runs (`FR-12`).
    ///
    /// `None` covers the two ways a preview runs without hot reload: `--no-reload`, which arms no
    /// watcher, and `D-17`, where the watcher could not start and the window still opens. When it is
    /// `Some`, each successful rebuild retargets the watcher with the paths that build reported, so a
    /// custom template or a referenced local asset the configuration names only after startup is
    /// watched from the rebuild that reads it instead of never (`FR-12`).
    pub tracked: Option<TrackedSet>,

    /// The running watcher itself, `None` in the same two cases as [`WindowConfig::tracked`] (`FR-12`).
    ///
    /// It travels here for the teardown and for nothing else. This window is what ends the process,
    /// so it is the only frame whose teardown can stop the watcher: dropping the handle stops the
    /// debouncer and joins both threads the watcher owns, so no callback can run once the WebView is
    /// gone and while the served tree is being removed (`AAP 0.9.1`).
    pub watcher: Option<WatchHandle>,
}

/// Owns the preview window until the user closes it (`FR-2`).
///
/// The site is already built and the watcher, when there is one, is already armed: this function
/// constructs the window and the WebView, then blocks in `tao`'s event loop until a close event
/// removes the temporary site directory and terminates the process with code `0`.
///
/// # Errors
///
/// Returns [`MkslidesError::NoWebviewRuntime`] (`D-16`) when the windowing system or the WebView
/// runtime is unavailable, and — in a debug build only — when the `MKSLIDES_NO_WEBVIEW` test hook
/// asks for that failure. Once the loop starts there is no error path left: a failed rebuild is a
/// diagnostic on `stderr` plus an overlay in the page, never an exit (`FR-12`).
///
/// The typed error stands to AAP 0.9.1's key item `fn run(cfg: WindowConfig) -> Result<()>` exactly
/// as [`crate::preview::serve`]'s does to its own — the column elides the error type on every row —
/// so the reason and the `?`-lifted equivalence stated there apply unchanged.
pub fn run(cfg: WindowConfig) -> Result<(), MkslidesError> {
    // D-16 first, before anything touches the display: this is the hook that makes the "no WebView
    // runtime" row reachable on a machine that has a runtime, and it keeps a headless run from
    // waiting for a window it will never get.
    ensure_webview_available()?;

    let WindowConfig {
        event_loop,
        site_dir,
        temp_dir,
        input,
        config_file,
        strict,
        live,
        tracked,
        watcher,
    } = cfg;

    // The window must outlive the WebView, and both may only be touched from this thread. Neither
    // is dropped on the way out — the loop below ends the process rather than returning — so the
    // teardown path does that explicitly.
    let window = Rc::new(build_window(&event_loop)?);
    let webview = build_webview(&window, &site_dir)?;

    #[cfg(debug_assertions)]
    spawn_auto_close(&event_loop);

    // The route a rebuild worker uses to wake the loop once its result is on the channel: the only
    // cross-thread way into a waiting `tao` loop, and the one `spawn_auto_close` above already uses.
    // It is created here because `run` hands the loop to `tao` and cannot reach its proxy afterwards.
    let proxy = event_loop.create_proxy();

    let (results_tx, results_rx) = mpsc::channel();
    let mut shell = Shell {
        webview: Some(webview),
        proxy,
        results_tx,
        results_rx,
        site_dir,
        temp_dir: Some(temp_dir),
        input,
        config_file,
        strict,
        live,
        tracked,
        watcher,
        building: false,
        pending: false,
        worker: None,
    };

    // `EventLoop::run` returns `!`, which is what satisfies this function's `Result`: the process
    // leaves from inside the loop with the exit code the close path set.
    event_loop.run(move |event, _window_target, control_flow| {
        // Finished rebuilds arrive on the channel rather than as user events, so they are drained at
        // the top of every iteration — including the one `CustomEvent::Rebuilt` below wakes the loop
        // for, and any the flow control schedules.
        shell.drain();

        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => shell.teardown(control_flow),
            Event::UserEvent(CustomEvent::Changed) => shell.changed(),
            // The drain above has normally applied this result already, which makes this one a
            // no-op: it only acts on results still on the channel. Keeping it states the intent
            // here rather than leaving it to the iteration's first statement.
            Event::UserEvent(CustomEvent::Rebuilt) => shell.drain(),
            Event::UserEvent(CustomEvent::Close) => shell.teardown(control_flow),
            _ => {}
        }

        shell.settle(control_flow);
    })
}

/// Reports whether a WebView can be opened here (`D-16`), without opening one.
///
/// `src/preview/mod.rs` calls this before it builds the `tao` event loop, because that construction
/// is itself a display-backend initialisation: on a machine with no windowing system it fails
/// before [`run`] is reached. Calling it there keeps the `D-16` diagnostic reachable wherever the
/// failure happens.
///
/// Two probes make up the answer, and neither weakens the other:
///
/// * In a debug build only, `MKSLIDES_NO_WEBVIEW` reports the diagnostic on a machine that *does*
///   have a runtime. That switch is compiled in only when `debug_assertions` is on, so no shipped
///   binary carries a way to skip the window (AAP 0.9.1).
/// * In every build, on Linux, a host with no display server is refused: when neither `DISPLAY` nor
///   `WAYLAND_DISPLAY` names one, `tao` would abort with `Failed to initialize gtk backend!` inside
///   the loop construction, which ends the process with a panic at exit `101` and a backtrace
///   naming cargo-registry paths instead of this diagnostic at exit `1` (NFR-8, AAP 0.4.7). A
///   display that is set but unreachable passes this probe and is caught by [`build_event_loop`].
///
/// # Errors
///
/// Returns [`MkslidesError::NoWebviewRuntime`] in a debug build when `MKSLIDES_NO_WEBVIEW` is set,
/// and in every build on Linux when no display server is configured.
pub fn ensure_webview_available() -> Result<(), MkslidesError> {
    #[cfg(debug_assertions)]
    if std::env::var_os(NO_WEBVIEW_ENV).is_some() {
        return Err(no_webview_runtime(format!(
            "{NO_WEBVIEW_ENV} is set, so the preview window was not opened"
        )));
    }

    #[cfg(target_os = "linux")]
    if display_is_missing(
        std::env::var_os(DISPLAY_ENV).as_deref(),
        std::env::var_os(WAYLAND_DISPLAY_ENV).as_deref(),
    ) {
        return Err(no_webview_runtime(NO_DISPLAY_DETAIL));
    }

    Ok(())
}

/// Whether neither `DISPLAY` nor `WAYLAND_DISPLAY` names a display server (`D-16`).
///
/// A pure function of the two values so the decision is testable on a host that has a display,
/// without any test mutating the process environment. A variable that is set but empty counts as
/// unset, which is what GTK itself concludes: it fails to open a display named by an empty string.
#[cfg(target_os = "linux")]
fn display_is_missing(
    display: Option<&std::ffi::OsStr>,
    wayland: Option<&std::ffi::OsStr>,
) -> bool {
    let absent = |value: Option<&std::ffi::OsStr>| value.is_none_or(std::ffi::OsStr::is_empty);

    absent(display) && absent(wayland)
}

/// Builds the `tao` event loop, reporting a display-backend abort as `D-16` (`FR-2`).
///
/// `src/preview/mod.rs` needs the loop before it can create the `EventLoopProxy` the watcher sends
/// through, and building it initialises the display backend. `tao` 0.34 cannot report that failure:
/// its constructor ends in `.expect("Failed to initialize gtk backend!")`, so a `DISPLAY` that no
/// server answers — or any other reason GTK cannot start — would panic the process at exit `101`
/// with a backtrace naming cargo-registry paths, which `NFR-8` forbids and which `D-16` exists to
/// replace. This is `D-16`'s second reach: the abort is caught and reported as
/// [`MkslidesError::NoWebviewRuntime`] at exit `1`, with the platform guidance line appended.
///
/// The panic hook is silenced for exactly the duration of that one call and restored on both
/// outcomes, so the failure reaches the terminal as one diagnostic instead of as a panic, and no
/// later panic is muted. Nothing else runs on another thread at this point — `serve` builds the
/// loop before it starts the watcher or any rebuild worker — so silencing the hook here cannot hide
/// a panic raised anywhere but here.
///
/// # Errors
///
/// Returns [`MkslidesError::NoWebviewRuntime`] when the display backend cannot be initialised.
pub fn build_event_loop() -> Result<EventLoop<CustomEvent>, MkslidesError> {
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        EventLoopBuilder::<CustomEvent>::with_user_event().build()
    }));
    std::panic::set_hook(hook);

    event_loop_or_d16(built)
}

/// Turns the outcome of the wrapped loop construction into `D-16` (`FR-2`).
///
/// The `Err` half is the one a display-less host takes: whatever `tao` panicked with is replaced by
/// [`DISPLAY_BACKEND_DETAIL`] and the platform guidance line, so the user reads a component to fix
/// rather than a backtrace (`NFR-8`). Generic over the constructed value so the conversion can be
/// asserted without a display, by handing it the `Err` half of a caught panic.
fn event_loop_or_d16<T>(built: std::thread::Result<T>) -> Result<T, MkslidesError> {
    built.map_err(|_| no_webview_runtime(DISPLAY_BACKEND_DETAIL))
}

/// Builds the one diagnostic this module raises (`D-16`).
///
/// The per-platform guidance sentence AAP 0.6.1 fixes lives in `src/error.rs`; this function only
/// picks which of the three applies. It does not add an `error: ` prefix either — the process
/// boundary prints that, so a diagnostic can never end up with two.
fn no_webview_runtime(detail: impl Into<String>) -> MkslidesError {
    MkslidesError::NoWebviewRuntime {
        detail: detail.into(),
        guidance: PLATFORM_GUIDANCE,
    }
}

/// Creates the native window the WebView renders into.
///
/// The title it carries away is [`WINDOW_TITLE`], which is only the title the window shows until a
/// page reports its own: [`build_webview`]'s document-title-changed handler makes the title a
/// function of the displayed page from then on (`AAP 0.9.4`). A failure here is `D-16` like any
/// other: to the user the windowing system is part of "the WebView runtime", and the guidance line
/// names what to install.
fn build_window(event_loop: &EventLoop<CustomEvent>) -> Result<Window, MkslidesError> {
    WindowBuilder::new()
        .with_title(WINDOW_TITLE)
        .with_inner_size(LogicalSize::new(WINDOW_WIDTH, WINDOW_HEIGHT))
        .build(event_loop)
        .map_err(|error| no_webview_runtime(error.to_string()))
}

/// Whether the window may follow a navigation to `target` (`NFR-4`, AAP 0.3.2, 0.9.3).
///
/// A deck's Markdown can carry any link, and following one would replace the page the custom
/// protocol served with a document it never produced: `file:` reaches the build user's filesystem,
/// `http(s):` the network, and either loads inside the one WebView that holds the `mkslides`
/// protocol. The window would then show content whose requests the confined surface of
/// [`crate::preview::protocol::handle`] no longer describes, so the policy accepts the site's own
/// spellings and refuses everything else:
///
/// * any `mkslides:` target, because every request on that scheme is served by the protocol handler,
///   which confines it to the site root;
/// * an `http`/`https` target naming [`WINDOWS_PROTOCOL_HOST`] on its default port, which is how the
///   same requests arrive on Windows (AAP 0.9.3, `NFR-5`). That spelling is accepted there alone:
///   WebView2 is the one backend that rewrites the custom scheme, while WebKitGTK and WKWebView
///   always present the site as a `mkslides:` URL, so on those platforms an `http`/`https` target
///   naming that host could only reach whatever answers on the loopback interface rather than this
///   crate's handler, which is the confinement the policy exists to keep (`NFR-4`, AAP 0.3.2,
///   0.9.3, `NFR-5`).
///
/// A target that does not parse as a URL is refused as well: nothing says what it would load, so it
/// cannot be shown to stay inside the site. `wry` asks this for every top-level navigation the page
/// starts, and a refusal leaves the document it started from in place, so a link on a slide cannot
/// take the window off the preview AAP 0.9.4 describes.
pub fn allows_navigation(target: &str) -> bool {
    let Ok(uri) = wry::http::Uri::try_from(target) else {
        return false;
    };
    let Some(scheme) = uri.scheme_str() else {
        return false;
    };

    if scheme.eq_ignore_ascii_case(PROTOCOL_SCHEME) {
        return true;
    }

    // Only WebView2 hands the window the site's URL in an `http(s)` spelling; on the other two
    // backends the site is always a `mkslides:` URL, so accepting this spelling there could only
    // reach a socket the crate never opened.
    if !cfg!(target_os = "windows") {
        return false;
    }

    // Only the Windows spelling of the site's own URL, and only without a port: with any other
    // authority the request would leave the custom protocol for a socket nothing here opened.
    let windows_spelling =
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
    windows_spelling
        && uri.port_u16().is_none()
        && uri
            .host()
            .is_some_and(|host| host.eq_ignore_ascii_case(WINDOWS_PROTOCOL_HOST))
}

/// Creates the WebView that serves the built site over the `mkslides` scheme (`FR-2`, `FR-11`).
///
/// The protocol handler captures the site root by value, so it is `'static` and captures nothing
/// else. The entry URL is passed as a string because `wry` 0.53.5 re-exports no URL type, and
/// because the handler reads only the request path, Windows' rewrite of that URL to
/// `http://mkslides.localhost/…` needs no second code path (AAP 0.9.3, `NFR-4`).
///
/// [`allows_navigation`] is registered below as the navigation policy, so the window stays on the
/// surface this handler serves: a link in a deck can name any URL, and one the protocol would not
/// answer must not load at all (AAP 0.3.2, 0.9.4).
///
/// On Linux the WebView is created inside the window's own GTK box instead of through the generic
/// `build(&window)`, which `wry` documents as X11-only; going through the box is what makes Wayland
/// and X11 both work (AAP 0.3.3, 0.6.1). `tao` adds that box to every window it builds, so the
/// fallback to the window itself is reached only if that default were ever turned off.
///
/// The document-title-changed handler registered below is what gives the window the displayed
/// page's own `<title>` (`AAP 0.9.4`). It owns a second handle to the window — an [`Rc`] clone of
/// the caller's — because `wry` keeps the handler for the WebView's whole life, which outlives the
/// borrow this function takes, while `tao`'s `Window` is not `Clone`. It never crosses a thread:
/// `wry` raises that handler on the thread that owns the window, the thread `tao`'s loop runs on,
/// which is therefore the thread `Window::set_title` is reached from.
fn build_webview(window: &Rc<Window>, site_dir: &Path) -> Result<WebView, MkslidesError> {
    let root = site_dir.to_path_buf();
    let title_window = Rc::clone(window);

    let builder = WebViewBuilder::new()
        .with_custom_protocol(PROTOCOL_SCHEME.to_owned(), move |_webview_id, request| {
            protocol::handle(root.as_path(), request)
        })
        // `wry` hands the policy an owned URL, so the borrowing rule is called through a closure.
        .with_navigation_handler(|target: String| allows_navigation(&target))
        .with_url(ENTRY_URL)
        .with_document_title_changed_handler(move |title: String| {
            // A page that carries no `<title>` reports the empty string; the window then keeps the
            // title it already had instead of going blank (`AAP 0.9.4`).
            if !title.trim().is_empty() {
                title_window.set_title(&title);
            }
        });

    // One builder, two platform tails: only the container the WebView is packed into differs.
    #[cfg(target_os = "linux")]
    let built = match window.default_vbox() {
        Some(container) => builder.build_gtk(container),
        None => builder.build_gtk(window.gtk_window()),
    };
    #[cfg(not(target_os = "linux"))]
    let built = builder.build(window);

    built.map_err(|error| no_webview_runtime(error.to_string()))
}

/// Builds the `evaluate_script` payload that paints `message` into the in-window overlay.
///
/// The message reaches the page as a `serde_json` string literal and never as interpolated
/// JavaScript, so a path, a YAML detail or a template error containing a quote, a backslash or a
/// newline cannot terminate the literal or inject a statement (AAP 0.9.3, 0.16.2). `None` means the
/// message could not be encoded at all; the caller then prints only.
fn overlay_script(message: &str) -> Option<String> {
    let literal = serde_json::to_string(message).ok()?;
    Some(format!("window.__mkslidesError({literal})"))
}

/// Builds the `evaluate_script` payload a successful rebuild sends (`FR-12`, AAP 0.4.9, 0.9.3).
///
/// A rebuild can delete the page the window is showing. Reloading that URL afterwards asks the
/// custom protocol for a file the rebuilt site no longer has, and the window would then display the
/// protocol's `404 Not Found` body instead of the index page AAP 0.4.9 requires when the current
/// deck is gone. So the payload asks the page which pages the rebuild produced and acts on the
/// answer:
///
/// * the page the window is on is one of them — `location.reload()`, exactly, because the URL hash
///   survives a reload and with it the current slide (`FR-12`, AAP 0.9.3);
/// * anything else — `location.href = "/"`, the site's `index.html` (AAP 0.9.3), so a deleted deck
///   lands the reader on the listing rather than on a 404 body.
///
/// The list is the site tree's `*.html` files as they are *now*: `html_page_urls` walks `site_dir`
/// on every call, so it describes the site the rebuild just wrote rather than the one the window
/// opened on. Each file becomes the site-root-absolute URL path the browser reports in
/// `location.pathname` — `/a.html`, `/sub/c.html` — with every segment percent-encoded by
/// [`encode_path`], the encoder the index hrefs use, so a deck named `deck one.md` matches the
/// browser's `/deck%20one.html`. `index.html` is in the list because every build writes it, and a
/// path ending in `/` is normalised to it inside the payload, so the index page itself still reloads
/// in place instead of navigating.
///
/// The list reaches the page as a `serde_json` array literal, so no part of a file name is ever
/// interpolated as JavaScript (AAP 0.9.3's argument-encoding rule).
///
/// A walk that cannot read the tree falls back to `RELOAD_SCRIPT`, the plain reload this module
/// sent before the page list existed: a walk that failed knows nothing about which pages the rebuild
/// produced, and a payload that navigated every page to the index on that evidence would break the
/// case that works.
pub fn reload_script(site_dir: &Path) -> String {
    let Ok(pages) = html_page_urls(site_dir) else {
        return RELOAD_SCRIPT.to_owned();
    };
    let Ok(list) = serde_json::to_string(&pages) else {
        return RELOAD_SCRIPT.to_owned();
    };

    // The reload and the navigation, as one statement sequence: the page being shown is the current
    // path, with a path ending in `/` standing for the `index.html` the protocol maps it to.
    format!(
        "(() => {{ \
         var p = location.pathname; \
         if (p.charAt(p.length - 1) === \"/\") {{ p += \"index.html\"; }} \
         if ({list}.indexOf(p) >= 0) {{ {RELOAD_SCRIPT}; }} else {{ location.href = \"/\"; }} \
         }})()"
    )
}

/// The `evaluate_script` payloads one finished rebuild sends to the page, in the order it sends them
/// (`FR-12`, AAP 0.4.9, 0.9.3).
///
/// This is the loop's whole decision about the window, written as a function of the rebuild outcome
/// and the served tree and nothing else. A successful rebuild clears the overlay and then reloads the
/// page: [`CLEAR_SCRIPT`] first, so the overlay the previous failure painted is gone before the page
/// that replaces it arrives, and [`reload_script`]'s payload second, because only a build that has
/// already written the site can say which pages it holds — the page the window is showing is reloaded
/// in place while the rebuild kept it, and a page the rebuild deleted lands on the index instead of
/// the protocol's `404` body (AAP 0.4.9). A failed rebuild sends [`overlay_script`]'s single call and
/// nothing else: the last good page stays in place underneath the overlay, so there is nothing to
/// reload, and a `location.reload()` after a build that wrote nothing would throw that page away
/// (`FR-12`, AAP 0.4.9). A diagnostic that cannot be encoded as a JSON literal yields no script at
/// all — an empty answer rather than a half-built call — and the terminal line the caller has already
/// printed is then the only report, which is the fallback the inline version had (AAP 0.9.3's
/// argument-encoding rule).
///
/// The outcome's variant is the only thing the choice depends on: every success gets exactly the
/// clear-and-reload pair, whatever the rebuild before it did, and every failure gets exactly the
/// overlay call. That is what lets "the next successful rebuild clears the overlay" need no state of
/// its own — the clear is unconditional on success rather than conditional on a failure having
/// happened — and it is why the decision lives here instead of inside [`Shell::apply`]: a choice that
/// reads nothing but its arguments can be tested without a window (AAP 0.16.1), and the loop is left
/// with the sending alone.
fn scripts_for(result: &RebuildResult, site_dir: &Path) -> Vec<String> {
    match result {
        Ok(_) => vec![CLEAR_SCRIPT.to_owned(), reload_script(site_dir)],
        // `None` is a message no JSON literal can carry, so there is nothing to evaluate; the caller
        // has already printed it.
        Err(message) => overlay_script(message).into_iter().collect(),
    }
}

/// The site-root-absolute URL path of every page in `site_dir`, sorted, or the walk's failure.
///
/// One recursive `std::fs` walk that never follows a symlink — a directory entry is judged by its own
/// file type, so a linked directory is neither entered nor mistaken for a page — and a name that is
/// not valid UTF-8 is skipped, because no URL spelling of it could match `location.pathname`.
fn html_page_urls(site_dir: &Path) -> io::Result<Vec<String>> {
    let mut urls = Vec::new();
    collect_page_urls(site_dir, &mut Vec::new(), &mut urls)?;
    urls.sort();
    Ok(urls)
}

/// Collects `html_page_urls`'s entries, carrying the directory `prefix` down the recursion.
fn collect_page_urls(
    dir: &Path,
    prefix: &mut Vec<String>,
    urls: &mut Vec<String>,
) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };

        if file_type.is_dir() {
            prefix.push(name.to_owned());
            let collected = collect_page_urls(&entry.path(), prefix, urls);
            // The prefix is this directory's own bookkeeping, so it is unwound before the failure of
            // the walk inside it travels on.
            prefix.pop();
            collected?;
        } else if file_type.is_file() && is_html(name) {
            let mut relative = prefix.join("/");
            if !relative.is_empty() {
                relative.push('/');
            }
            relative.push_str(name);
            urls.push(format!("/{}", encode_path(&relative)));
        }
    }

    Ok(())
}

/// Whether `name` carries an `html` extension, compared case-insensitively.
///
/// Case-insensitive for the reason deck discovery is: a page written as `DECK.HTML` is a page the
/// window can be showing, and leaving it out of the list would navigate a surviving page to the
/// index.
fn is_html(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| extension.eq_ignore_ascii_case("html"))
}

/// The build options one rebuild runs with, the configuration re-read from disk (`FR-12`).
///
/// A rebuild is a build of the same command, and a build reads its sources **and its config** from
/// disk (AAP 0.3.2), so the config file is loaded again rather than the startup values being reused:
/// an edit to `slides.theme`, `index.title`, `plugins` or `revealjs` then takes effect in the
/// preview, and an edit that no longer loads fails the rebuild the way a broken deck does — the last
/// good site stays on screen and the diagnostic is reported (AAP 0.4.9).
///
/// `config_file` is the `-f` argument **as the user gave it**, and `None` when the run used the
/// default: the load re-resolves it, which is what keeps the two cases apart. A `-f` target that has
/// gone is `D-2` — `-f` names a file that does not exist — while an absent default `mkslides.yml` is
/// explicitly not that case: the load resolves the default itself and the built-in defaults apply,
/// silently (AAP 0.4.7 `D-2`, AAP 0.4.9). Passing the path the startup load *resolved* instead would
/// turn every rebuild of a default-configured site into `D-2` the moment the user deletes
/// `mkslides.yml`.
///
/// Everything the load produces belongs to the build: the typed [`crate::config::Config`], the
/// directory its relative template and favicon paths resolve against, and the keys the document sets
/// that the contract does not define, which are reported here through [`report_unknown_keys`] so
/// `D-5` is raised afresh on every rebuild that carries one (`FR-3`). Both of those name the file
/// that was actually read rather than the argument that selected it, so `D-5` names a document the
/// user has and the next build's watch set lists that same document (`FR-12`, AAP 0.4.7 `D-5`).
///
/// # Errors
///
/// Returns the reload's diagnostic: `D-2` when an `-f` target has gone, `D-3` when the file it
/// resolved no longer parses or holds a key of the wrong type, `D-7` for a plugin outside the
/// allowlist, and [`MkslidesError::EscalatedWarning`] when `--strict` turns one of its unknown keys
/// into an error (`D-5`, AAP 0.4.8).
fn rebuild_options(
    config_file: Option<&Path>,
    input: &Path,
    site_dir: &Path,
    live: bool,
    diagnostics: &mut Diagnostics,
) -> Result<BuildOptions, MkslidesError> {
    let (config, config_dir) = load(config_file)?;

    // The file the load read, not the argument that selected it: with the default provenance there
    // is no argument at all, and neither `D-5` nor a watch set can name a file it did not read.
    let source_file = config.source_file().map(Path::to_path_buf);
    report_unknown_keys(diagnostics, &config, source_file.as_deref())?;

    Ok(BuildOptions {
        input: input.to_path_buf(),
        site_dir: site_dir.to_path_buf(),
        config,
        config_file: source_file,
        config_dir,
        live,
    })
}

/// The outcome of one rebuild: `build_site`'s `Result` with the error flattened to its user-facing
/// text, so it can travel from the worker thread to the loop without moving the typed error.
type RebuildResult = Result<BuildOutcome, String>;

/// The failure a rebuild owes the loop when its worker ended without reporting one (`FR-12`).
///
/// It is worded as a failed rebuild, not as a crash, because that is how the loop treats it: the
/// one sentence is printed on `stderr` and painted into the overlay, and the next successful
/// rebuild clears both (AAP 0.4.9). The panic payload is carried after it when there is one — the
/// hook has already printed where the panic happened, and the payload is what says what happened.
fn rebuild_stopped(panic: Option<Box<dyn std::any::Any + Send>>) -> String {
    let detail = panic.as_deref().and_then(|payload| {
        payload
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| payload.downcast_ref::<&str>().copied())
    });

    format!(
        "the rebuild stopped unexpectedly: {}",
        detail.unwrap_or("the worker thread ended without reporting a result")
    )
}

/// The rebuild results the loop can act on this iteration, including the one a dead worker owes
/// (`FR-12`, AAP 0.4.9).
///
/// Every result already on the channel comes first, in the order the workers sent them.
/// `Disconnected` is read exactly like `Empty`, and deliberately not as "a rebuild finished": the
/// `Shell` that calls this holds the sending half for the whole life of the loop, so the channel
/// cannot be disconnected while it runs, and a `try_recv` that ever said so would still mean
/// nothing is waiting to be read.
///
/// When the channel held nothing, a rebuild is in flight, and that rebuild's worker has ended
/// anyway, the handle is taken and joined — which returns at once, because the thread is already
/// over — and the channel is then read once more, because a result the worker sent just before it
/// ended is guaranteed to be there once its thread has been joined. Only a worker whose second read
/// is empty owes nothing, and that silence becomes the one failure this rebuild owes. Without the
/// fallback, `building` would stay set for the life of the process: every later
/// [`CustomEvent::Changed`] would only set `pending`, no rebuild would ever run again, and the loop
/// would keep asking to wake for a result that is never coming — hot reload dead, and nothing said
/// about it (`FR-12`, AAP 0.4.9).
fn take_outcomes(
    results: &Receiver<RebuildResult>,
    worker: &mut Option<JoinHandle<()>>,
    building: bool,
) -> Vec<RebuildResult> {
    let mut outcomes = Vec::new();

    // `Err` ends the drain whichever half it is: `Empty` is "nothing more yet", and `Disconnected`
    // means exactly the same here, because the `Shell` that calls this holds the sending half for as
    // long as the loop runs — reading it as "a rebuild finished" would invent a result nobody sent.
    while let Ok(result) = results.try_recv() {
        outcomes.push(result);
    }

    if outcomes.is_empty() && building && worker.as_ref().is_some_and(JoinHandle::is_finished) {
        // Joining a thread `is_finished` has already reported over returns immediately; its `Err`
        // half is the payload the worker panicked with, and `None` is a thread that ended without
        // panicking.
        let panic = worker.take().and_then(|handle| handle.join().err());
        // A result the worker sent between the drain above and the join is on the channel now and
        // was not read yet, so the channel is read again before its silence is believed: the
        // rebuild that reported is applied, and only a worker that reported nothing becomes the
        // failure this rebuild owes.
        while let Ok(result) = results.try_recv() {
            outcomes.push(result);
        }
        if outcomes.is_empty() {
            outcomes.push(Err(rebuild_stopped(panic)));
        }
    }

    outcomes
}

/// Everything the event loop carries from one iteration to the next.
///
/// One instance lives for the whole loop, owned by the closure [`run`] hands to `tao`. The WebView,
/// the running watcher and the temporary site directory sit in `Option`s so the teardown path can
/// take them and drop them in the order the platform requires: the WebView first, then the watcher,
/// then the site tree whose changes the watcher reported. The `TempDir` is `Some` from construction
/// until the teardown takes it, so its absence is what makes a second close event a no-op, and
/// everything else here is rebuild bookkeeping — the two flags and the handle of the one rebuild
/// that may be in flight (AAP 0.9.2).
///
/// What a rebuild reads is fixed for the life of the loop — the input, the `-f` argument that
/// selects the config file, `--strict` and `live` — while everything else it needs, the
/// configuration itself included, is read from disk again by `rebuild_options` on every run
/// (`FR-12`). The watcher's tracked set moves the other way: every successful rebuild reports the
/// paths it read back to it, so the watcher follows what the configuration in use names (`FR-12`).
struct Shell {
    /// The only handle that may script the page, and the first thing the teardown path drops.
    webview: Option<WebView>,
    /// Wakes the loop from a rebuild worker, so a finished build reaches the page (`FR-12`).
    ///
    /// [`run`] creates it from the loop before `tao` consumes that loop, and every worker gets a
    /// clone: a user event is the only wake this loop can be given from another thread, and the
    /// result itself travels on the channel below rather than through this handle.
    proxy: EventLoopProxy<CustomEvent>,
    /// Where a finished rebuild reports back.
    results_tx: Sender<RebuildResult>,
    /// The receiving half of that channel, polled at the top of every iteration.
    results_rx: Receiver<RebuildResult>,
    /// The served root: the protocol handler's root and every rebuild's output directory.
    site_dir: PathBuf,
    /// Removed in the teardown path; `None` once it has been.
    temp_dir: Option<TempDir>,
    /// The deck source `PATH` every rebuild reads.
    input: PathBuf,
    /// The `-f/--config-file` value every rebuild re-resolves, `None` when this run used the
    /// default; the provenance is what makes a vanished `-f` target `D-2` and a vanished default
    /// `mkslides.yml` silent (AAP 0.4.7 `D-2`, AAP 0.4.9).
    config_file: Option<PathBuf>,
    /// `--strict`, applied to every rebuild.
    strict: bool,
    /// Whether rebuilds emit the live client (`FR-10`).
    live: bool,
    /// The route to the armed watcher's tracked set, `None` when no watcher runs (`FR-12`).
    ///
    /// Each successful rebuild retargets the watcher with the paths that build reported, because a
    /// rebuild re-reads the configuration: the custom template or the local asset the new
    /// configuration names may be one the build that armed the watcher never read, and without the
    /// retarget an edit to it would be filtered out and the served page would keep stale output.
    /// `None` is the two no-hot-reload cases — `--no-reload` and `D-17` — where there is nothing to
    /// retarget.
    tracked: Option<TrackedSet>,
    /// The running watcher, dropped by [`Shell::teardown`] before the served tree goes (`FR-12`).
    ///
    /// Its drop is what stops the debouncer and joins both threads the watcher owns, so the teardown
    /// takes it exactly once and drops it before `TempDir::close()`: no callback can then be running
    /// over a site tree that is being removed. `None` is the same two cases as [`Shell::tracked`].
    watcher: Option<WatchHandle>,
    /// A rebuild is in flight.
    building: bool,
    /// A change arrived while a rebuild was in flight, so exactly one more run is owed.
    pending: bool,
    /// The worker thread of the rebuild in flight, `None` while no rebuild runs.
    ///
    /// Kept for the one case the result channel cannot report: a worker that dies without sending
    /// leaves the channel silent, and only its handle can say the thread is over. [`take_outcomes`]
    /// takes and joins it on that evidence, so the rebuild still fails visibly and `building` is
    /// cleared (`FR-12`, AAP 0.4.9). Nothing joins it otherwise, and dropping it only detaches a
    /// thread that has already put its result on the channel or is about to.
    worker: Option<JoinHandle<()>>,
}

impl Shell {
    /// Drains every finished rebuild, applies each, and starts the run that queued up behind it.
    ///
    /// What a drain can find is [`take_outcomes`]'s business, and that includes the failure a worker
    /// that ended without reporting owes: either way this loop is the one place that clears
    /// `building` and the worker handle for a result it is about to apply, so the flags describe at
    /// most one rebuild in flight (`FR-12`, AAP 0.4.9).
    fn drain(&mut self) {
        for result in take_outcomes(&self.results_rx, &mut self.worker, self.building) {
            self.building = false;
            self.worker = None;
            self.apply(result);
            if self.pending {
                self.pending = false;
                self.start_rebuild();
            }
        }
    }

    /// Handles [`CustomEvent::Changed`] from the watcher (`FR-12`).
    ///
    /// A change during a rebuild sets one flag rather than starting a second thread: the 200 ms
    /// debounce has already collapsed a burst of writes, and one extra build covers everything that
    /// landed while the previous one ran.
    fn changed(&mut self) {
        if self.building {
            self.pending = true;
        } else {
            self.start_rebuild();
        }
    }

    /// Starts one rebuild on a worker thread (`FR-12`).
    ///
    /// The thread owns the four inputs every rebuild reuses, its own [`Diagnostics`] and the
    /// configuration load that opens it, and reports on the channel, so the loop thread never
    /// blocks — not even to read and parse the config file. `rebuild_options` re-reads that file
    /// first, so a config edit takes effect here, and a load that fails is this rebuild's failure:
    /// it travels back on the same channel as a build failure, which leaves the last good site on
    /// screen, prints one `error: ` line and paints the overlay (AAP 0.4.9).
    ///
    /// Reporting takes two steps, in this order: the result goes on the channel, and the thread then
    /// wakes the loop with [`CustomEvent::Rebuilt`], because a loop with nothing else to do would
    /// otherwise not look at the channel again (`FR-12`).
    ///
    /// The site directory is not touched here or anywhere before the build succeeds: `build_site`
    /// renders every page in memory and commits afterwards (AAP 0.9.1, `PF-2`), which is what keeps
    /// the last good site on screen when the edit that triggered this rebuild does not render. Do
    /// not "optimise" that by emptying the site first.
    ///
    /// The successful spawn's handle is kept, and the body is guarded against a panic, because the
    /// two together are what keep a rebuild from being lost: a worker that dies without reporting
    /// would leave `building` set for the life of the loop and end hot reload silently, so the guard
    /// turns its panic into this rebuild's failure and [`take_outcomes`] catches whatever the guard
    /// cannot (`FR-12`, AAP 0.4.9).
    fn start_rebuild(&mut self) {
        let input = self.input.clone();
        let site_dir = self.site_dir.clone();
        let config_file = self.config_file.clone();
        let live = self.live;
        let strict = self.strict;
        let sender = self.results_tx.clone();
        // A clone, because the worker outlives this call: the handle that wakes the loop has to live
        // in the `Shell` so every rebuild after this one gets it too.
        let proxy = self.proxy.clone();
        self.building = true;

        let spawned = std::thread::Builder::new()
            .name("mkslides-rebuild".to_owned())
            .spawn(move || {
                // A panic here would end this thread before it reports, and a rebuild that reports
                // nothing is a rebuild the loop waits for forever (`FR-12`, AAP 0.4.9). The guard
                // turns the panic into this rebuild's failure, so it takes the path a failed build
                // takes — one `error:` line, the overlay over the intact page, and the next
                // successful rebuild clears both. The panic hook is left alone: a panic in this
                // product is a bug, and its location belongs on `stderr`.
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let mut diagnostics = Diagnostics::new(strict);
                    rebuild_options(
                        config_file.as_deref(),
                        &input,
                        &site_dir,
                        live,
                        &mut diagnostics,
                    )
                    .and_then(|options| build_site(&options, &mut diagnostics))
                    .map_err(|error| error.to_string())
                }))
                .unwrap_or_else(|panic| Err(rebuild_stopped(Some(panic))));
                // The receiver is gone only once the loop has ended, in which case the process is
                // already exiting and there is nothing left to report the result to.
                let _ = sender.send(result);
                // Result first, wake second, never the other way round: the drain at the top of the
                // iteration this wakes runs before the page is scripted, so it has to find the result
                // already on the channel. A loop that has ended is the only reason this can fail.
                let _ = proxy.send_event(CustomEvent::Rebuilt);
            });

        match spawned {
            // The handle is the only evidence a worker that never reports leaves behind, so it is
            // kept until a result is applied (`FR-12`, AAP 0.4.9).
            Ok(handle) => self.worker = Some(handle),
            Err(error) => {
                // A thread the OS refuses to start is reported exactly like a failed rebuild, so
                // the user sees the reason in the window instead of a preview that silently stops
                // updating.
                self.building = false;
                self.apply(Err(format!("could not start the rebuild: {error}")));
            }
        }
    }

    /// Applies a finished rebuild to the page: the only place anything scripts the WebView.
    ///
    /// Which payloads a rebuild sends is [`scripts_for`]'s decision, taken from the outcome and the
    /// tree the rebuild left; this method orders the two side effects that are not payloads ahead of
    /// sending them. Success retargets the watcher first, because the paths that build read become
    /// the tracked set from here on, so the custom template or the referenced asset the configuration
    /// names only now is watched (`FR-12`), and it prints nothing: a rebuild happens on every save,
    /// and the reload is the feedback. Failure prints the diagnostic on `stderr` — the same text the
    /// terminal shows for a `build` — and retargets nothing: the last good site, and the watch set
    /// that produced it, both stay. The payloads then reach the page in the order [`scripts_for`] set,
    /// which is what clears the overlay before the reloaded page arrives on success and paints it over
    /// the intact page on failure (`FR-12`, AAP 0.4.9, 0.9.3).
    fn apply(&mut self, result: RebuildResult) {
        let Some(webview) = self.webview.as_ref() else {
            return;
        };

        match &result {
            Ok(outcome) => {
                // Only a build that succeeded describes the site being served, so only it retargets
                // the watcher (`FR-12`).
                if let Some(tracked) = &self.tracked {
                    tracked.retarget(&outcome.watch_paths);
                }
            }
            // One diagnostic is one line (`AAP` 0.4.7): the message is a build error's or a panic
            // payload's own text, so a newline inside it would print a second, forged `warning:` or
            // `error:` line. The overlay below takes the message unescaped, because `overlay_script`
            // carries it as a `serde_json` literal and the reader there should see what actually
            // happened (`AAP` 0.9.3).
            Err(message) => report_error(escaped(message)),
        }

        // A payload the platform refuses is dropped rather than allowed to stop the ones after it:
        // the error belongs to that one call, and the reload behind a clear that failed to run is
        // still worth sending.
        for script in scripts_for(&result, &self.site_dir) {
            let _ = webview.evaluate_script(&script);
        }
    }

    /// Removes the temporary site directory and exits the process with code `0` (`FR-2`).
    ///
    /// Called from both close paths — the window's own `CloseRequested` and the debug-build
    /// auto-close event — and idempotent, because a second close event can arrive before the loop
    /// ends: every resource sits in an `Option` this path takes, so each drop and the removal happen
    /// at most once however many close events arrive, and no flag is kept to gate them (AAP 0.9.2).
    /// The WebView is dropped first, since the platform libraries require the web view to go before
    /// the window it renders into; the watcher is dropped next and before the site tree, so no
    /// callback can run over a directory that is being removed. None of the three would be dropped
    /// otherwise: `run` ends the process rather than returning, so no destructor of the enclosing
    /// frame ever runs (AAP 0.3.2, 0.9.1).
    fn teardown(&mut self, control_flow: &mut ControlFlow) {
        drop(self.webview.take());

        // The watcher next: its drop stops the debouncer and joins both of its threads, so from here
        // no callback can fire while the served tree is being removed below.
        drop(self.watcher.take());

        // A rebuild may still be writing into the directory as this runs; the process exits
        // immediately afterwards, so a removal that loses that race is reported and not retried.
        if let Some(temp_dir) = self.temp_dir.take() {
            let dir = temp_dir.path().to_path_buf();
            if let Err(error) = temp_dir.close() {
                // The process is exiting, so this cannot change an exit code and must not
                // escalate under `--strict`: it is reported through a lenient `Diagnostics` so
                // the reader still learns which directory was left behind.
                let mut diagnostics = Diagnostics::new(false);
                let _ = diagnostics.warn(Warning::TempDirCleanup {
                    dir,
                    detail: error.to_string(),
                });
            }
        }

        *control_flow = ControlFlow::Exit;
    }

    /// Sets the loop's flow control for the next iteration (`NFR-2`).
    ///
    /// The teardown's record of having run is the `TempDir`: it is `Some` for the whole life of the
    /// loop and only the teardown path takes it, so its absence is the closed state, which is why
    /// no flag is kept for it (AAP 0.9.2). A close event therefore leaves `ControlFlow::Exit` in
    /// place here, however many times it arrives.
    ///
    /// With nothing in flight the loop waits with `ControlFlow::Wait`, not a timer: that is the
    /// state the AAP 0.2 performance rule describes when it says the loop waits instead of polling,
    /// and the one an idle `serve`'s 1% CPU budget is measured in (`NFR-2`). While a rebuild is in
    /// flight the loop also asks to wake every [`SETTLE_INTERVAL`] to look at the result channel
    /// again, but that deadline is a backstop and not what delivers a rebuild: the pinned `tao`
    /// Linux backend blocks when nothing is queued and does not resume on the deadline, so a
    /// finished build is announced with [`CustomEvent::Rebuilt`] rather than waited for. A user
    /// event is the only wake another thread can give this loop, and reusing
    /// [`CustomEvent::Changed`] to mean "a build finished" would make each build start the next one.
    fn settle(&self, control_flow: &mut ControlFlow) {
        let closed = self.temp_dir.is_none();

        *control_flow = if closed {
            ControlFlow::Exit
        } else if self.building {
            ControlFlow::WaitUntil(Instant::now() + SETTLE_INTERVAL)
        } else {
            ControlFlow::Wait
        };
    }
}

/// Arms the debug-build auto-close hook, which delivers [`CustomEvent::Close`].
///
/// `MKSLIDES_CLOSE_AFTER_MS` answers the one question the preview tests cannot ask any other way:
/// the teardown path runs inside a loop that never returns, so no test can observe it without a
/// process that closes itself. The event it delivers takes exactly the route a user's close takes.
/// Both this function and the switch it reads exist only when `debug_assertions` is on, so no
/// shipped binary carries either (AAP 0.9.1).
#[cfg(debug_assertions)]
fn spawn_auto_close(event_loop: &EventLoop<CustomEvent>) {
    let Some(delay) = std::env::var(CLOSE_AFTER_ENV)
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
    else {
        return;
    };

    let proxy = event_loop.create_proxy();
    // A detached thread is all this needs: it sleeps once, sends once and ends. Failing to start it
    // would only leave the hook unavailable, so it is reported nowhere.
    let _ = std::thread::Builder::new()
        .name("mkslides-auto-close".to_owned())
        .spawn(move || {
            std::thread::sleep(Duration::from_millis(delay));
            let _ = proxy.send_event(CustomEvent::Close);
        });
}

#[cfg(test)]
mod tests {
    // These cover the pure parts: the two script payloads this module builds — the overlay's, and the
    // reload's page list — which payloads a finished rebuild sends and in what order, the display
    // probe, the configuration reload every rebuild starts with, the outcomes a rebuild worker leaves
    // behind, and the constants that pin the live-client contract. Everything else here needs a
    // window, a display and a process that ends itself, which is `tests/webview_smoke.rs`'s job.

    use super::*;

    /// `NFR-4` and AAP 0.3.2: the window follows a link to the site and to nothing else, so a deck
    /// carrying a `file:`, a `data:` or a foreign-host link cannot leave the confined surface the
    /// protocol handler serves, while the site's own pages — in either platform spelling — still
    /// navigate (AAP 0.9.3, 0.9.4, `NFR-5`).
    #[test]
    fn allows_navigation_keeps_the_window_on_the_site_scheme() {
        // The `http(s)` spelling is Windows-only: WebView2 is the backend that rewrites the custom
        // scheme, while WebKitGTK and WKWebView always present the site as a `mkslides:` URL.
        let windows = cfg!(target_os = "windows");
        let cases = [
            ("mkslides://localhost/", true),
            ("mkslides://localhost/sub/c.html", true),
            ("mkslides://localhost/img/pic%20one.png", true),
            ("Mkslides://localhost/", true),
            // The same host on the site's own scheme is accepted on every platform, so the gate
            // reaches the `http(s)` spelling and nothing else.
            ("mkslides://mkslides.localhost/index.html", true),
            ("http://mkslides.localhost/index.html", windows),
            ("https://mkslides.localhost/a.html", windows),
            ("HTTP://MKSLIDES.LOCALHOST/a.html", windows),
            ("file:///etc/passwd", false),
            ("https://example.com/", false),
            ("http://localhost:8000/", false),
            ("http://mkslides.localhost:8000/a.html", false),
            ("data:text/html,<script>alert(1)</script>", false),
            ("javascript:alert(1)", false),
            ("about:blank", false),
            ("not a url", false),
            ("", false),
        ];

        for (target, expected) in cases {
            assert_eq!(
                allows_navigation(target),
                expected,
                "allows_navigation({target:?})"
            );
        }
    }

    /// The message a page receives: the argument of the `window.__mkslidesError(…)` call, parsed
    /// back into a string.
    fn decoded(script: &str) -> String {
        let argument = script
            .strip_prefix("window.__mkslidesError(")
            .and_then(|rest| rest.strip_suffix(')'))
            .expect("the script is one __mkslidesError call");
        serde_json::from_str(argument).expect("the argument is a JSON string literal")
    }

    #[test]
    fn overlay_script_round_trips_a_diagnostic() {
        let message = "invalid YAML in b.md at line 3: did not find expected key";
        let script = overlay_script(message).expect("a diagnostic encodes");

        assert!(script.starts_with("window.__mkslidesError(\""));
        assert_eq!(decoded(&script), message);
    }

    #[test]
    fn overlay_script_keeps_hostile_text_inside_the_literal() {
        for message in [
            "quote \" and backslash \\ and newline \n",
            "\"); window.location='https://example.invalid/'; //",
            "</textarea><script>alert(1)</script>",
            "C:\\slides\\b.md",
            "مجلد/ملف.md",
        ] {
            let script = overlay_script(message).expect("every diagnostic encodes");

            // Exactly one call, and the original text is still only an argument of it.
            assert_eq!(script.matches("window.__mkslidesError(").count(), 1);
            assert_eq!(decoded(&script), message);
        }
    }

    /// The page list a payload carries: the `serde_json` array literal it embeds, parsed back.
    fn listed_pages(script: &str) -> Vec<String> {
        let start = script
            .find('[')
            .expect("the payload carries a JSON array literal");
        let rest = &script[start..];
        let end = rest.find(']').expect("the JSON array literal is closed");
        serde_json::from_str(&rest[..=end]).expect("the array is a JSON literal of the page URLs")
    }

    #[test]
    fn reload_script_lists_the_pages_the_rebuilt_site_serves() {
        let site = tempfile::TempDir::new().expect("a temporary site dir");
        for page in [
            "index.html",
            "a.html",
            "sub/c.html",
            "deck one.html",
            "SLIDES.HTML",
        ] {
            let path = site.path().join(page);
            let parent = path.parent().expect("a page path has a parent directory");
            fs::create_dir_all(parent).expect("the page's directory is creatable");
            fs::write(&path, "<!DOCTYPE html>").expect("the page is writable");
        }
        // Neither file is a page the window could be showing, so neither may enter the list.
        fs::write(site.path().join("notes.txt"), "not a page").expect("the file is writable");
        fs::write(site.path().join("sub/image.png"), "not a page").expect("the file is writable");

        let script = reload_script(site.path());

        assert_eq!(
            listed_pages(&script),
            vec![
                "/SLIDES.HTML".to_owned(),
                "/a.html".to_owned(),
                "/deck%20one.html".to_owned(),
                "/index.html".to_owned(),
                "/sub/c.html".to_owned(),
            ],
            "every html page, encoded one segment at a time, in sorted order and nothing else"
        );
        assert_eq!(
            script.matches("location.reload()").count(),
            1,
            "a page the rebuild kept is reloaded exactly once: {script}"
        );
        assert_eq!(
            script.matches("location.href = \"/\"").count(),
            1,
            "a page the rebuild deleted is replaced by the index exactly once: {script}"
        );
        assert_eq!(
            script.matches("p += \"index.html\"").count(),
            1,
            "a path ending in / must stand for its index page: {script}"
        );
    }

    #[test]
    fn reload_script_falls_back_to_a_plain_reload_when_the_site_cannot_be_walked() {
        let workspace = tempfile::TempDir::new().expect("a temporary directory");
        let missing = workspace.path().join("never-built");
        let file = workspace.path().join("not-a-directory");
        fs::write(&file, "not a site tree").expect("the file is writable");

        for site in [missing, file] {
            assert_eq!(
                reload_script(&site),
                RELOAD_SCRIPT,
                "{} cannot be walked, so the payload must stay the plain reload",
                site.display()
            );
        }
    }

    /// The result a successful rebuild reports. Nothing in [`scripts_for`]'s answer depends on the
    /// contents of a good outcome — every success gets the same pair of payloads — so the fields only
    /// have to be present.
    fn succeeded() -> RebuildResult {
        Ok(BuildOutcome {
            warnings_emitted: 0,
            watch_paths: Vec::new(),
            deck_count: 1,
        })
    }

    /// Writes one minimal page per name under `site`, the way a build leaves a page it rendered.
    fn write_pages(site: &Path, pages: &[&str]) {
        for page in pages {
            fs::write(site.join(page), "<!DOCTYPE html>").expect("the page is writable");
        }
    }

    /// The choreography the loop runs after a good rebuild: the overlay is cleared and then the page
    /// is reloaded, which is the order AAP 0.9.3's live-client contract fixes — the clear runs while
    /// the document it was painted into is still the one the window shows, and the reload that
    /// replaces that document follows (`FR-12`).
    #[test]
    fn a_successful_rebuild_clears_the_overlay_and_then_reloads() {
        let site = tempfile::TempDir::new().expect("a temporary site dir");
        write_pages(site.path(), &["index.html", "a.html"]);

        let scripts = scripts_for(&succeeded(), site.path());

        assert_eq!(
            scripts,
            vec![CLEAR_SCRIPT.to_owned(), reload_script(site.path())],
            "exactly the clear call and then the reload payload, in that order"
        );
        assert!(
            listed_pages(&scripts[1]).contains(&"/a.html".to_owned()),
            "a page the rebuild kept is named in the reload payload: {}",
            scripts[1]
        );
    }

    /// The other half of the reload payload's contract, over the trees a rebuild can leave behind:
    /// the page the rebuilt site still holds is named, so the window reloads in place on it, and the
    /// page the rebuild deleted is not, which is what sends the window to the index instead of into
    /// the protocol's `404` body (AAP 0.4.9). The rows differ only in the tree, so they share one
    /// body.
    #[test]
    fn the_reload_payload_names_a_kept_page_and_drops_a_deleted_one() {
        // Each row: the pages the rebuild served, the page it then removed, a page the payload must
        // therefore name, and one it must not.
        for (written, removed, listed, gone) in [
            (
                &["index.html", "a.html"][..],
                None,
                "/a.html",
                "/never-written.html",
            ),
            (
                &["index.html", "a.html", "b.html"][..],
                Some("b.html"),
                "/a.html",
                "/b.html",
            ),
            (
                &["index.html", "a.html", "b.html"][..],
                Some("a.html"),
                "/b.html",
                "/a.html",
            ),
        ] {
            let site = tempfile::TempDir::new().expect("a temporary site dir");
            write_pages(site.path(), written);
            if let Some(page) = removed {
                fs::remove_file(site.path().join(page)).expect("the page is removable");
            }

            let scripts = scripts_for(&succeeded(), site.path());
            let pages = listed_pages(&scripts[1]);

            assert!(
                pages.contains(&listed.to_owned()),
                "{listed} is a page the rebuilt site serves, so the window reloads in place on it: \
                 {pages:?}"
            );
            assert!(
                !pages.contains(&gone.to_owned()),
                "{gone} is not a page the rebuilt site serves, so the window falls through to the \
                 index rather than a 404: {pages:?}"
            );
        }
    }

    /// The choreography the loop runs after a failed rebuild: the overlay call and nothing else. The
    /// last good page stays in place underneath it, so no reload is sent and no clear is sent either —
    /// the one that clears it belongs to the next success (`FR-12`, AAP 0.4.9). The message reaches
    /// the page as one `serde_json` literal, so hostile or multi-line text stays an argument of the
    /// call (AAP 0.9.3).
    #[test]
    fn a_failed_rebuild_sends_one_overlay_call_that_round_trips_its_message() {
        let site = tempfile::TempDir::new().expect("a temporary site dir");
        write_pages(site.path(), &["index.html", "a.html"]);

        for message in [
            "invalid YAML in b.md at line 3: did not find expected key",
            "quote \" and backslash \\ and newline \n",
            "\"); window.location='https://example.invalid/'; //",
        ] {
            let scripts = scripts_for(&Err(message.to_owned()), site.path());

            assert_eq!(
                scripts.len(),
                1,
                "one overlay call, with no reload and no clear: {scripts:?}"
            );
            assert_eq!(
                decoded(&scripts[0]),
                message,
                "the diagnostic is the call's only argument"
            );
            assert!(
                !scripts[0].contains(RELOAD_SCRIPT) && !scripts[0].contains(CLEAR_SCRIPT),
                "the intact page is neither reloaded nor cleared: {}",
                scripts[0]
            );
        }
    }

    #[test]
    fn scripts_match_the_live_client_contract() {
        assert_eq!(CLEAR_SCRIPT, "window.__mkslidesClear()");
        assert_eq!(RELOAD_SCRIPT, "location.reload()");
        assert_eq!(ENTRY_URL, "mkslides://localhost/");
        assert_eq!(PROTOCOL_SCHEME, "mkslides");
    }

    #[test]
    fn platform_guidance_names_something_to_install() {
        // Whatever this host is, the guidance sentence must be one of the three `src/error.rs`
        // owns — the one place AAP 0.6.1's wording lives.
        assert!([
            crate::error::WEBVIEW_GUIDANCE_LINUX,
            crate::error::WEBVIEW_GUIDANCE_MACOS,
            crate::error::WEBVIEW_GUIDANCE_WINDOWS,
        ]
        .contains(&PLATFORM_GUIDANCE));
    }

    #[test]
    fn a_webview_failure_is_d16_with_the_platform_guidance() {
        let error = no_webview_runtime("cannot open display");
        assert!(matches!(error, MkslidesError::NoWebviewRuntime { .. }));
        assert_eq!(
            error.to_string(),
            format!("no WebView runtime: cannot open display\n{PLATFORM_GUIDANCE}")
        );
        assert_eq!(error.exit_code(), 1);
    }

    /// The probe `ensure_webview_available` runs on Linux: a display server counts only when one of
    /// the two variables names it, and an empty value names nothing (AAP 0.4.7 `D-16`).
    #[cfg(target_os = "linux")]
    #[test]
    fn display_is_missing_only_when_neither_variable_names_a_server() {
        use std::ffi::OsStr;

        let x11 = Some(OsStr::new(":0"));
        let wayland = Some(OsStr::new("wayland-0"));
        let empty = Some(OsStr::new(""));

        for (display, wayland_display, missing) in [
            (None, None, true),
            (x11, None, false),
            (None, wayland, false),
            (empty, empty, true),
            (empty, None, true),
            (None, empty, true),
            (x11, empty, false),
        ] {
            assert_eq!(
                display_is_missing(display, wayland_display),
                missing,
                "DISPLAY={display:?} WAYLAND_DISPLAY={wayland_display:?}"
            );
        }
    }

    /// A display backend that aborts while the loop is built is the same diagnostic as any other
    /// `D-16` (`FR-2`): the caught panic becomes a fixed detail plus the platform guidance line, so
    /// no cargo-registry path from the panic reaches the user (`NFR-8`).
    #[test]
    fn a_caught_display_backend_abort_is_d16_with_the_platform_guidance() {
        let caught: std::thread::Result<()> = Err(Box::new(
            "Failed to initialize gtk backend!: BoolError { message: \"Failed to initialize GTK\" }",
        ));

        let error = event_loop_or_d16(caught).expect_err("a caught abort is D-16");
        assert!(matches!(error, MkslidesError::NoWebviewRuntime { .. }));

        let message = error.to_string();
        let mut lines = message.lines();
        let first = lines.next().unwrap_or_default();
        assert!(first.starts_with("no WebView runtime: "), "{first}");
        assert!(!first.contains("cargo/registry"), "{first}");
        assert_eq!(lines.next(), Some(PLATFORM_GUIDANCE));
        assert_eq!(lines.next(), None, "{message}");
        assert_eq!(error.exit_code(), 1);

        // The other half is passed through untouched: a loop that built is not a diagnostic.
        assert!(event_loop_or_d16::<()>(Ok(())).is_ok());
    }

    /// Writes `text` to `mkslides.yml` in `dir` and returns the path a rebuild is given.
    fn config_in(dir: &Path, text: &str) -> PathBuf {
        let path = dir.join("mkslides.yml");
        fs::write(&path, text).expect("the config file is writable");
        path
    }

    /// `FR-12`: every rebuild reads the config file again, so an edit made while the preview runs is
    /// what the next build sees. The second half asserts a rebuild uses the reloaded values, not the
    /// startup ones.
    #[test]
    fn rebuild_options_reloads_the_config_file_on_every_call() {
        let workspace = tempfile::TempDir::new().expect("a temporary directory");
        let site = workspace.path().join("site");
        let input = workspace.path().join("deck.md");
        let config_file = config_in(
            workspace.path(),
            "index:\n  title: First\nslides:\n  theme: sky\n",
        );

        let mut diagnostics = Diagnostics::new(false);
        let first = rebuild_options(Some(&config_file), &input, &site, true, &mut diagnostics)
            .expect("a valid config builds options");

        assert_eq!(first.config.index.title, "First");
        assert_eq!(first.config.slides.theme, "sky");
        assert_eq!(first.config_file, Some(config_file.clone()));
        assert_eq!(first.config_dir, Some(workspace.path().to_path_buf()));
        assert_eq!(first.input, input);
        assert_eq!(first.site_dir, site);
        assert!(
            first.live,
            "a rebuild keeps the live client of the initial build"
        );

        // The same call again, after the edit a reader makes while the preview is open.
        config_in(workspace.path(), "index:\n  title: Edited\n");
        let second = rebuild_options(Some(&config_file), &input, &site, true, &mut diagnostics)
            .expect("the edited config builds options");

        assert_eq!(second.config.index.title, "Edited");
        assert_eq!(
            second.config.slides.theme, "black",
            "a key the edit dropped falls back to its built-in default"
        );
        assert_eq!(
            diagnostics.warnings_emitted(),
            0,
            "a document the contract defines warns about nothing"
        );
    }

    /// `D-5` is raised on the rebuild that reads the unknown key, and `--strict` escalates it there
    /// rather than only at startup (`FR-3`, AAP 0.4.8).
    #[test]
    fn rebuild_options_reports_an_unknown_key_as_d5_even_under_strict() {
        let workspace = tempfile::TempDir::new().expect("a temporary directory");
        let site = workspace.path().join("site");
        let input = workspace.path().join("deck.md");
        let config_file = config_in(workspace.path(), "bogus: 1\n");

        let mut lenient = Diagnostics::new(false);
        let options = rebuild_options(Some(&config_file), &input, &site, false, &mut lenient)
            .expect("an unknown key is a warning, not a failure");
        assert_eq!(options.config.unknown_keys, vec!["bogus".to_owned()]);
        assert_eq!(
            lenient.warnings_emitted(),
            1,
            "one D-5 line per unknown key"
        );

        let mut strict = Diagnostics::new(true);
        let error = rebuild_options(Some(&config_file), &input, &site, false, &mut strict)
            .expect_err("--strict turns the unknown key into the rebuild's failure");
        assert!(
            matches!(error, MkslidesError::EscalatedWarning(_)),
            "{error:?}"
        );
        assert_eq!(
            error.to_string(),
            format!("unknown config key 'bogus' in {}", config_file.display()),
            "the escalated text is D-5's, unchanged (AAP 0.4.8)"
        );
        assert_eq!(
            strict.warnings_emitted(),
            1,
            "strict stops at the first key"
        );
    }

    /// A config file that stops parsing fails the rebuild with `D-3`, naming the file and a line:
    /// the row AAP 0.4.9 fixes for a rebuild that fails while serving.
    #[test]
    fn rebuild_options_reports_an_unparsable_document_as_d3_naming_the_file() {
        let workspace = tempfile::TempDir::new().expect("a temporary directory");
        let site = workspace.path().join("site");
        let input = workspace.path().join("deck.md");
        let config_file = config_in(workspace.path(), "index:\n  title: [broken\n");

        let mut diagnostics = Diagnostics::new(false);
        let error = rebuild_options(Some(&config_file), &input, &site, true, &mut diagnostics)
            .expect_err("a document that does not parse fails the rebuild");

        match &error {
            MkslidesError::InvalidConfigYaml { file, line, .. } => {
                assert_eq!(file, &config_file, "D-3 names the file it read");
                assert!(*line >= 1, "D-3 carries the line: {line}");
            }
            other => panic!("expected D-3, got {other:?}"),
        }
        assert!(
            error.to_string().starts_with(&format!(
                "invalid YAML in {} at line ",
                config_file.display()
            )),
            "{error}"
        );
        assert_eq!(error.exit_code(), 1);
    }

    /// A `-f` target that has gone keeps `D-2` on the rebuild that reads it: `-f names a file that
    /// does not exist` (AAP 0.4.7), exit 1, and the last good site stays because the build never
    /// runs (AAP 0.4.9).
    #[test]
    fn rebuild_options_keeps_d2_for_an_explicit_config_file_that_was_deleted() {
        let workspace = tempfile::TempDir::new().expect("a temporary directory");
        let site = workspace.path().join("site");
        let input = workspace.path().join("deck.md");
        let config_file = config_in(workspace.path(), "index:\n  title: First\n");
        fs::remove_file(&config_file).expect("the config file is removable");

        let mut diagnostics = Diagnostics::new(false);
        let error = rebuild_options(Some(&config_file), &input, &site, true, &mut diagnostics)
            .expect_err("a -f target that is gone is D-2");

        match &error {
            MkslidesError::ConfigFileNotFound { file } => {
                assert_eq!(file, &config_file, "D-2 names the file the user named")
            }
            other => panic!("expected D-2, got {other:?}"),
        }
        assert_eq!(
            error.to_string(),
            format!("config file not found: {}", config_file.display())
        );
        assert_eq!(error.exit_code(), 1);
        assert_eq!(
            diagnostics.warnings_emitted(),
            0,
            "a missing -f target is an error, not a warning"
        );
    }

    /// The other provenance: `None` is "no `-f` was given", which is the case AAP 0.4.7 `D-2`
    /// carves out — "a missing default `mkslides.yml` is not this case" — and whose outcome 0.4.9
    /// fixes: "ignored silently; defaults apply", exit 0.
    ///
    /// `None` reaches [`load`], which resolves the default against the current working directory
    /// (`PF-4`) and yields the built-in defaults when it is absent. The crate root holds no
    /// `mkslides.yml` — the assertion below pins that, so a stray file cannot make this test pass
    /// for the wrong reason — so the rebuild sees the defaults and emits nothing, `--strict`
    /// included.
    #[test]
    fn rebuild_options_treats_a_default_config_file_that_is_gone_as_the_built_in_defaults() {
        assert!(
            !Path::new(crate::config::DEFAULT_CONFIG_FILE).is_file(),
            "the crate root holds no {}, so the default resolution finds nothing",
            crate::config::DEFAULT_CONFIG_FILE
        );

        let workspace = tempfile::TempDir::new().expect("a temporary directory");
        let site = workspace.path().join("site");
        let input = workspace.path().join("deck.md");

        let mut diagnostics = Diagnostics::new(true);
        let options = rebuild_options(None, &input, &site, true, &mut diagnostics)
            .expect("an absent default config file is not D-2 and does not fail a strict run");

        assert_eq!(
            options.config,
            crate::config::Config::default(),
            "the built-in defaults apply"
        );
        assert_eq!(
            options.config_file, None,
            "no file was read, so no file is named to the build or the next watch set"
        );
        assert_eq!(
            options.config_dir, None,
            "no file, no directory to resolve against"
        );
        assert_eq!(
            diagnostics.warnings_emitted(),
            0,
            "the absence is silent, under --strict too (AAP 0.4.9)"
        );
    }

    /// Waits until the thread behind `worker` has ended, polling `is_finished` rather than sleeping a
    /// fixed span, so the wait lasts exactly as long as the thread does.
    fn wait_until_finished(worker: &Option<JoinHandle<()>>) {
        let handle = worker.as_ref().expect("a worker handle to wait on");
        let deadline = Instant::now() + Duration::from_secs(5);

        while !handle.is_finished() {
            assert!(
                Instant::now() < deadline,
                "the worker thread did not end within the test's patience"
            );
            std::thread::yield_now();
        }
    }

    /// A worker that dies without reporting leaves the channel silent, so without the handle the
    /// rebuild would never be applied and `building` would stay set for the life of the loop. The
    /// handle yields exactly one failure, and it is taken and joined (`FR-12`, AAP 0.4.9).
    #[test]
    fn take_outcomes_turns_a_worker_that_died_silent_into_one_failure() {
        // The sending half stays alive for the whole test, exactly as `Shell`'s does, so this is the
        // `Empty` case and not the one `Shell` cannot reach.
        let (_results_tx, results_rx) = mpsc::channel();
        let mut worker = Some(std::thread::spawn(|| {
            panic!("the rebuild worker died");
        }));
        wait_until_finished(&worker);

        let outcomes = take_outcomes(&results_rx, &mut worker, true);

        assert!(
            worker.is_none(),
            "the dead worker's handle is taken and joined"
        );
        assert_eq!(outcomes.len(), 1, "{outcomes:?}");
        match outcomes.into_iter().next() {
            Some(Err(message)) => assert!(
                message.contains("the rebuild stopped unexpectedly"),
                "{message}"
            ),
            other => panic!("expected exactly one failure, got {other:?}"),
        }
    }

    /// The other two states owe nothing: a worker that is still running has not failed, and a worker
    /// whose thread has ended owes nothing while no rebuild is in flight for it. Neither may be
    /// misread as a dead worker (`FR-12`).
    #[test]
    fn take_outcomes_yields_nothing_while_the_worker_runs_or_no_rebuild_is_in_flight() {
        let (_results_tx, results_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let mut worker = Some(std::thread::spawn(move || {
            let _ = release_rx.recv();
        }));

        assert!(
            take_outcomes(&results_rx, &mut worker, true).is_empty(),
            "a worker that is still running owes no result"
        );
        assert!(worker.is_some(), "a live worker keeps its handle");

        // Let the thread end, then ask again with nothing in flight.
        let _ = release_tx.send(());
        wait_until_finished(&worker);

        assert!(
            take_outcomes(&results_rx, &mut worker, false).is_empty(),
            "no rebuild is in flight, so a finished thread owes nothing"
        );
        assert!(
            worker.is_some(),
            "the handle is kept until a result is applied"
        );
    }

    /// A worker that did report gets no second, synthetic failure on top of its own result: the loop
    /// applies exactly what the channel carried (`FR-12`, AAP 0.4.9).
    #[test]
    fn take_outcomes_yields_the_reported_result_without_a_synthetic_failure() {
        let (results_tx, results_rx) = mpsc::channel();
        let worker_tx = results_tx.clone();
        let mut worker = Some(std::thread::spawn(move || {
            let _ = worker_tx.send(Ok(BuildOutcome {
                warnings_emitted: 2,
                watch_paths: Vec::new(),
                deck_count: 1,
            }));
        }));
        wait_until_finished(&worker);

        let outcomes = take_outcomes(&results_rx, &mut worker, true);

        assert_eq!(
            outcomes.len(),
            1,
            "the reported result and nothing else: {outcomes:?}"
        );
        match outcomes.into_iter().next() {
            Some(Ok(outcome)) => {
                assert_eq!(outcome.deck_count, 1);
                assert_eq!(outcome.warnings_emitted, 2);
            }
            other => panic!("expected the reported success, got {other:?}"),
        }
        assert!(
            worker.is_some(),
            "a reported result leaves the handle to the drain, which clears it"
        );
    }

    /// The text the guard and the handle both route a dead worker's failure through: the fixed
    /// sentence, then the panic's own words when it carried text, so a caught panic reads like the
    /// failed rebuild it is — and still reads as one when the thread left nothing to quote
    /// (`FR-12`, AAP 0.4.9).
    #[test]
    fn rebuild_stopped_carries_the_sentence_and_the_panics_own_words() {
        let payloads: [Box<dyn std::any::Any + Send>; 2] = [
            Box::new("stderr is closed"),
            Box::new("stderr is closed".to_owned()),
        ];
        for payload in payloads {
            assert_eq!(
                rebuild_stopped(Some(payload)),
                "the rebuild stopped unexpectedly: stderr is closed"
            );
        }

        assert_eq!(
            rebuild_stopped(None),
            "the rebuild stopped unexpectedly: the worker thread ended without reporting a result"
        );
    }

    /// `AAP` 0.4.7: the failure the loop prints is one diagnostic line, so a panic payload carrying a
    /// newline cannot forge a second `warning:` or `error:` line on the terminal, while the overlay
    /// still shows the message that payload carried (`AAP` 0.9.3).
    #[test]
    fn a_rebuild_failure_prints_on_one_line_and_keeps_its_message_in_the_overlay() {
        let payload = "boom\nwarning: forged";
        let message = rebuild_stopped(Some(Box::new(payload)));

        // The terminal line is the one `Shell::apply` builds: the message through `escaped`.
        let printed = escaped(&message);
        assert_eq!(printed.lines().count(), 1, "{printed}");
        assert!(printed.contains("\\n"), "{printed}");
        assert!(
            !printed.lines().any(|line| line.starts_with("warning:")),
            "{printed}"
        );

        // Nothing is lost for the reader in the window: the overlay receives the real message, one
        // argument of one `serde_json` literal.
        assert!(message.contains(payload), "{message}");
        assert_eq!(
            decoded(&overlay_script(&message).expect("the failure message encodes")),
            message
        );
    }
}
