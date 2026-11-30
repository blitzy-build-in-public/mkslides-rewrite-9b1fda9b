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
//! `window.__mkslidesClear()` and then `location.reload()`, and because the URL hash survives a
//! reload the current slide is preserved. A failed rebuild keeps the last good page in place, prints
//! the diagnostic on `stderr` and paints it into the in-window overlay, which the next successful
//! rebuild clears. Neither the watcher thread nor the rebuild worker ever touches the WebView: the
//! watcher sends a user event, and the worker puts its result on the channel this loop owns and then
//! wakes the loop with [`CustomEvent::Rebuilt`], because a `tao` loop with nothing queued does not
//! resume on a deadline.
//!
//! # One rebuild at a time
//!
//! `building` marks a rebuild in flight and `pending` remembers that a change arrived while it ran,
//! so a burst of edits collapses into at most one extra build. Nothing builds on the loop thread: a
//! fifty-deck site would freeze the window for the whole build (`NFR-1`, AAP 0.16.1).
//!
//! # Where `serve` must check for a WebView runtime
//!
//! `tao`'s `EventLoop` is built by `src/preview/mod.rs`, before this module is entered, and that
//! construction initialises the display backend: on a machine with no windowing system it aborts
//! with `Failed to initialize gtk backend!` instead of returning an error. So `serve` must call
//! [`ensure_webview_available`] *before* it builds the loop, otherwise `D-16` is unreachable on
//! exactly the machines it exists for. [`run`] calls it again as its first step, which covers the
//! case where the loop was built successfully and the WebView runtime is missing.
//!
//! # Two departures from the plan's prose, recorded rather than faked
//!
//! * AAP 0.9.4 says the window title follows the page's `<title>`. `wry` 0.53.5 exposes no
//!   page-title-changed hook, so the OS window title is the static `"mkslides"`; the page's own
//!   `<title>` still drives `document.title`, which is what the preview's tests assert.
//! * AAP 0.3.3 and 0.6.1 mention `WebViewBuilderExtUnix::build_gtk` for Wayland. That entry point
//!   takes a `gtk` widget and the `gtk` crate is not in the AAP 0.7 dependency list, so the generic
//!   `build(&window)` path is used on every platform; a `gtk`-based Wayland path would require
//!   adding that dependency. `README.md` owns the per-platform runtime note (AAP 0.6.1).

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop, EventLoopProxy};
use tao::window::{Window, WindowBuilder};
use tempfile::TempDir;
use wry::{WebView, WebViewBuilder};

use crate::builder::{build_site, BuildOptions, BuildOutcome};
use crate::config::schema::Config;
use crate::error::{Diagnostics, MkslidesError, Warning};
use crate::preview::protocol;

/// The OS window title.
///
/// Static because `wry` 0.53.5 has no page-title-changed hook; see the module header. The page's own
/// `<title>` is unaffected and still sets `document.title`.
const WINDOW_TITLE: &str = "mkslides";

/// Initial window width in logical pixels.
const WINDOW_WIDTH: f64 = 1024.0;

/// Initial window height in logical pixels.
const WINDOW_HEIGHT: f64 = 768.0;

/// Scheme the WebView serves the built site on (`FR-2`, `FR-11`).
const PROTOCOL_SCHEME: &str = "mkslides";

/// The URL the window opens on; `/` is the site's `index.html` (AAP 0.9.3).
const ENTRY_URL: &str = "mkslides://localhost/";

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
/// both here.
#[derive(Debug)]
pub struct WindowConfig {
    /// The typed loop, already built so an `EventLoopProxy` could be handed to the watcher.
    pub event_loop: EventLoop<CustomEvent>,

    /// The served root: the temporary directory the site was built into.
    pub site_dir: PathBuf,

    /// That directory's owner. Removed in the teardown path, because the loop exits the process and
    /// no destructor would otherwise run.
    pub temp_dir: TempDir,

    /// The deck source `PATH`, reused by every rebuild (`FR-12`).
    pub input: PathBuf,

    /// The config as loaded at startup. A rebuild re-reads sources, not configuration.
    pub config: Config,

    /// The config file that was loaded, when one was.
    pub config_file: Option<PathBuf>,

    /// The directory relative template and favicon paths resolve against.
    pub config_dir: Option<PathBuf>,

    /// `--strict`, applied to every rebuild as well as to the initial build (`FR-13`).
    pub strict: bool,

    /// Whether rebuilds emit the live client (`FR-10`); false under `--no-reload`.
    pub live: bool,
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
        config,
        config_file,
        config_dir,
        strict,
        live,
    } = cfg;

    // The window must outlive the WebView, and both may only be touched from this thread. Neither
    // is dropped on the way out — the loop below ends the process rather than returning — so the
    // teardown path does that explicitly.
    let window = build_window(&event_loop)?;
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
        config,
        config_file,
        config_dir,
        strict,
        live,
        building: false,
        pending: false,
        finished: false,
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
/// `src/preview/mod.rs` should call this before it builds the `tao` event loop, because that
/// construction is itself a display-backend initialisation: on a machine with no windowing system
/// it fails before [`run`] is reached. Calling it there keeps the `D-16` diagnostic reachable
/// wherever the failure happens.
///
/// In a release build this is a no-op that always reports success: the switch it answers to is
/// compiled in only when `debug_assertions` is on, so no shipped binary carries a way to skip the
/// window (AAP 0.9.1).
///
/// # Errors
///
/// Returns [`MkslidesError::NoWebviewRuntime`] in a debug build when `MKSLIDES_NO_WEBVIEW` is set.
pub fn ensure_webview_available() -> Result<(), MkslidesError> {
    #[cfg(debug_assertions)]
    if std::env::var_os(NO_WEBVIEW_ENV).is_some() {
        return Err(no_webview_runtime(format!(
            "{NO_WEBVIEW_ENV} is set, so the preview window was not opened"
        )));
    }
    Ok(())
}

/// Builds the one diagnostic this module raises (`D-16`).
///
/// The per-platform `hint:` line AAP 0.6.1 fixes lives in `src/error.rs`; this function only picks
/// which of the three applies. It does not add an `error: ` prefix either — the process boundary
/// prints that, so a diagnostic can never end up with two.
fn no_webview_runtime(detail: impl Into<String>) -> MkslidesError {
    MkslidesError::NoWebviewRuntime {
        detail: detail.into(),
        guidance: PLATFORM_GUIDANCE,
    }
}

/// Creates the native window the WebView renders into.
///
/// The title is the static one for the reason the module header records. A failure here is `D-16`
/// like any other: to the user the windowing system is part of "the WebView runtime", and the
/// guidance line names what to install.
fn build_window(event_loop: &EventLoop<CustomEvent>) -> Result<Window, MkslidesError> {
    WindowBuilder::new()
        .with_title(WINDOW_TITLE)
        .with_inner_size(LogicalSize::new(WINDOW_WIDTH, WINDOW_HEIGHT))
        .build(event_loop)
        .map_err(|error| no_webview_runtime(error.to_string()))
}

/// Creates the WebView that serves the built site over the `mkslides` scheme (`FR-2`, `FR-11`).
///
/// The protocol handler captures the site root by value, so it is `'static` and captures nothing
/// else. The entry URL is passed as a string because `wry` 0.53.5 re-exports no URL type, and
/// because the handler reads only the request path, Windows' rewrite of that URL to
/// `http://mkslides.localhost/…` needs no second code path (AAP 0.9.3, `NFR-4`).
fn build_webview(window: &Window, site_dir: &Path) -> Result<WebView, MkslidesError> {
    let root = site_dir.to_path_buf();

    WebViewBuilder::new()
        .with_custom_protocol(PROTOCOL_SCHEME.to_owned(), move |_webview_id, request| {
            protocol::handle(root.as_path(), request)
        })
        .with_url(ENTRY_URL)
        .build(window)
        .map_err(|error| no_webview_runtime(error.to_string()))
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

/// The outcome of one rebuild: `build_site`'s `Result` with the error flattened to its user-facing
/// text, so it can travel from the worker thread to the loop without moving the typed error.
type RebuildResult = Result<BuildOutcome, String>;

/// Everything the event loop carries from one iteration to the next.
///
/// One instance lives for the whole loop, owned by the closure [`run`] hands to `tao`. The WebView
/// and the temporary site directory sit in `Option`s so the teardown path can take them and drop
/// them in the order the platform requires.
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
    /// The config as loaded at startup, cloned into each rebuild's options.
    config: Config,
    /// The config file that was loaded, when one was.
    config_file: Option<PathBuf>,
    /// The directory relative template and favicon paths resolve against.
    config_dir: Option<PathBuf>,
    /// `--strict`, applied to every rebuild.
    strict: bool,
    /// Whether rebuilds emit the live client (`FR-10`).
    live: bool,
    /// A rebuild is in flight.
    building: bool,
    /// A change arrived while a rebuild was in flight, so exactly one more run is owed.
    pending: bool,
    /// The teardown has run, which is what makes it idempotent.
    finished: bool,
}

impl Shell {
    /// Drains every finished rebuild, applies each, and starts the run that queued up behind it.
    fn drain(&mut self) {
        while let Ok(result) = self.results_rx.try_recv() {
            self.building = false;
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

    /// Starts one rebuild on a worker thread.
    ///
    /// The thread owns its copy of the build options and its own [`Diagnostics`] and reports on the
    /// channel, so the loop thread never blocks. Reporting takes two steps, in this order: the result
    /// goes on the channel, and the thread then wakes the loop with [`CustomEvent::Rebuilt`], because
    /// a loop with nothing else to do would otherwise not look at the channel again (`FR-12`). The
    /// site directory is not touched here or anywhere before the build succeeds: `build_site` renders
    /// every page in memory and commits afterwards (AAP 0.9.1, `PF-2`), which is what keeps the last
    /// good site on screen when the edit that triggered this rebuild does not render. Do not
    /// "optimise" that by emptying the site first.
    fn start_rebuild(&mut self) {
        let options = BuildOptions {
            input: self.input.clone(),
            site_dir: self.site_dir.clone(),
            config: self.config.clone(),
            config_file: self.config_file.clone(),
            config_dir: self.config_dir.clone(),
            live: self.live,
        };
        let strict = self.strict;
        let sender = self.results_tx.clone();
        // A clone, because the worker outlives this call: the handle that wakes the loop has to live
        // in the `Shell` so every rebuild after this one gets it too.
        let proxy = self.proxy.clone();
        self.building = true;

        let spawned = std::thread::Builder::new()
            .name("mkslides-rebuild".to_owned())
            .spawn(move || {
                let mut diagnostics = Diagnostics::new(strict);
                let result =
                    build_site(&options, &mut diagnostics).map_err(|error| error.to_string());
                // The receiver is gone only once the loop has ended, in which case the process is
                // already exiting and there is nothing left to report the result to.
                let _ = sender.send(result);
                // Result first, wake second, never the other way round: the drain at the top of the
                // iteration this wakes runs before the page is scripted, so it has to find the result
                // already on the channel. A loop that has ended is the only reason this can fail.
                let _ = proxy.send_event(CustomEvent::Rebuilt);
            });

        if let Err(error) = spawned {
            // A thread the OS refuses to start is reported exactly like a failed rebuild, so the
            // user sees the reason in the window instead of a preview that silently stops updating.
            self.building = false;
            self.apply(Err(format!("could not start the rebuild: {error}")));
        }
    }

    /// Applies a finished rebuild to the page: the only place anything scripts the WebView.
    ///
    /// Success clears the overlay and reloads, and the reload keeps the URL hash and therefore the
    /// current slide (`FR-12`, `FR-10`). Failure prints the diagnostic on `stderr` — the same text
    /// the terminal shows for a `build` — and paints it into the overlay over the intact page.
    fn apply(&mut self, result: RebuildResult) {
        let Some(webview) = self.webview.as_ref() else {
            return;
        };

        match result {
            Ok(_) => {
                // Silence on success: a rebuild happens on every save, and the reload is the
                // feedback. Warnings the rebuild emitted have already printed themselves.
                let _ = webview.evaluate_script(CLEAR_SCRIPT);
                let _ = webview.evaluate_script(RELOAD_SCRIPT);
            }
            Err(message) => {
                eprintln!("error: {message}");
                if let Some(script) = overlay_script(&message) {
                    let _ = webview.evaluate_script(&script);
                }
            }
        }
    }

    /// Removes the temporary site directory and exits the process with code `0` (`FR-2`).
    ///
    /// Called from both close paths — the window's own `CloseRequested` and the debug-build
    /// auto-close event — and idempotent, because a second close event can arrive before the loop
    /// ends. The WebView is dropped first, since the platform libraries require the web view to go
    /// before the window it renders into. Neither would be dropped otherwise: `run` ends the process
    /// rather than returning, so no destructor of the enclosing frame ever runs (AAP 0.3.2, 0.9.1).
    fn teardown(&mut self, control_flow: &mut ControlFlow) {
        if !self.finished {
            self.finished = true;
            drop(self.webview.take());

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
        }

        *control_flow = ControlFlow::Exit;
    }

    /// Sets the loop's flow control for the next iteration (`NFR-2`).
    ///
    /// While a rebuild is in flight the loop asks to wake every [`SETTLE_INTERVAL`] to look at the
    /// result channel again, but that deadline is a backstop and not what delivers a rebuild: the
    /// pinned `tao` Linux backend blocks when nothing is queued and never resumes on the deadline, so
    /// a finished build is announced with [`CustomEvent::Rebuilt`] rather than waited for. A user
    /// event is the only wake another thread can give this loop, and reusing [`CustomEvent::Changed`]
    /// to mean "a build finished" would make each build start the next one. With nothing in flight
    /// the loop blocks outright, which is what keeps an idle `serve` well inside its 1% CPU budget.
    fn settle(&self, control_flow: &mut ControlFlow) {
        *control_flow = if self.finished {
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
    // These cover the pure parts: the script payload the overlay is built from and the constants
    // that pin the live-client contract. Everything else here needs a window, a display and a
    // process that ends itself, which is `tests/webview_smoke.rs`'s job.

    use super::*;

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

    #[test]
    fn scripts_match_the_live_client_contract() {
        assert_eq!(CLEAR_SCRIPT, "window.__mkslidesClear()");
        assert_eq!(RELOAD_SCRIPT, "location.reload()");
        assert_eq!(ENTRY_URL, "mkslides://localhost/");
        assert_eq!(PROTOCOL_SCHEME, "mkslides");
    }

    #[test]
    fn platform_guidance_names_something_to_install() {
        // Whatever this host is, the hint must be one of the three sentences `src/error.rs` owns —
        // the one place AAP 0.6.1's wording lives.
        assert!([
            crate::error::WEBVIEW_GUIDANCE_LINUX,
            crate::error::WEBVIEW_GUIDANCE_MACOS,
            crate::error::WEBVIEW_GUIDANCE_WINDOWS,
        ]
        .contains(&PLATFORM_GUIDANCE));
    }

    #[test]
    fn a_webview_failure_is_d16_with_the_platform_hint() {
        let error = no_webview_runtime("cannot open display");
        assert!(matches!(error, MkslidesError::NoWebviewRuntime { .. }));
        assert_eq!(
            error.to_string(),
            format!("no WebView runtime: cannot open display\nhint: {PLATFORM_GUIDANCE}")
        );
        assert_eq!(error.exit_code(), 1);
    }
}
