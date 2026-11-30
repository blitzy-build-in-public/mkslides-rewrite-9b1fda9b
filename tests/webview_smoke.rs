//! Layer 3 of the acceptance suite: the preview window, its protocol and its hot reload (`AAP` 0.12.3).
//!
//! The twelve cases here prove **SC-1**'s browser half — `sc1_reveal_initialises` opens a window on
//! the built reference site and finds reveal.js initialised with its slides parsed, which is the
//! in-repo proof that a built deck renders (`AAP` 0.12.4) — and **SC-3** — the window opens on the
//! index page, follows a link into a deck, stays on the site's own scheme when a deck links outside
//! it, navigates, opens no listening socket, and the process exits `0` with its temporary site
//! directory removed when the window closes — and **SC-4** — an edit reloads the visible slide
//! within 2 s at p95 without losing the current slide, a real `serve` picks an edit up in its served
//! site within the same budget, including one written to a deck — or to a custom template the
//! configuration names outside the deck source `PATH` — while that `serve` is still starting up,
//! invalid front matter shows the in-window overlay and the fix clears it, and `--no-reload` starts
//! no watcher — plus `AAP` 0.4.9's row for a deck deleted while serving, whose window must end up on
//! the index page, and `D-17` of `AAP` 0.4.7: a `serve` whose watcher cannot start still opens its
//! window and exits `0`, under `--strict` too (0.4.8, `DR-19`) — while a `serve --strict` whose
//! initial build warns stops at that warning with no window opened at all (`D-6`, `AAP` 0.4.8).
//! `AAP` 0.12.4 states each case; 0.12.8 runs this file on the Ubuntu job only:
//! `xvfb-run -a cargo test --test webview_smoke -- --ignored --test-threads=1`.
//!
//! # Two mechanisms, because a window cannot be scripted from outside
//!
//! `preview::window::run` owns its own `tao` event loop, never returns and hands no `WebView` out
//! (`AAP` 0.9.1), so a *spawned* `serve` process cannot be scripted from here. Every case therefore
//! uses one of two mechanisms:
//!
//! * **Mechanism A — the compiled binary as a child process**, used by
//!   [`sc3_window_close_exits_zero_and_removes_temp_dir`], by the socket clause of
//!   [`sc3_window_opens_index_and_navigates`], by [`sc4_edit_reaches_the_served_site_end_to_end`],
//!   by [`sc4_edit_during_start_up_is_not_lost`], by the child part of
//!   [`sc4_no_reload_skips_watcher`], and by
//!   [`d17_watcher_unavailable_still_opens_the_window_under_strict`] and
//!   [`serve_strict_stops_at_a_front_matter_warning_without_opening_a_window`]. Only a separate
//!   process has an exit status, a temporary site directory of its own and an entry in the host's
//!   listening-socket table, and only a real `serve` runs the shipped watcher and its 200 ms
//!   debounce, which [`sc4_edit_reaches_the_served_site_end_to_end`] times by watching the page the
//!   child serves change.
//! * **Mechanism B — the in-process harness**, used by every scripted assertion. It builds the
//!   reference fixture with the library and drives one real `tao` window and `wry` WebView over
//!   `mkslides://localhost/`, created once and reused with a swapped site root, delegating every
//!   request to the production handler [`mkslides::preview::protocol::handle`], so the assertions run
//!   against the production protocol, the production payload and the production templates. The window
//!   lives on one process-global thread (see [`Host`]) because `tao` refuses to create an event loop
//!   anywhere but a thread it considers the main one, while `cargo test` runs every case on a spawned
//!   thread.
//!
//! Mechanism B reproduces `preview::window`'s only choreography — rebuild, then
//! `window.__mkslidesClear()`, then the payload `window::reload_script` builds for the rebuilt site
//! (`location.reload()` for a page the rebuild kept, the index page for a deck it deleted), or the
//! overlay call on failure — so the reload and overlay cases assert the same script sequence the
//! shipped window sends. What it does not reproduce is the loop around that choreography: the
//! `EventLoopProxy` hop, the worker thread a rebuild runs on, and the single-in-flight coalescing of
//! a change that arrives mid-rebuild (`pending` in `preview::window`). No scripted assertion here
//! isolates any of the three. A real child runs the hop and the worker inside the latency
//! [`sc4_edit_reaches_the_served_site_end_to_end`] measures; the coalescing needs a second change
//! inside one rebuild, and no case here produces one.
//!
//! # A machine without a display fails, it never skips
//!
//! Nothing here returns early when its environment is missing. A host with no windowing system makes
//! `tao` abort inside `gtk::init` with `Failed to initialize gtk backend!`, which this file catches
//! and re-raises as a failing case carrying that message and the platform's `D-16` guidance; a host
//! without `ss` fails the socket clause naming the command; a host without a WebView runtime fails
//! the first case that opens a window. On Linux the documented way to give the suite a display is
//! `xvfb-run -a`, which allocates a free one; `build`-only suites need no display at all.
//!
//! `--test-threads=1` is how CI runs this file, because the scripted cases share one real window and
//! the cases that inspect `serve`'s temporary directories must not see a sibling's. It stays a
//! convention rather than a correctness requirement: every case builds into its own [`TempDir`],
//! [`Harness`] holds an exclusive lock on the window for its whole run, and [`temp_dir_guard`]
//! serialises the cases that snapshot `serve`'s directories.

use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tao::dpi::LogicalSize;
use tao::event::Event;
use tao::event_loop::{
    ControlFlow, EventLoop, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget,
};
// The Unix extension that allows an event loop off the main thread; it only exists on the platforms
// whose backend has one, which is why the import is gated exactly as its use below is.
#[cfg(target_os = "linux")]
use tao::platform::unix::EventLoopBuilderExtUnix;
// The Linux window/WebView extension pair. The shipped window packs its WebView into the window's
// GTK box, and this suite drives the same construction so a case cannot pass on a path the product
// does not take; both traits exist on Unix platforms only, so both imports are gated as their use
// is (AAP 0.3.3, 0.6.1).
#[cfg(target_os = "linux")]
use tao::platform::unix::WindowExtUnix;
use tao::window::{Window, WindowBuilder};
use tempfile::TempDir;
#[cfg(target_os = "linux")]
use wry::WebViewBuilderExtUnix;
use wry::{PageLoadEvent, WebView, WebViewBuilder};

use mkslides::builder::{build_site, BuildOptions, BuildOutcome};
use mkslides::config::{self, Config};
use mkslides::error::{Diagnostics, MkslidesError};
use mkslides::preview::{protocol, TEMP_DIR_PREFIX, WATCH_DEBOUNCE};
use mkslides::watcher::{self, WatchHandle};

/// The committed reference fixture every case is built from (`AAP` 0.12.5).
const FIXTURE: &str = "tests/fixtures/reference";

/// The URL the preview window opens on; `/` is the site's `index.html` (`AAP` 0.9.3).
const ENTRY_URL: &str = "mkslides://localhost/";

/// The deck page the index links first, and the one every scripted case enters.
const ENTRY_DECK: &str = "mkslides://localhost/a.html";

/// The scheme the preview serves the site on (`FR-2`, `FR-11`).
const PROTOCOL: &str = "mkslides";

/// The `index.title` the fixture's `mkslides.yml` sets, which proves the window opened on the index.
const INDEX_TITLE: &str = "Reference";

/// The title a deck page takes from its first `# ` line (`FR-6`), which proves a link click
/// navigated into that deck.
const DECK_TITLE: &str = "Reference Deck A";

/// The overlay `templates/live.js` creates, looked up by the id the contract pins (`AAP` 0.9.3).
const OVERLAY_EXPRESSION: &str = "String(!!document.getElementById('__mkslides-error'))";

/// The visible slide's text, or `pending` while the document has no ready reveal.js instance.
///
/// A reload tears the document down, so a poll issued during one has to be able to answer "not yet"
/// instead of throwing; `location.reload()` keeps the URL hash, so the reloaded page comes back to
/// the same slide (`FR-12`).
const CURRENT_SLIDE_TEXT: &str = r#"(function () {
  try {
    if (typeof Reveal === "undefined" || !Reveal.isReady()) { return "pending"; }
    var slide = Reveal.getCurrentSlide();
    return slide ? String(slide.innerText || "") : "pending";
  } catch (error) { return "pending"; }
})()"#;

/// The script `preview::window` sends to reload the page after a good rebuild (`AAP` 0.9.3).
///
/// The reload keeps the URL hash, and with it the current slide (`FR-12`).
const RELOAD_SCRIPT: &str = "location.reload()";

/// The current slide as `h:v`, which is what the navigation and hash assertions compare.
const INDICES: &str = "Reveal.getIndices().h + ':' + Reveal.getIndices().v";

/// The horizontal index the reload case parks on: the fixture deck's fourth slide.
const RELOAD_SLIDE: usize = 3;

/// How many edits the reload case measures, one sample each (`AAP` 0.12.4).
const EDITS: usize = 20;

/// The reload budget the case asserts at p95 (`SC-4`).
const RELOAD_BUDGET: Duration = Duration::from_secs(2);

/// The interval every poll waits between attempts (`AAP` 0.12.4 fixes it for the latency case).
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// How long a page gets to reach `Reveal.isReady()` (`AAP` 0.12.4 allows about ten seconds).
const READY_TIMEOUT: Duration = Duration::from_secs(10);

/// How long the host thread gets to report that it built an event loop.
const HOST_START_TIMEOUT: Duration = Duration::from_secs(60);

/// How long one command to the host may take before the case gives up on it.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a reload may take to show its new text before the case fails instead of hanging.
const RELOAD_TIMEOUT: Duration = Duration::from_secs(20);

/// How long `serve` gets to build, open its window, close it and exit.
const SERVE_TIMEOUT: Duration = Duration::from_secs(180);

/// The delay `MKSLIDES_CLOSE_AFTER_MS` gives the teardown case before it closes its own window.
const CLOSE_AFTER_MS: u64 = 1_500;

/// The delay the socket clause allows, long enough to sample the table while the window is up.
const SOCKET_CLOSE_AFTER_MS: u64 = 5_000;

/// How long the socket clause lets the child settle after its site directory appears.
const SOCKET_SETTLE: Duration = Duration::from_secs(1);

/// The delay `MKSLIDES_CLOSE_AFTER_MS` gives the three cases that edit a source under a real `serve`.
///
/// Long enough for the initial build, one edit and the observation of what it did to the served
/// site, and short enough that no case sits on an idle window afterwards.
const EDIT_CLOSE_AFTER_MS: u64 = 10_000;

/// How long a serving child gets, once its page is on disk, before a case edits a source.
///
/// Every case that edits a source under a real `serve` waits this out, so that what it observes is
/// steady-state behaviour rather than the child's start-up: `serve` commits the initial build, builds
/// its event loop and arms its watcher before the window is created, and only the site directory and
/// the page inside it are visible from outside the child, so an edit written earlier is picked up by
/// the rebuild the start-up path schedules rather than by the watch the case is about.
///
/// Waiting it out is therefore about timing, never about safety: an edit written while `serve` is
/// still starting up is not lost, because `preview::serve` snapshots its sources across that interval
/// for the deck source tree, the config file and the custom templates the configuration names, and
/// [`sc4_edit_during_start_up_is_not_lost`] writes a deck edit and a template edit the instant the
/// page appears and requires both to reach the served page (`FR-12`).
const WATCH_ARM_SETTLE: Duration = Duration::from_secs(1);

/// How often the case that writes during `serve`'s start-up looks for the child's page (5 ms).
///
/// The instant that case must hit is the one at which the initial build has committed and the
/// watcher is not armed yet, which is hundreds of milliseconds of event-loop construction wide, so a
/// poll this fine keeps the write inside it without measuring the interval itself. Every other case
/// waits with [`POLL_INTERVAL`], which is the contract `AAP` 0.12.4 fixes for the latency case.
const START_UP_POLL_INTERVAL: Duration = Duration::from_millis(5);

/// The quiet period the `--no-reload` case waits before it asserts nothing changed (`AAP` 0.12.4).
const NO_RELOAD_SETTLE: Duration = Duration::from_millis(2_500);

/// How long the navigation case waits before it concludes a refused navigation did not happen.
///
/// The interval only has to outlast the click's dispatch and the policy decision behind it, which
/// are synchronous in the page's own event; a refusal produces nothing to poll for, since the
/// assertion is that the document and its URL are unchanged.
const NAVIGATION_SETTLE: Duration = Duration::from_millis(500);

/// The one window the harness opens: its title, and its size in logical pixels.
const WINDOW_TITLE: &str = "mkslides webview smoke";
const WINDOW_WIDTH: f64 = 1024.0;
const WINDOW_HEIGHT: f64 = 768.0;

/// The platform's `D-16` guidance line (`AAP` 0.6.1), taken from the module that owns its wording.
#[cfg(target_os = "linux")]
const WEBVIEW_GUIDANCE: &str = mkslides::error::WEBVIEW_GUIDANCE_LINUX;

/// The platform's `D-16` guidance line (`AAP` 0.6.1), taken from the module that owns its wording.
#[cfg(target_os = "macos")]
const WEBVIEW_GUIDANCE: &str = mkslides::error::WEBVIEW_GUIDANCE_MACOS;

/// The platform's `D-16` guidance line (`AAP` 0.6.1), taken from the module that owns its wording.
#[cfg(target_os = "windows")]
const WEBVIEW_GUIDANCE: &str = mkslides::error::WEBVIEW_GUIDANCE_WINDOWS;

/// The platform's `D-16` guidance line (`AAP` 0.6.1), taken from the module that owns its wording.
///
/// `wry` serves any other target through WebKitGTK, so the Linux sentence is the one that helps.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
const WEBVIEW_GUIDANCE: &str = mkslides::error::WEBVIEW_GUIDANCE_LINUX;

/// The Linux `D-16` sentence of `AAP` 0.6.1, written out as a literal here on purpose.
///
/// Exactly as `tests/cli.rs` pins the same sentence: a suite that compared only against the binary's
/// own constant would keep passing if that constant and the contract drifted together, and the
/// wording is the product's contract with its user. The two copies are held to each other by
/// [`same_bytes`], which fails this target's compilation the moment either one drifts.
#[cfg(target_os = "linux")]
const WEBVIEW_GUIDANCE_CONTRACT: &str =
    "install libwebkit2gtk-4.1-0 and libgtk-3-0 (Debian/Ubuntu) or webkit2gtk4.1 and gtk3 (Fedora)";

/// The macOS `D-16` sentence of `AAP` 0.6.1, written out as a literal here on purpose.
#[cfg(target_os = "macos")]
const WEBVIEW_GUIDANCE_CONTRACT: &str = "macOS 11 or newer is required";

/// The Windows `D-16` sentence of `AAP` 0.6.1, written out as a literal here on purpose.
#[cfg(target_os = "windows")]
const WEBVIEW_GUIDANCE_CONTRACT: &str = "install the Microsoft Edge WebView2 Evergreen Runtime";

/// The Linux `D-16` sentence, for a platform `NFR-5` does not name and `wry` serves through
/// WebKitGTK, written out as a literal here on purpose.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
const WEBVIEW_GUIDANCE_CONTRACT: &str =
    "install libwebkit2gtk-4.1-0 and libgtk-3-0 (Debian/Ubuntu) or webkit2gtk4.1 and gtk3 (Fedora)";

/// Compares two strings byte for byte in a `const` context.
///
/// String equality is not a `const fn` operation on the declared MSRV, so the bytes are walked
/// directly. This runs at compile time only, serving the assertion below.
const fn same_bytes(left: &str, right: &str) -> bool {
    let (left, right) = (left.as_bytes(), right.as_bytes());
    if left.len() != right.len() {
        return false;
    }
    let mut index = 0;
    while index < left.len() {
        if left[index] != right[index] {
            return false;
        }
        index += 1;
    }
    true
}

/// Fails the compilation of this target if either copy of the `D-16` guidance drifts (`AAP` 0.6.1).
///
/// What it protects is the only thing this suite's `D-16` failure message is worth: that the
/// sentence it prints is the contract's, not merely whatever the binary happens to carry. Without
/// it a change to the wording in `mkslides::error` would move the message and the constant it comes
/// from together and this suite would print the drifted sentence without a word.
const _: () = assert!(
    same_bytes(WEBVIEW_GUIDANCE, WEBVIEW_GUIDANCE_CONTRACT),
    "the D-16 guidance sentence this suite prints has drifted from the AAP 0.6.1 contract wording"
);

/// A copy of the reference fixture in a [`TempDir`] of its own, so no case writes into the repository.
///
/// The copy is binary-safe: `img/pic.png` is a real PNG and the asset-copy step is part of every
/// build, so a text-only copy would corrupt it.
fn fixture_copy() -> TempDir {
    let workspace = TempDir::new()
        .unwrap_or_else(|error| panic!("a temporary directory for the fixture copy: {error}"));
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE);
    copy_tree(&source, workspace.path());
    workspace
}

/// Copies `from` into `to` recursively, leaving the source untouched.
fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to)
        .unwrap_or_else(|error| panic!("cannot create {}: {error}", to.display()));
    let entries = fs::read_dir(from)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", from.display()));
    for entry in entries {
        let entry = entry.unwrap_or_else(|error| panic!("cannot read {}: {error}", from.display()));
        let source = entry.path();
        let destination = to.join(entry.file_name());
        if entry
            .file_type()
            .unwrap_or_else(|error| panic!("cannot stat {}: {error}", source.display()))
            .is_dir()
        {
            copy_tree(&source, &destination);
        } else {
            fs::copy(&source, &destination).unwrap_or_else(|error| {
                panic!(
                    "cannot copy {} to {}: {error}",
                    source.display(),
                    destination.display()
                )
            });
        }
    }
}

/// A site directory inside `workspace`, which every case keeps separate from its sources.
fn site_dir(workspace: &TempDir) -> PathBuf {
    workspace.path().join("site")
}

/// The [`BuildOptions`] a run over `input` into `site` uses.
///
/// `src/cli.rs` resolves the config file against the working directory and passes the pair on; a
/// case has no working directory of its own, so the fixture's `mkslides.yml` is resolved against
/// `input` instead, which is the same file a `serve` started there reads (`PF-4`).
fn options_for(input: &Path, site: &Path, live: bool) -> Result<BuildOptions, MkslidesError> {
    let root = if input.is_file() {
        input
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
    } else {
        input.to_path_buf()
    };
    let candidate = root.join(config::DEFAULT_CONFIG_FILE);
    let config_file = candidate.is_file().then_some(candidate);
    let (config, config_dir) = match &config_file {
        Some(path) => config::load(Some(path.as_path()))?,
        None => (Config::default(), None),
    };
    Ok(BuildOptions {
        input: input.to_path_buf(),
        site_dir: site.to_path_buf(),
        config,
        config_file,
        config_dir,
        live,
    })
}

/// Builds `input` into `site`, returning the outcome or the typed diagnostic unchanged.
///
/// The `Result` is handed back rather than unwrapped so a case can assert a *failed* rebuild — that
/// is what the overlay case triggers on purpose — as well as a successful one.
fn build(input: &Path, site: &Path, live: bool) -> Result<BuildOutcome, MkslidesError> {
    let options = options_for(input, site, live)?;
    let mut diagnostics = Diagnostics::new(false);
    build_site(&options, &mut diagnostics)
}

/// Arms the watcher `serve` arms, over the same [`watcher::WatchSpec`], and hands back its
/// notifications.
///
/// The spec is the one `src/preview/mod.rs` builds — the paths the initial build reported, the deck
/// source `PATH` and the site dir — so a case armed with it watches exactly what the shipped command
/// watches (`FR-12`). The debounce is [`WATCH_DEBOUNCE`], the value that same call site passes, so a
/// case that waits on this receiver waits exactly as long as `serve` waits before it rebuilds
/// (`FR-12`). The callback only forwards on a channel: what a real notification triggers — the
/// rebuild, the clear and the reload — stays with the case, which is what keeps the measurement
/// honest without giving the harness a second event loop.
///
/// The handle has to outlive every wait, because dropping it stops the watcher and joins its thread
/// (`FR-12`).
fn watch(spec: &watcher::WatchSpec) -> (WatchHandle, mpsc::Receiver<()>) {
    let (changes, notifications) = mpsc::channel();
    let handle = watcher::spawn(spec, WATCH_DEBOUNCE, move || {
        // The receiver is gone only once the case has finished and dropped it, which leaves nothing
        // to deliver and nothing to report.
        let _ = changes.send(());
    })
    .unwrap_or_else(|error| panic!("the watcher `serve` would arm could not start: {error}"));
    (handle, notifications)
}

/// Writes `body` to `path`, creating the directories above it.
fn write(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .unwrap_or_else(|error| panic!("cannot create {}: {error}", parent.display()));
    }
    fs::write(path, body)
        .unwrap_or_else(|error| panic!("cannot write {}: {error}", path.display()));
}

/// A four-slide deck whose last slide carries `fourth_slide`, so a reload has somewhere to land.
///
/// Four horizontal sections keep index 3 in existence, which is the slide the reload case parks on
/// and then looks for after every reload. No vertical separator appears, so `h` alone identifies a
/// slide.
fn deck(fourth_slide: &str) -> String {
    format!(
        "# Reference Deck A\n\n\
         The first slide, so the deck has a title and a slide before the last one.\n\n\
         ---\n\n\
         ## Second slide\n\nAnother slide the reload never lands on.\n\n\
         ---\n\n\
         ## Third slide\n\n\
         A third slide, so the deck is longer than the position the reload must preserve.\n\n\
         ---\n\n\
         ## Fourth slide\n\n{fourth_slide}\n"
    )
}

/// A custom deck template whose page carries `marker`, so a page rendered from it is recognisable.
///
/// It is the file `slides.template` names in the fixture
/// [`fixture_with_template_beside_the_config`] builds, and it embeds the deck's Markdown the way the
/// embedded template does (AAP 0.9.3), so the deck's own text still reaches the page and a case can
/// tell the two sources apart by the text each one contributes. Its name is not `.html.j2`, so no
/// auto-escaping applies to what it emits; every value it prints is a marker or the Markdown itself.
fn custom_deck_template(marker: &str) -> String {
    const TEMPLATE: &str = "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\">\
                            <title>{{ title }}</title></head><body><p>CUSTOM-TEMPLATE</p>\
                            <section data-markdown><textarea data-template>{{ markdown }}\
                            </textarea></section></body></html>\n";
    TEMPLATE.replace("CUSTOM-TEMPLATE", marker)
}

/// A fixture copy whose decks sit one level below the config file and the custom template it names.
///
/// Returns the workspace, the directory `serve` is started in — the default `PATH`, so the deck
/// source tree — and the template file. The config file and the template therefore sit at
/// `../mkslides.yml` and `../tpl/slide.j2` from the child's working directory, which is what makes
/// the template genuinely outside the deck source tree: `slides.template` resolves against the config
/// file's directory (AAP 0.4.1), and no walk of `PATH` reaches that directory (`FR-12`). The returned
/// workspace owns every file, so it has to outlive the case.
fn fixture_with_template_beside_the_config(template_marker: &str) -> (TempDir, PathBuf, PathBuf) {
    let fixture = fixture_copy();
    let root = fixture.path().to_path_buf();
    let input = root.join("src");
    fs::create_dir_all(&input)
        .unwrap_or_else(|error| panic!("cannot create {}: {error}", input.display()));
    for name in ["a.md", "b.md", "img", "sub"] {
        let from = root.join(name);
        let to = input.join(name);
        fs::rename(&from, &to).unwrap_or_else(|error| {
            panic!(
                "cannot move {} to {}: {error}",
                from.display(),
                to.display()
            )
        });
    }
    write(
        &root.join(config::DEFAULT_CONFIG_FILE),
        "index:\n  title: Reference\nslides:\n  template: tpl/slide.j2\n",
    );
    let template = root.join("tpl").join("slide.j2");
    write(&template, &custom_deck_template(template_marker));
    (fixture, input, template)
}

/// The script `preview::window` builds to paint `message` into the overlay (`AAP` 0.9.3).
///
/// The message reaches the page as a `serde_json` string literal and never as interpolated
/// JavaScript, exactly as `src/preview/window.rs` writes it for a failed rebuild, so a diagnostic
/// containing a quote, a backslash or a newline cannot terminate the literal.
fn overlay_script(message: &str) -> String {
    let literal = serde_json::to_string(message)
        .unwrap_or_else(|error| panic!("a rebuild diagnostic encodes as JSON: {error}"));
    format!("window.__mkslidesError({literal})")
}

/// The names under the host's `std::env::temp_dir()` that a `serve` could have created (`AAP` 0.9.1).
///
/// [`TEMP_DIR_PREFIX`] is the contract this matches. Every `serve` on the machine writes its site
/// directory into that one shared directory, so an entry here says nothing about which process
/// created it: the set serves a **positive** identification only — searching the entries that were
/// not there before for the page this run wrote ([`served_site_dir`]) — where a foreign entry costs
/// nothing. A **negative** assertion ("no directory survived the run") cannot use it, because a
/// process of another suite or agent would land in the same difference; that assertion reads
/// [`serve_temp_dirs_in`] over a namespace only the run can write into (`AAP` 0.12.4).
fn serve_temp_dirs() -> BTreeSet<String> {
    serve_temp_dirs_in(&std::env::temp_dir())
}

/// The names under `root` that a `serve` could have created (`AAP` 0.9.1, 0.12.4).
///
/// [`TEMP_DIR_PREFIX`] is the contract this matches. `root` is the host's temp directory for the
/// positive identification above, and a private namespace of the teardown case's own for the
/// negative one — only there is a difference between two snapshots attributable to the run.
fn serve_temp_dirs_in(root: &Path) -> BTreeSet<String> {
    let entries = fs::read_dir(root)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", root.display()));
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.starts_with(TEMP_DIR_PREFIX))
        .collect()
}

/// Serialises every case that starts a `serve` child and reads the directory it makes.
///
/// [`await_serve_window`] and [`served_site_dir`] read the *host's* temp directory, where a sibling
/// case's `serve` adds an entry of its own: without the guard that entry could satisfy the wait for
/// this child's directory and the marker search would walk a sibling's site. The teardown case does
/// not share that hazard — its child writes into a namespace of its own (`AAP` 0.12.4) — and still
/// takes the guard so every case that starts a `serve` child does so in one order, which is
/// what keeps `--test-threads=1` a convention rather than a requirement here.
fn temp_dir_guard() -> MutexGuard<'static, ()> {
    static GUARD: Mutex<()> = Mutex::new(());
    GUARD.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The `mkslides serve` command a Mechanism A case runs in `dir`, with the auto-close hook armed.
///
/// Mechanism A needs the child's pid, which is why this builds a `std::process::Command` rather than
/// going through `assert_cmd`: the socket clause attributes listening sockets by pid and assert_cmd
/// keeps its `Child` private. `dir` is the child's working directory, so `PATH` defaults to it and
/// its `mkslides.yml` is the config file it reads (`PF-4`). `extra_args` are appended to `serve`,
/// which is how a case runs the option under test — `--no-reload` here — instead of a build that
/// only resembles it.
fn serve_command(dir: &Path, close_after_ms: u64, extra_args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_mkslides"));
    command
        .arg("serve")
        .args(extra_args)
        .current_dir(dir)
        .env("MKSLIDES_CLOSE_AFTER_MS", close_after_ms.to_string())
        .stdin(Stdio::null())
        .stderr(Stdio::piped());
    command
}

/// A spawned `serve` child that kills and reaps its process when the case lets it go.
///
/// `std::process::Child` owns a process but not its lifetime: its `Drop` neither kills nor waits, so a
/// panic anywhere between a spawn and the reap that follows it would leave the preview process running
/// until the debug-only `MKSLIDES_CLOSE_AFTER_MS` hook closed its window, and indefinitely in a build
/// without that hook. Every Mechanism A spawn returns this guard instead, so the child is reaped on the
/// path where the assertions pass and on the path where one of them panics alike, and nothing here
/// depends on the hook for cleanup. The hook keeps its own purpose: it is what makes the child close
/// its window so `wait_for_exit` can observe the exit code this suite asserts (`AAP` 0.9.1, 0.12.4).
///
/// The `Child` is one deref away, so every helper that takes `&mut Child` — [`wait_for_exit`],
/// [`take_stderr`], [`await_serve_window_in`], [`served_site_dir`], [`await_served_text`] — keeps its
/// signature and its call sites.
struct ServeChild {
    /// The process this guard owns until it is dropped.
    child: Child,
}

impl Deref for ServeChild {
    /// The process, so a helper that takes `&mut Child` reaches it without unwrapping the guard.
    type Target = Child;

    fn deref(&self) -> &Child {
        &self.child
    }
}

impl DerefMut for ServeChild {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.child
    }
}

/// Kills and reaps the child, whichever way the case that owns it ended.
///
/// Doing this after a completed [`wait_for_exit`] is harmless: `std` keeps the exit status it has
/// already collected and issues no signal for a process it has reaped — measured on the declared
/// toolchain, where `kill()` there returns `Ok(())` and the pid is gone — so a pid the kernel may have
/// handed to another process is never at risk, and `wait()` reports the status it already holds. What
/// this covers is the other path, where the case panicked before its reap and the pid still belongs to
/// a live preview process.
impl Drop for ServeChild {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Spawns `command` for a case whose working directory is `dir`, naming `dir` if it cannot start.
///
/// The returned [`ServeChild`] reaps the process when the case ends, whether it ended on an assertion
/// or on a panic, so a case never has to reach its own kill to stop the child it started.
fn spawn_command(mut command: Command, dir: &Path) -> ServeChild {
    let child = command.spawn().unwrap_or_else(|error| {
        panic!(
            "cannot start {} serve in {}: {error}",
            env!("CARGO_BIN_EXE_mkslides"),
            dir.display()
        )
    });
    ServeChild { child }
}

/// Spawns `mkslides serve` in `dir` with the debug-build auto-close hook armed.
///
/// The child inherits the harness environment, so it resolves `std::env::temp_dir()` exactly as the
/// harness does — normally the host's shared temp directory, which is why no case may assert a
/// *negative* over [`serve_temp_dirs`]; [`spawn_serve_confined_to`] is the variant for that one.
///
/// The returned [`ServeChild`] reaps the process when the case ends or panics, so the auto-close hook
/// decides only when the child closes its own window — what `wait_for_exit` observes — and never
/// whether a child a failed case left behind is stopped.
fn spawn_serve(dir: &Path, close_after_ms: u64, extra_args: &[&str]) -> ServeChild {
    spawn_command(serve_command(dir, close_after_ms, extra_args), dir)
}

/// Spawns the same `serve` as [`spawn_serve`], with its temp directory confined to `namespace`.
///
/// `std::env::temp_dir()` consults `TMPDIR`, `TEMP` and `TMP` — on Unix the first of them — so a
/// child given all three creates its site directory inside `namespace` and nowhere else, which is
/// what lets a case snapshot that namespace and assert that no directory of its own survived the run
/// (`AAP` 0.12.4). Only the teardown case needs it: every other case identifies its own child's
/// directory by a marker only this run writes, so a foreign entry in the shared temp directory
/// cannot mislead it.
///
/// The returned [`ServeChild`] reaps the process when the case ends or panics, exactly as
/// [`spawn_serve`]'s does.
fn spawn_serve_confined_to(
    namespace: &Path,
    dir: &Path,
    close_after_ms: u64,
    extra_args: &[&str],
) -> ServeChild {
    let mut command = serve_command(dir, close_after_ms, extra_args);
    command
        .env("TMPDIR", namespace)
        .env("TEMP", namespace)
        .env("TMP", namespace);
    spawn_command(command, dir)
}

/// Waits for `child` to end, failing the case — after stopping the child — if it outlives `timeout`.
///
/// The exit status and whatever the child printed on `stderr` come back together, because a
/// non-zero status is only actionable with the diagnostic that caused it.
fn wait_for_exit(child: &mut Child, timeout: Duration) -> (std::process::ExitStatus, String) {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return (status, take_stderr(child)),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("the preview process was still running after {timeout:?}");
                }
                thread::sleep(POLL_INTERVAL);
            }
            Err(error) => panic!("cannot wait for the preview process: {error}"),
        }
    }
}

/// Reads whatever the child has written on `stderr` so far.
fn take_stderr(child: &mut Child) -> String {
    let mut text = String::new();
    if let Some(mut errors) = child.stderr.take() {
        let _ = errors.read_to_string(&mut text);
    }
    text
}

/// Waits until `serve` has built its site into `root` and opened its window.
///
/// `serve` creates its temporary site directory before the build and enters the window loop after it,
/// so a directory under `root` that was not there before is the earliest moment at which the window
/// can be up. `root` is the host's shared temp directory for [`await_serve_window`], and a private
/// namespace when the wait also has to prove that the child really did create its directory there:
/// the teardown case makes this call against its own namespace, so a child that ignored `TMPDIR`
/// fails here instead of leaving a later assertion with nothing to watch (`AAP` 0.12.4). A `serve`
/// that exits instead is a failure here rather than something to wait out, and a host with no
/// WebView runtime exits immediately with `D-16` — which is exactly the diagnostic this reports.
fn await_serve_window_in(
    root: &Path,
    child: &mut Child,
    baseline: &BTreeSet<String>,
    timeout: Duration,
) {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let stderr = take_stderr(child);
                panic!(
                    "`mkslides serve` exited with {status} before its window opened; stderr: {stderr}"
                );
            }
            Ok(None) => {}
            Err(error) => panic!("cannot wait for the preview process: {error}"),
        }
        if serve_temp_dirs_in(root)
            .difference(baseline)
            .next()
            .is_some()
        {
            return;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("`mkslides serve` opened no preview window within {timeout:?}");
        }
        thread::sleep(POLL_INTERVAL);
    }
}

/// Waits until `serve` has built its site under the host's temp directory and opened its window.
fn await_serve_window(child: &mut Child, baseline: &BTreeSet<String>, timeout: Duration) {
    await_serve_window_in(&std::env::temp_dir(), child, baseline, timeout);
}

/// A text no other run of a case can produce, so a served page that carries it is this run's.
///
/// Two suites share the host and both spawn `serve`, whose site directories are named from one
/// prefix; a marker built from this process's id and the clock is how a case finds the directory its
/// own child built rather than a neighbour's.
fn unique_text(label: &str) -> String {
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("mkslides-smoke-{label}-{}-{epoch}", std::process::id())
}

/// The temporary site directory `child` built, found by the `marker` its served `a.html` carries.
///
/// `serve` names its directory with [`TEMP_DIR_PREFIX`] under `std::env::temp_dir()` and builds into
/// it before it enters the window loop, so the directory is one of the entries that were not there
/// before the child started. `marker` says which of them is this child's: the site directories of
/// other `serve` processes on the host look alike, and only the page inside tells them apart.
fn served_site_dir(
    child: &mut Child,
    baseline: &BTreeSet<String>,
    marker: &str,
    timeout: Duration,
) -> PathBuf {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let stderr = take_stderr(child);
                panic!(
                    "`mkslides serve` exited with {status} before it served a page carrying \
                     {marker:?}; stderr: {stderr}"
                );
            }
            Ok(None) => {}
            Err(error) => panic!("cannot wait for the preview process: {error}"),
        }
        for name in serve_temp_dirs().difference(baseline) {
            let candidate = std::env::temp_dir().join(name);
            let page = fs::read_to_string(candidate.join("a.html"));
            if page.is_ok_and(|page| page.contains(marker)) {
                return candidate;
            }
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("`mkslides serve` served no page carrying {marker:?} within {timeout:?}");
        }
        thread::sleep(POLL_INTERVAL);
    }
}

/// Waits until the file `name` in the site `serve` serves carries `wanted`, and returns its text.
///
/// Each attempt is a plain read, so a page that does not exist yet or is being replaced by a rebuild
/// answers "not yet" rather than failing. A child that exits first is a failure here rather than
/// something to wait out, and a deadline is mandatory so a `serve` that never rebuilds fails instead
/// of hanging the suite.
fn await_served_text(
    child: &mut Child,
    site: &Path,
    name: &str,
    wanted: &str,
    timeout: Duration,
) -> String {
    let path = site.join(name);
    let deadline = Instant::now() + timeout;
    let mut last = String::new();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let stderr = take_stderr(child);
                panic!(
                    "`mkslides serve` exited with {status} before {} carried {wanted:?}; stderr: \
                     {stderr}",
                    path.display()
                );
            }
            Ok(None) => {}
            Err(error) => panic!("cannot wait for the preview process: {error}"),
        }
        if let Ok(text) = fs::read_to_string(&path) {
            if text.contains(wanted) {
                return text;
            }
            last = text;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "{} did not carry {wanted:?} within {timeout:?}; it last held {} bytes",
                path.display(),
                last.len()
            );
        }
        thread::sleep(POLL_INTERVAL);
    }
}

/// A `serve` child caught at the instant its initial site reaches disk (`FR-12`).
///
/// That instant opens the one interval in which nothing is watching: the initial build has committed
/// the site and the watcher is not armed yet, so a write made now produces no filesystem event and
/// only `preview::serve`'s snapshot comparison can carry it to the served page. Each window owns a
/// fresh fixture in which the custom template `slides.template` names sits outside the deck source
/// `PATH` ([`fixture_with_template_beside_the_config`]), so a window can be used to write to either
/// half of that snapshot and see whether the served page follows.
struct StartUpWindow {
    /// The fixture copy the child reads; held for the child's whole run because it owns the sources.
    _workspace: TempDir,
    /// The running child, owned through a guard that reaps it once this window is dropped.
    child: ServeChild,
    /// The deck source `PATH` — the child's working directory, with `-f ../mkslides.yml` beside it.
    input: PathBuf,
    /// The custom template `slides.template` names, resolved outside `input` (`AAP` 0.4.1).
    template: PathBuf,
    /// The temporary site directory the child built, holding its `index.html` and `a.html`.
    site: PathBuf,
}

impl StartUpWindow {
    /// Starts `serve` over a fresh fixture and returns at the instant its `a.html` is on disk.
    ///
    /// `deck_marker` is written into `a.md` and `template_marker` into the custom template before the
    /// child starts, so the site directory this returns is provably the one this child built, rendered
    /// through the configured template rather than the embedded one. The page is looked for at
    /// [`START_UP_POLL_INTERVAL`] with no [`WATCH_ARM_SETTLE`], which is what leaves the caller's write
    /// inside the unwatched interval instead of past it.
    fn open(deck_marker: &str, template_marker: &str) -> Self {
        let (workspace, input, template) = fixture_with_template_beside_the_config(template_marker);
        write(&input.join("a.md"), &deck(deck_marker));

        let before = serve_temp_dirs();
        // The config file is named one level above the child's working directory, which is the
        // directory `slides.template` resolves against, so the template it names stays outside the
        // source `PATH` the child is given (`AAP` 0.4.1).
        let mut child = spawn_serve(&input, EDIT_CLOSE_AFTER_MS, &["-f", "../mkslides.yml"]);

        let deadline = Instant::now() + SERVE_TIMEOUT;
        let site = loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let stderr = take_stderr(&mut child);
                    panic!(
                        "`mkslides serve` exited with {status} before its site was on disk; \
                         stderr: {stderr}"
                    );
                }
                Ok(None) => {}
                Err(error) => panic!("cannot wait for the preview process: {error}"),
            }
            let found = serve_temp_dirs()
                .difference(&before)
                .map(|name| std::env::temp_dir().join(name))
                .find(|candidate| {
                    candidate.join("index.html").exists()
                        && fs::read_to_string(candidate.join("a.html")).is_ok_and(|page| {
                            page.contains(deck_marker) && page.contains(template_marker)
                        })
                });
            if let Some(site) = found {
                break site;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!(
                    "`mkslides serve` put no page carrying {deck_marker:?} rendered through the \
                     template carrying {template_marker:?} on disk within {SERVE_TIMEOUT:?}"
                );
            }
            thread::sleep(START_UP_POLL_INTERVAL);
        };

        Self {
            _workspace: workspace,
            child,
            input,
            template,
            site,
        }
    }

    /// Writes `body` to this window's deck `a.md`, inside the source tree the snapshot walks.
    fn write_deck(&self, body: &str) {
        write(&self.input.join("a.md"), body);
    }

    /// Rewrites this window's custom template so a page rendered from it carries `marker`.
    fn write_template(&self, marker: &str) {
        write(&self.template, &custom_deck_template(marker));
    }

    /// Waits for the served `a.html` to carry `wanted`, then for the child to exit `0` on its close.
    ///
    /// A write that was lost leaves the page without `wanted`, so this fails the case with the path
    /// and the text it was waiting for. The child is consumed here because the workspace and its
    /// window are done with once the assertion has been made, and its guard reaps the process as it
    /// goes — after this reap, or instead of it if the assertion above panicked.
    fn await_page_and_exit(mut self, wanted: &str) -> String {
        let page = await_served_text(
            &mut self.child,
            &self.site,
            "a.html",
            wanted,
            RELOAD_TIMEOUT,
        );
        let (status, stderr) = wait_for_exit(&mut self.child, SERVE_TIMEOUT);
        assert!(
            status.success(),
            "the preview process must exit 0 when its window closes, got {status}; stderr: {stderr}"
        );
        page
    }
}

/// The listening TCP sockets on this host, one line each, with the program that owns them.
///
/// Sampled with `ss -ltnH` before and after the child starts (`AAP` 0.12.4), plus `-p` so that a
/// listening socket can be attributed to the preview process instead of to any other process on a
/// machine that runs dozens of builds at once.
#[cfg(target_os = "linux")]
fn listening_sockets() -> Vec<String> {
    let output = Command::new("ss")
        .args(["-l", "-t", "-n", "-H", "-p"])
        .output()
        .unwrap_or_else(|error| {
            panic!("cannot run `ss -ltnH -p`, which the no-listening-socket clause needs: {error}")
        });
    assert!(
        output.status.success(),
        "`ss -ltnH -p` failed with {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Asserts that `serve` opened no listening socket (`FR-2`, `NFR-4`, `DR-10`).
///
/// The table is sampled before the child starts and again while its window is up, so a socket that
/// appeared and disappeared between the samples could not hide: the child's own lines are searched
/// for by pid in both snapshots.
#[cfg(target_os = "linux")]
fn assert_serve_opens_no_listening_socket(fixture: &Path) {
    let _serialised = temp_dir_guard();
    let dirs_before = serve_temp_dirs();
    let sockets_before = listening_sockets();
    let mut child = spawn_serve(fixture, SOCKET_CLOSE_AFTER_MS, &[]);
    let pid = child.id();

    // The initial build has to finish before the event loop starts, so the window being up is the
    // earliest moment at which the process could already have been listening.
    await_serve_window(&mut child, &dirs_before, SERVE_TIMEOUT);
    thread::sleep(SOCKET_SETTLE);
    let sockets_during = listening_sockets();

    let owner = format!("pid={pid},");
    let owned: Vec<&String> = sockets_before
        .iter()
        .chain(sockets_during.iter())
        .filter(|line| line.contains(&owner))
        .collect();
    assert!(
        owned.is_empty(),
        "`ss -ltnH` must show no listening socket for the preview process (FR-2, NFR-4), \
         but pid {pid} owns {owned:?}"
    );

    let (status, stderr) = wait_for_exit(&mut child, SERVE_TIMEOUT);
    assert!(
        status.success(),
        "the preview process must exit 0 when its window closes, got {status}; stderr: {stderr}"
    );
}

/// Asserts that a real `serve --no-reload` serves a site with no live client and leaves it alone when
/// a source changes (`AAP` 0.4.1, 0.12.4).
///
/// The temporary-directory guard is held for this run only, so the caller can take the window lock
/// afterwards: [`sc3_window_opens_index_and_navigates`] takes those two the other way round, and no
/// case may wait for both.
fn assert_no_reload_child_ignores_edits(input: &Path) {
    let _serialised = temp_dir_guard();
    let marker = unique_text("no-reload-owner");
    write(&input.join("a.md"), &deck(&marker));

    let before = serve_temp_dirs();
    let mut child = spawn_serve(input, EDIT_CLOSE_AFTER_MS, &["--no-reload"]);
    await_serve_window(&mut child, &before, SERVE_TIMEOUT);
    let served = served_site_dir(&mut child, &before, &marker, SERVE_TIMEOUT);
    // The served page is on disk before the child has finished starting up, so give it the same
    // settle the end-to-end case does: what this part observes is what the child does after that.
    thread::sleep(WATCH_ARM_SETTLE);

    let live_client = served.join("__mkslides").join("live.js");
    assert!(
        !live_client.exists(),
        "`serve --no-reload` must serve a site without the live client (FR-10), but {} exists",
        live_client.display()
    );
    let original = await_served_text(&mut child, &served, "a.html", &marker, SERVE_TIMEOUT);

    write(&input.join("a.md"), &deck(&unique_text("no-reload-edit")));
    thread::sleep(NO_RELOAD_SETTLE);

    let page = served.join("a.html");
    let after = fs::read_to_string(&page)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", page.display()));
    assert_eq!(
        original, after,
        "`serve --no-reload` starts no watcher (AAP 0.4.1), so an edit must leave the page it serves \
         byte for byte as it was"
    );
    assert!(
        !live_client.exists(),
        "`serve --no-reload` must still serve no live client after an edit, but {} exists",
        live_client.display()
    );

    let (status, stderr) = wait_for_exit(&mut child, SERVE_TIMEOUT);
    assert!(
        status.success(),
        "`serve --no-reload` must exit 0 when its window closes (FR-2), got {status}; stderr: \
         {stderr}"
    );
}

/// One request from a case's thread to the thread that owns the window (Mechanism B).
enum HostCommand {
    /// Replace the open page with a window whose protocol handler serves `root`.
    Open {
        /// The site directory the `mkslides` scheme serves.
        root: PathBuf,
        /// Signalled once the entry page has finished loading.
        ///
        /// wry queues an evaluation issued before the first document commits and runs it without a
        /// callback, so a case has to wait for this signal before it scripts anything.
        loaded: Sender<()>,
        /// Where the host reports whether the window and the WebView could be created.
        reply: Sender<Result<(), String>>,
    },
    /// Navigate the open page.
    Load {
        /// The URL to load, always on the `mkslides` scheme.
        url: String,
        /// Signalled once the new document has finished loading.
        ///
        /// Without it a case would script whichever document is still live, which is the previous
        /// one until the navigation commits.
        loaded: Sender<()>,
        /// Where the host reports a load it could not start.
        reply: Sender<Result<(), String>>,
    },
    /// Evaluate a script and report wry's JSON encoding of its result.
    Eval {
        /// The script to run.
        script: String,
        /// Where the page's result comes back.
        reply: Sender<Result<String, String>>,
    },
    /// Reload the open page the way `preview::window` does, and report when the new document loads.
    Reload {
        /// The payload `preview::window` sends: `location.reload()`, or the page-list test
        /// `mkslides::preview::window::reload_script` builds, which navigates to the index instead
        /// when the rebuild deleted the page the window is on.
        script: String,
        /// Signalled once the reloaded document has finished loading.
        loaded: Sender<()>,
        /// Where the host reports a reload it could not start.
        reply: Sender<Result<(), String>>,
    },
    /// Evaluate a script for its effect, without waiting for a result.
    ///
    /// Used for the clear-and-reload pair, whose effect the following poll asserts: a reload
    /// replaces the document the callback belongs to, so there is no result left to report. Commands
    /// travel over one queue, so a `Run` is applied before the `Reload` that follows it.
    Run {
        /// The script to run.
        script: String,
    },
}

/// The thread that owns the preview window, and the way to hand it work.
///
/// One host exists per process (`tao` and GDK keep process-global state, and only one thread can own
/// it), so every case in this file drives the same window sequentially. [`Harness`] holds the lock
/// for its whole run, which keeps `--test-threads=1` a convention rather than a requirement.
struct Host {
    /// The channel to the host thread's event loop.
    proxy: EventLoopProxy<HostCommand>,
    /// Held by the [`Harness`] of the case that is driving the window.
    exclusive: Mutex<()>,
}

impl Host {
    /// The process's harness host, started on first use.
    fn global() -> Result<&'static Host, String> {
        static HOST: OnceLock<Result<Host, String>> = OnceLock::new();
        HOST.get_or_init(Host::start).as_ref().map_err(Clone::clone)
    }

    /// Starts the host thread and waits until it owns an event loop.
    fn start() -> Result<Host, String> {
        let (ready_tx, ready_rx) = mpsc::channel();
        thread::Builder::new()
            .name("mkslides-smoke-host".to_owned())
            .spawn(move || run_host(&ready_tx))
            .map_err(|error| format!("the preview host thread could not start: {error}"))?;
        let proxy = ready_rx
            .recv_timeout(HOST_START_TIMEOUT)
            .map_err(|error| format!("the preview host did not report an event loop: {error}"))??;
        Ok(Host {
            proxy,
            exclusive: Mutex::new(()),
        })
    }

    /// Hands one command to the host thread, waking its event loop.
    fn send(&self, command: HostCommand) {
        if let Err(closed) = self.proxy.send_event(command) {
            panic!("the preview host has ended, so no page can be driven: {closed}");
        }
    }
}

/// The process's harness host, or a failure carrying the platform's `D-16` text.
fn host() -> &'static Host {
    Host::global().unwrap_or_else(|detail| {
        panic!(
            "error: no WebView runtime: {detail}\n{WEBVIEW_GUIDANCE}\n\
             note: this suite needs a display and a WebView runtime — on Linux run it as \
             `xvfb-run -a cargo test --test webview_smoke -- --ignored --test-threads=1`"
        )
    })
}

/// Builds the typed event loop the host thread owns, or panics the way `tao` does.
fn build_event_loop() -> EventLoop<HostCommand> {
    let mut builder = EventLoopBuilder::<HostCommand>::with_user_event();
    // `tao` asserts that an event loop is created on the process main thread, and `cargo test` runs
    // every case on a thread of its own; the Unix extension is the sanctioned way to allow it, and
    // the loop then initialises GTK on this thread, which is the thread that opens and drops every
    // window and therefore the only thread that ever touches GTK or WebKit.
    #[cfg(target_os = "linux")]
    builder.with_any_thread(true);
    builder.build()
}

/// Runs on the host thread: reports its event loop, then owns it until the process ends.
///
/// `tao`'s `run` never returns, so this thread is deliberately never joined: the host lives exactly
/// as long as the test process, and every window it created is dropped with it.
fn run_host(ready: &Sender<Result<EventLoopProxy<HostCommand>, String>>) {
    let event_loop = match std::panic::catch_unwind(build_event_loop) {
        Ok(event_loop) => event_loop,
        Err(payload) => {
            // `tao` aborts inside `gtk::init` with a panicking `expect` on a host with no windowing
            // system; catching it here turns that into the failing case `D-16` describes.
            let _ = ready.send(Err(panic_message(payload.as_ref())));
            return;
        }
    };
    if ready.send(Ok(event_loop.create_proxy())).is_err() {
        return;
    }

    let mut shell = Shell::default();
    event_loop.run(move |event, target, control_flow| {
        // The window must not burn CPU while it waits: a command arrives as a user event, which
        // wakes the loop, and WebKit's own sources wake it while a page loads (`NFR-2`).
        *control_flow = ControlFlow::Wait;
        if let Event::UserEvent(command) = event {
            shell.handle(command, target);
        }
    });
}

/// Recovers the message a caught panic carried, for the case that has to report it.
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        return (*text).to_owned();
    }
    if let Some(text) = payload.downcast_ref::<String>() {
        return text.clone();
    }
    "the windowing system could not be initialised".to_owned()
}

/// The one window and WebView the harness owns, plus the state an `Open` swaps.
///
/// The page is created once and reused by every case, deliberately: dropping a `tao` window and its
/// `wry` WebView while the same event loop keeps running destroys X11 resources that loop still
/// refers to, which the server reports as `BadWindow` and which takes the whole test process down.
/// Reloading a swapped root gives each case a fresh document without destroying anything.
struct Shell {
    /// The page, created by the first `Open` and kept for the life of the process.
    page: Option<Page>,
    /// The site directory the `mkslides` handler serves; an `Open` replaces the path in place.
    root: Arc<Mutex<PathBuf>>,
    /// One-shot senders waiting for the page's next finished load.
    loads: Arc<Mutex<Vec<Sender<()>>>>,
    /// A counter that makes every entry URL unique, so WebKit cannot answer one case's entry page
    /// from a document it loaded for another.
    opens: u64,
}

impl Default for Shell {
    fn default() -> Self {
        Shell {
            page: None,
            root: Arc::new(Mutex::new(PathBuf::new())),
            loads: Arc::new(Mutex::new(Vec::new())),
            opens: 0,
        }
    }
}

/// The window and the WebView it renders, created together and kept together.
struct Page {
    /// The only handle that may script the page.
    webview: WebView,
    /// The window the page renders into, dropped after the WebView because it is declared after it.
    _window: Window,
}

impl Shell {
    /// Applies one command from a case's thread.
    fn handle(&mut self, command: HostCommand, target: &EventLoopWindowTarget<HostCommand>) {
        match command {
            HostCommand::Open {
                root,
                loaded,
                reply,
            } => {
                let _ = reply.send(self.open(root, loaded, target));
            }
            HostCommand::Load { url, loaded, reply } => {
                let _ = reply.send(self.load(&url, loaded));
            }
            HostCommand::Reload {
                script,
                loaded,
                reply,
            } => {
                let _ = reply.send(self.reload(&script, loaded));
            }
            HostCommand::Eval { script, reply } => self.eval(&script, reply),
            HostCommand::Run { script } => {
                if let Some(page) = self.page.as_ref() {
                    let _ = page.webview.evaluate_script(&script);
                }
            }
        }
    }

    /// Runs `script` in the page and reports wry's JSON encoding of the result.
    ///
    /// wry answers every evaluation, with an empty string when the script threw, so a case that polls
    /// a page which is still loading sees an answer rather than a lost callback.
    fn eval(&self, script: &str, reply: Sender<Result<String, String>>) {
        let Some(page) = self.page.as_ref() else {
            let _ = reply.send(Err("no page is open".to_owned()));
            return;
        };
        let answer = reply.clone();
        if let Err(error) = page
            .webview
            .evaluate_script_with_callback(script, move |value| {
                let _ = answer.send(Ok(value));
            })
        {
            let _ = reply.send(Err(format!("`{script}` could not be evaluated: {error}")));
        }
    }

    /// Serves `root` from now on and loads its entry page.
    ///
    /// `loaded` is registered before the load starts and answered by that load's finished event; a
    /// signal can only be delivered from this thread, so registering first is enough to be sure the
    /// answer belongs to this load.
    fn open(
        &mut self,
        root: PathBuf,
        loaded: Sender<()>,
        target: &EventLoopWindowTarget<HostCommand>,
    ) -> Result<(), String> {
        *self.root.lock().unwrap_or_else(PoisonError::into_inner) = root;
        self.loads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(loaded);
        // A unique query keeps WebKit's cache from answering this case's entry page with the
        // document another case loaded, while the path the handler maps stays `/` (AAP 0.9.3).
        self.opens += 1;
        let url = format!("{ENTRY_URL}?open={}", self.opens);

        match self.page.as_ref() {
            Some(page) => page
                .webview
                .load_url(&url)
                .map_err(|error| format!("{url} could not be loaded: {error}")),
            None => self.create(target, &url),
        }
    }

    /// Loads `url` and registers `loaded` for the finished event of that load.
    ///
    /// The registration happens before the navigation starts and on this thread, so the answer can
    /// only belong to this load.
    fn load(&self, url: &str, loaded: Sender<()>) -> Result<(), String> {
        let Some(page) = self.page.as_ref() else {
            return Err("no page is open".to_owned());
        };
        self.loads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(loaded);
        page.webview
            .load_url(url)
            .map_err(|error| format!("loading {url} failed: {error}"))
    }

    /// Evaluates `script` — the payload `preview::window` sends — and registers `loaded` for the
    /// finished event of the document it produces.
    ///
    /// The registration happens before the payload runs and on this thread, so the answer belongs to
    /// this reload. A fire-and-forget reload would leave a navigation in flight past the end of the
    /// case that started it, and that navigation would then land on the next case's page.
    fn reload(&self, script: &str, loaded: Sender<()>) -> Result<(), String> {
        let Some(page) = self.page.as_ref() else {
            return Err("no page is open".to_owned());
        };
        self.loads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(loaded);
        page.webview
            .evaluate_script(script)
            .map_err(|error| format!("{script} could not be evaluated: {error}"))
    }

    /// Creates the one window and WebView, serving [`Shell::root`] through the production handler.
    fn create(
        &mut self,
        target: &EventLoopWindowTarget<HostCommand>,
        url: &str,
    ) -> Result<(), String> {
        let window = WindowBuilder::new()
            .with_title(WINDOW_TITLE)
            .with_inner_size(LogicalSize::new(WINDOW_WIDTH, WINDOW_HEIGHT))
            .build(target)
            .map_err(|error| format!("the preview window could not be created: {error}"))?;

        // The production handler, so a request path, a 404 and a `Content-Type` are the ones the
        // shipped window serves. The root is behind a lock rather than captured by value so the same
        // page can serve a different site for the next case without being destroyed.
        let root = Arc::clone(&self.root);
        let loads = Arc::clone(&self.loads);
        let builder = WebViewBuilder::new()
            .with_custom_protocol(PROTOCOL.to_owned(), move |_id, request| {
                let root = root.lock().unwrap_or_else(PoisonError::into_inner).clone();
                protocol::handle(root.as_path(), request)
            })
            // The shipped navigation policy, so a case observes the same refusals the product makes
            // and the window cannot leave the pages the protocol above serves (`NFR-4`, AAP 0.3.2).
            .with_navigation_handler(|target: String| {
                mkslides::preview::window::allows_navigation(&target)
            })
            .with_url(url)
            .with_on_page_load_handler(move |event, _url| {
                // Only the finished event is reported: an evaluation issued after `Committed` can
                // still be queued, but one issued after `Finished` always reports its result.
                if let PageLoadEvent::Finished = event {
                    let waiting: Vec<Sender<()>> = loads
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .drain(..)
                        .collect();
                    for sender in waiting {
                        let _ = sender.send(());
                    }
                }
            });

        // The shipped construction, so the cases exercise the path the product takes: on Linux the
        // WebView is packed into the window's own GTK box (the one `tao` adds to every window it
        // builds), which is what lets the preview run under Wayland as well as X11; on the other
        // targets the generic `build` is the documented one (AAP 0.3.3, 0.6.1).
        #[cfg(target_os = "linux")]
        let built = match window.default_vbox() {
            Some(container) => builder.build_gtk(container),
            None => builder.build_gtk(window.gtk_window()),
        };
        #[cfg(not(target_os = "linux"))]
        let built = builder.build(&window);

        let webview =
            built.map_err(|error| format!("the WebView could not be created: {error}"))?;

        self.page = Some(Page {
            webview,
            _window: window,
        });
        Ok(())
    }
}

/// A case's handle on the preview window: every script it runs goes through the host thread.
struct Harness {
    /// The host the commands travel over.
    owner: &'static Host,
    /// Held for the case's whole run, so two cases can never interleave on the one window.
    _exclusive: MutexGuard<'static, ()>,
}

impl Harness {
    /// Opens a window serving `site` on `mkslides://localhost/` and waits for the entry page.
    fn open(site: &Path) -> Harness {
        let owner = host();
        let exclusive = owner
            .exclusive
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (loaded_tx, loaded_rx) = mpsc::channel();
        let (reply, answer) = mpsc::channel();
        owner.send(HostCommand::Open {
            root: site.to_path_buf(),
            loaded: loaded_tx,
            reply,
        });
        match answer.recv_timeout(ANSWER_TIMEOUT) {
            Ok(Ok(())) => {}
            Ok(Err(detail)) => {
                panic!("error: no WebView runtime: {detail}\n{WEBVIEW_GUIDANCE}")
            }
            Err(error) => panic!("the preview page never opened: {error}"),
        }
        match loaded_rx.recv_timeout(ANSWER_TIMEOUT) {
            Ok(()) => Harness {
                owner,
                _exclusive: exclusive,
            },
            Err(error) => panic!("{ENTRY_URL} never finished loading: {error}"),
        }
    }

    /// Navigates the open page and waits until the new document has loaded.
    fn load(&self, url: &str) {
        let (loaded_tx, loaded_rx) = mpsc::channel();
        let (reply, answer) = mpsc::channel();
        self.owner.send(HostCommand::Load {
            url: url.to_owned(),
            loaded: loaded_tx,
            reply,
        });
        match answer.recv_timeout(ANSWER_TIMEOUT) {
            Ok(Ok(())) => {}
            Ok(Err(detail)) => panic!("{detail}"),
            Err(error) => panic!("loading {url} was never acknowledged: {error}"),
        }
        match loaded_rx.recv_timeout(ANSWER_TIMEOUT) {
            Ok(()) => {}
            Err(error) => panic!("{url} never finished loading: {error}"),
        }
    }

    /// Evaluates `script` and returns wry's JSON encoding of its result.
    fn json(&self, script: &str) -> String {
        let (reply, answer) = mpsc::channel();
        self.owner.send(HostCommand::Eval {
            script: script.to_owned(),
            reply,
        });
        match answer.recv_timeout(ANSWER_TIMEOUT) {
            Ok(Ok(value)) => value,
            Ok(Err(detail)) => panic!("{detail}"),
            Err(error) => panic!("`{script}` was never answered: {error}"),
        }
    }

    /// Evaluates `script` and returns the text it produced.
    ///
    /// wry serialises every result as JSON, so a string arrives quoted while a number or `true` does
    /// not; both spellings come back as the text the page produced.
    fn text(&self, script: &str) -> String {
        let raw = self.json(script);
        let decoded = serde_json::from_str::<String>(&raw);
        decoded.unwrap_or(raw)
    }

    /// Evaluates `script` for its effect, without waiting for a result.
    fn run(&self, script: &str) {
        self.owner.send(HostCommand::Run {
            script: script.to_owned(),
        });
    }

    /// Reloads the page and waits until the reloaded document has loaded.
    fn reload(&self) {
        self.reload_with(RELOAD_SCRIPT);
    }

    /// Sends `script` — `preview::window`'s payload — and waits for the document it produces.
    ///
    /// [`mkslides::preview::window::reload_script`] reloads the current page or, when the rebuild
    /// deleted it, navigates to the index, so a case has to wait for whichever document the payload
    /// produced rather than for a reload: both end in a finished load of the page the window ends on.
    fn reload_with(&self, script: &str) {
        let (loaded_tx, loaded_rx) = mpsc::channel();
        let (reply, answer) = mpsc::channel();
        self.owner.send(HostCommand::Reload {
            script: script.to_owned(),
            loaded: loaded_tx,
            reply,
        });
        match answer.recv_timeout(ANSWER_TIMEOUT) {
            Ok(Ok(())) => {}
            Ok(Err(detail)) => panic!("{detail}"),
            Err(error) => panic!("{script} was never acknowledged: {error}"),
        }
        match loaded_rx.recv_timeout(ANSWER_TIMEOUT) {
            Ok(()) => {}
            Err(error) => panic!("the page {script} produced never finished loading: {error}"),
        }
    }

    /// Waits until the open page has a ready reveal.js instance.
    fn ready(&self) {
        self.wait_until(
            "Reveal.isReady()",
            "typeof Reveal !== 'undefined' && Reveal.isReady()",
            READY_TIMEOUT,
            |value| value == "true",
        );
    }

    /// Polls `script` every [`POLL_INTERVAL`] until `accept` takes its value.
    ///
    /// A deadline is mandatory: a smoke test that waits forever is worse than one that fails, and the
    /// failure has to name the script that never satisfied the case.
    fn wait_until(
        &self,
        what: &str,
        script: &str,
        timeout: Duration,
        accept: impl Fn(&str) -> bool,
    ) -> String {
        let deadline = Instant::now() + timeout;
        loop {
            let value = self.text(script);
            if accept(&value) {
                return value;
            }
            if Instant::now() >= deadline {
                panic!(
                    "{what} was still {value:?} after {timeout:?}: `{script}` never satisfied it"
                );
            }
            thread::sleep(POLL_INTERVAL);
        }
    }
}

/// A temporary directory for one case's site, named in the failure it cannot happen.
fn workspace() -> TempDir {
    TempDir::new().unwrap_or_else(|error| panic!("a temporary directory for the site: {error}"))
}

/// The in-repo proof that a built site renders: a real window, real reveal.js, real slides.
///
/// `tests/e2e_reference.rs` proves the site's *structure* without a display; this is the case that
/// proves the page, its embedded payload and the Markdown inside `<textarea data-template>` actually
/// produce a reveal.js deck in a browser engine (`SC-1`'s second half, `AAP` 0.12.4).
///
/// Needs a display and a WebView runtime, and on Linux a display server: run it with
/// `xvfb-run -a cargo test --test webview_smoke -- --ignored --test-threads=1`.
#[test]
#[ignore]
fn sc1_reveal_initialises() {
    let fixture = fixture_copy();
    let input = fixture.path().to_path_buf();
    let workspace = workspace();
    let site = site_dir(&workspace);
    build(&input, &site, true).unwrap_or_else(|error| {
        panic!("the reference site must build before it is previewed: {error}")
    });

    let page = Harness::open(&site);
    // The window opens on the index page, which is a plain list; reveal.js runs on a deck page, so
    // the case enters one the way a reader would (`AAP` 0.9.4).
    page.load(ENTRY_DECK);
    page.ready();

    assert_eq!(
        page.text("document.title"),
        DECK_TITLE,
        "the deck page must carry its own title from the Markdown"
    );
    let total = page.text("Reveal.getTotalSlides()");
    let total: u64 = total
        .parse()
        .unwrap_or_else(|error| panic!("Reveal.getTotalSlides() returned {total:?}: {error}"));
    assert!(
        total > 0,
        "reveal.js must find the deck's slides in the embedded Markdown, but it reports {total}"
    );
}

/// The window stays on the surface the `mkslides` protocol serves, and an in-site link still
/// navigates (`NFR-4`, `AAP` 0.3.2, 0.9.4).
///
/// A deck's Markdown can carry any link, so a `file:` target would load a document the protocol never
/// served — the build user's own files — inside the one WebView that has the `mkslides` protocol
/// registered. The case clicks such a link and requires the document and its URL to stay put, then
/// clicks a link to another page of the site and requires the window to follow it: the policy
/// refuses what would leave the site and refuses nothing else.
///
/// Needs a display and a WebView runtime, and on Linux a display server: run it with
/// `xvfb-run -a cargo test --test webview_smoke -- --ignored --test-threads=1`.
#[test]
#[ignore]
fn sc3_navigation_stays_on_the_site_scheme() {
    let workspace = workspace();
    let site = site_dir(&workspace);
    write(
        &site.join("index.html"),
        "<!DOCTYPE html>\n<html><body>\
         <a id=\"outside\" href=\"file:///etc/passwd\">x</a>\
         <a id=\"inside\" href=\"/inside.html\">y</a>\
         </body></html>",
    );
    write(
        &site.join("inside.html"),
        "<!DOCTYPE html>\n<html><body>inside</body></html>",
    );

    let page = Harness::open(&site);
    let entry = page.text("location.href");

    // The refused navigation: the page the protocol served is still the one on screen.
    page.run("document.getElementById('outside').click()");
    thread::sleep(NAVIGATION_SETTLE);
    assert_eq!(
        page.text("location.href"),
        entry,
        "a `file:` link must not navigate the window off the site's own scheme"
    );
    assert_eq!(
        page.text("String(!!document.getElementById('outside'))"),
        "true",
        "the refused navigation left the document that carried the link in place"
    );

    // The accepted one: a link to a page of the site still navigates the window.
    page.run("document.getElementById('inside').click()");
    page.wait_until(
        "the in-site page the link names",
        "location.pathname",
        READY_TIMEOUT,
        |value| value == "/inside.html",
    );
}

/// `SC-3`: the window opens on the index, follows a link into a deck, navigates, and the process
/// behind it opens no listening socket.
///
/// The scripted half is Mechanism B; the socket half is Mechanism A, because only the child process
/// has a pid that the host's listening-socket table can be searched for (`AAP` 0.12.4).
///
/// Needs a display and a WebView runtime, and on Linux a display server: run it with
/// `xvfb-run -a cargo test --test webview_smoke -- --ignored --test-threads=1`.
#[test]
#[ignore]
fn sc3_window_opens_index_and_navigates() {
    let fixture = fixture_copy();
    let input = fixture.path().to_path_buf();
    let workspace = workspace();
    let site = site_dir(&workspace);
    build(&input, &site, true).unwrap_or_else(|error| {
        panic!("the reference site must build before it is previewed: {error}")
    });

    let page = Harness::open(&site);
    // The window opened on the index page: the fixture's `index.title`, and one link per deck.
    page.wait_until("the index page", "document.title", READY_TIMEOUT, |value| {
        value == INDEX_TITLE
    });
    assert_eq!(
        page.text("document.querySelectorAll('ul a').length"),
        "3",
        "the index lists the fixture's three decks in discovery order"
    );
    assert_eq!(
        page.text("document.querySelector('ul a').getAttribute('href')"),
        "a.html",
        "the first link is the first deck, relative to the site root"
    );

    // SC-3's other half: no listening socket, from a process of its own.
    #[cfg(target_os = "linux")]
    assert_serve_opens_no_listening_socket(fixture.path());

    // Following that link is what opens a deck: a real navigation through the `mkslides` scheme.
    page.run("document.querySelector('ul a').click()");
    page.wait_until(
        "the deck page the index links",
        "document.title",
        READY_TIMEOUT,
        |value| value == DECK_TITLE,
    );
    page.ready();

    // `a.md`'s first horizontal slide has a vertical child, so park on the last of them: `Reveal.next()`
    // then crosses horizontally and `h` — not only `v` — changes, which is what this case asserts.
    page.run("Reveal.slide(0, 1)");
    page.wait_until(
        "the first vertical slide",
        INDICES,
        READY_TIMEOUT,
        |value| value == "0:1",
    );
    page.run("Reveal.next()");
    let moved = page.wait_until(
        "Reveal.next() to move the deck",
        INDICES,
        READY_TIMEOUT,
        |value| value != "0:1",
    );
    assert_eq!(
        moved, "1:0",
        "Reveal.next() must advance exactly one horizontal slide"
    );
}

/// `SC-3`'s teardown: `serve` exits `0` when its window closes and removes its temporary site dir.
///
/// Mechanism A only. The teardown cannot rely on a destructor — `tao`'s `run` never returns, so the
/// process leaves from inside the event loop (`AAP` 0.9.1) — which means a process that closes its
/// own window through `MKSLIDES_CLOSE_AFTER_MS` is the only way to observe it at all.
///
/// The child's `std::env::temp_dir()` is a [`TempDir`] of this case's own, handed to it through
/// `TMPDIR`, `TEMP` and `TMP`, so the two snapshots this asserts between can only differ by a
/// directory the run itself created (`AAP` 0.12.4). The host's shared temp directory holds the site
/// directory of every other `serve` on the machine, and an entry another process adds there says
/// nothing about this teardown. The child's directory appears in the namespace before its window
/// opens, which this waits for, so a child that ignored the namespace fails here rather than leaving
/// the teardown assertion with nothing to see.
///
/// Needs a display and a WebView runtime, and on Linux a display server: run it with
/// `xvfb-run -a cargo test --test webview_smoke -- --ignored --test-threads=1`.
#[test]
#[ignore]
fn sc3_window_close_exits_zero_and_removes_temp_dir() {
    let _serialised = temp_dir_guard();
    let fixture = fixture_copy();
    let namespace = TempDir::new()
        .unwrap_or_else(|error| panic!("a temp namespace only this run can write to: {error}"));
    let before = serve_temp_dirs_in(namespace.path());
    assert!(
        before.is_empty(),
        "the child's temp namespace must start empty, but it already holds {before:?}"
    );

    let started = Instant::now();
    let mut child = spawn_serve_confined_to(namespace.path(), fixture.path(), CLOSE_AFTER_MS, &[]);
    await_serve_window_in(namespace.path(), &mut child, &before, SERVE_TIMEOUT);
    let (status, stderr) = wait_for_exit(&mut child, SERVE_TIMEOUT);
    let elapsed = started.elapsed();

    assert!(
        status.success(),
        "`serve` must exit 0 when its window closes (FR-2), got {status}; stderr: {stderr}"
    );
    // The window cannot have been closed before the hook fired, so a run shorter than the delay
    // left through some other path and proves nothing about the teardown.
    assert!(
        elapsed >= Duration::from_millis(CLOSE_AFTER_MS),
        "`serve` returned after {elapsed:?}, before the window could have closed; stderr: {stderr}"
    );

    let after = serve_temp_dirs_in(namespace.path());
    let leaked: Vec<&String> = after.difference(&before).collect();
    assert!(
        leaked.is_empty(),
        "the temporary site dir must be removed before the process exits (FR-2), but {leaked:?} \
         survived a run that exited 0"
    );
}

/// `SC-4`: an edit reaches the visible slide within 2 s at p95 and the reload keeps the slide.
///
/// # What one sample spans
///
/// A sample is timed from the completion of the write to `a.md` to the moment the open page shows
/// the new text, and the sequence between those two points is the shipped one: the production
/// watcher, [`mkslides::watcher::spawn`], armed over the paths the initial build reported
/// ([`BuildOutcome::watch_paths`]) and debounced by [`WATCH_DEBOUNCE`], which is the 200 ms
/// `src/preview/mod.rs` passes; then the rebuild that notification triggers, then
/// `window.__mkslidesClear()`, then `location.reload()` (`FR-12`, `AAP` 0.9.3). The debounce is
/// inside every sample, so the budget is asserted against the wait the shipped command imposes and
/// not against a rebuild alone.
///
/// # What one sample does not span
///
/// The `EventLoopProxy` hop that carries a notification into `preview::window`'s loop, and the
/// hand-off of each rebuild to the worker thread that loop starts. The rebuild itself is inside the
/// sample — this case runs it inline — but neither the hop nor the hand-off is, because
/// `preview::window::run` owns an event loop that never returns.
/// [`sc4_edit_reaches_the_served_site_end_to_end`] covers the whole chain by timing a real `serve`
/// child's served page instead of the page this case drives.
///
/// The single-in-flight coalescing of a change that arrives mid-rebuild (`pending` in
/// `preview::window`) needs a second change inside one rebuild, and no case here produces one: this
/// case waits each rebuild out before it writes the next, which is what makes twenty samples twenty
/// clean measurements.
///
/// Needs a display and a WebView runtime, and on Linux a display server: run it with
/// `xvfb-run -a cargo test --test webview_smoke -- --ignored --test-threads=1`.
#[test]
#[ignore]
fn sc4_reload_latency_p95_and_hash_preserved() {
    let fixture = fixture_copy();
    let input = fixture.path().to_path_buf();
    let workspace = workspace();
    let site = site_dir(&workspace);
    let outcome = build(&input, &site, true).unwrap_or_else(|error| {
        panic!("the reference site must build before it is previewed: {error}")
    });
    // Armed over what `serve` itself watches — the reported paths, the deck source and the site dir,
    // as `src/preview/mod.rs` builds it — before the first edit, so a sample can only end once the
    // production watcher has reported the write it belongs to.
    let spec = watcher::WatchSpec {
        tracked: outcome.watch_paths.clone(),
        source: input.clone(),
        site_dir: Some(site.clone()),
    };
    let (_watch, changes) = watch(&spec);

    let page = Harness::open(&site);
    page.load(ENTRY_DECK);
    page.ready();

    // Park on the fourth slide. The reload has to come back to it, which is what the `history: true`
    // default and the URL hash are for (`FR-12`, DR-21).
    page.run(&format!("Reveal.slide({RELOAD_SLIDE}, 0)"));
    let parked = format!("{RELOAD_SLIDE}:0");
    page.wait_until("the parked slide", INDICES, READY_TIMEOUT, |value| {
        value == parked
    });

    let mut samples: Vec<Duration> = Vec::with_capacity(EDITS);
    for edit in 0..EDITS {
        // A batch from the edit before this one can still be on its way. One debounce is the longest
        // it can be late by, so waiting that out and dropping whatever arrived keeps a stale
        // notification from ending this sample before its own rebuild has started.
        thread::sleep(WATCH_DEBOUNCE);
        while changes.try_recv().is_ok() {}

        // Every edit carries a text no earlier page holds, so "the new text is visible" cannot be
        // satisfied by the page the reload replaced.
        let sentinel = format!("mkslides-smoke-edit-{edit}");
        write(&input.join("a.md"), &deck(&sentinel));
        let written = Instant::now();

        // The shipped debounce, inside the sample: a write the watcher never reports is a failure
        // naming the edit, not a reload the case waits out and times as if it had happened.
        if let Err(error) = changes.recv_timeout(RELOAD_TIMEOUT) {
            panic!(
                "edit {edit} did not reach the watcher within {RELOAD_TIMEOUT:?}: {error}; the \
                 shipped command would never have rebuilt it"
            );
        }

        build(&input, &site, true)
            .unwrap_or_else(|error| panic!("edit {edit} must build: {error}"));
        page.run("window.__mkslidesClear()");
        page.reload();
        page.wait_until(
            &format!("edit {edit} to reach the visible slide"),
            CURRENT_SLIDE_TEXT,
            RELOAD_TIMEOUT,
            |value| value.contains(&sentinel),
        );
        samples.push(written.elapsed());

        page.wait_until(
            &format!("edit {edit} to keep slide {RELOAD_SLIDE}"),
            INDICES,
            RELOAD_TIMEOUT,
            |value| value == parked,
        );
    }

    samples.sort();
    // Nearest rank: 95% of 20 samples is the 19th smallest, so one slow outlier cannot pass the case
    // and one fast one cannot hide a systematic regression.
    let rank = (EDITS * 95).div_ceil(100);
    let p95 = samples[rank - 1];
    assert!(
        p95 <= RELOAD_BUDGET,
        "the p95 reload latency must stay within {RELOAD_BUDGET:?} (SC-4), but the {rank}th of {} \
         samples took {p95:?}; all samples, sorted: {samples:?}",
        samples.len()
    );
}

/// `AAP` 0.4.9, "Markdown file deleted while serving": the window reloads to the index page.
///
/// The failure this case exists for is that a bare `location.reload()` on the deck being viewed asks
/// the custom protocol for a page the rebuilt site no longer has, so the window shows the protocol's
/// `404 Not Found` body instead of the index page the row requires. The case builds the reference
/// fixture, opens `a.html` and parks on its fourth slide, then performs the two rebuilds the
/// production loop performs and sends the payload `preview::window::reload_script` builds for the
/// rebuilt site, reading the resulting `location.pathname` back through the harness (Mechanism B).
///
/// Both halves of the row are asserted. A rebuild that keeps the deck being viewed leaves the window
/// on the same page, with the same URL hash and the same slide (`FR-12`, `AAP` 0.9.3), and a rebuild
/// that deletes it leaves the window on the index page — the page `/` maps to (`AAP` 0.9.3, `FR-9`).
///
/// Needs a display and a WebView runtime, and on Linux a display server: run it with
/// `xvfb-run -a cargo test --test webview_smoke -- --ignored --test-threads=1`.
#[test]
#[ignore]
fn sc4_deleted_deck_reloads_to_the_index() {
    let fixture = fixture_copy();
    let input = fixture.path().to_path_buf();
    let workspace = workspace();
    let site = site_dir(&workspace);
    build(&input, &site, true).unwrap_or_else(|error| {
        panic!("the reference site must build before it is previewed: {error}")
    });

    let page = Harness::open(&site);
    page.load(ENTRY_DECK);
    page.ready();
    // Park on the fourth slide: the surviving half then proves the URL hash — and with it the current
    // slide — survives the payload's reload (`FR-12`, DR-21).
    page.run(&format!("Reveal.slide({RELOAD_SLIDE}, 0)"));
    let parked = format!("{RELOAD_SLIDE}:0");
    page.wait_until("the parked slide", INDICES, READY_TIMEOUT, |value| {
        value == parked
    });
    let hash = page.text("location.hash");
    assert!(
        !hash.is_empty(),
        "reveal.js must record the current slide in the URL hash before the reload is asserted"
    );

    // First half: a rebuild that keeps the deck being viewed. `b.md` is another deck of the fixture,
    // so `a.html` is still in the rebuilt site and the payload has to reload it in place.
    fs::remove_file(input.join("b.md")).expect("the fixture's second deck is removable");
    build(&input, &site, true).unwrap_or_else(|error| panic!("the rebuild must succeed: {error}"));
    assert!(
        !site.join("b.html").exists(),
        "the rebuild must drop the page of the deck that was deleted"
    );

    page.reload_with(&mkslides::preview::window::reload_script(&site));

    let kept_path = page.text("location.pathname");
    assert_eq!(
        kept_path, "/a.html",
        "a page the rebuild kept must be reloaded in place, not replaced by the index"
    );
    page.ready();
    assert_eq!(
        page.text("document.title"),
        DECK_TITLE,
        "the window must still be showing the deck it was showing"
    );
    let kept_hash = page.text("location.hash");
    assert_eq!(
        kept_hash, hash,
        "the reload must keep the URL hash, and with it the current slide"
    );
    page.wait_until(
        "the slide the reload must keep",
        INDICES,
        RELOAD_TIMEOUT,
        |value| value == parked,
    );
    eprintln!(
        "deleted-deck reload: the surviving deck stayed on {kept_path} at {kept_hash} on slide \
         {parked}"
    );

    // Second half: the deck being viewed is deleted, so its URL no longer resolves and the payload
    // has to move the window to the index page instead of reloading a page the site no longer has.
    fs::remove_file(input.join("a.md")).expect("the fixture's first deck is removable");
    build(&input, &site, true).unwrap_or_else(|error| panic!("the rebuild must succeed: {error}"));
    assert!(
        !site.join("a.html").exists(),
        "the rebuild must drop the page of the deck that was being viewed"
    );

    page.reload_with(&mkslides::preview::window::reload_script(&site));

    page.wait_until("the index page", "document.title", READY_TIMEOUT, |value| {
        value == INDEX_TITLE
    });
    let deleted_path = page.text("location.pathname");
    assert_eq!(
        deleted_path, "/",
        "a deleted deck must leave the window on the index page, not on the protocol's 404 body"
    );
    assert_eq!(
        page.text("document.querySelectorAll('ul a').length"),
        "1",
        "the index must list exactly the one deck that survived both rebuilds"
    );
    eprintln!(
        "deleted-deck reload: the deleted deck left the window on {deleted_path} showing \
         {INDEX_TITLE:?}"
    );
}

/// `SC-4` end to end: an edit reaches the site a real `serve` serves within the 2 s budget.
///
/// Mechanism A only, and the one case here that times the shipped chain rather than a reproduction
/// of it. The child arms `src/watcher.rs` over the paths its own build reported and rebuilds from a
/// worker thread of its own, so the two instants this case records — the completed write to `a.md`
/// and the child's served `a.html` carrying the new slide — have the watcher thread, the 200 ms
/// debounce ([`WATCH_DEBOUNCE`]), the `EventLoopProxy` hop and the rebuild worker between them.
/// What lies beyond the second instant, the clear-and-reload scripting the WebView performs
/// afterwards, is [`sc4_reload_latency_p95_and_hash_preserved`]'s half of `SC-4`.
///
/// The child's site directory is found by a text only this run writes, so a `serve` another suite on
/// the host is running at the same moment can never be mistaken for this one.
///
/// Needs a display and a WebView runtime, and on Linux a display server: run it with
/// `xvfb-run -a cargo test --test webview_smoke -- --ignored --test-threads=1`.
#[test]
#[ignore]
fn sc4_edit_reaches_the_served_site_end_to_end() {
    let _serialised = temp_dir_guard();
    let fixture = fixture_copy();
    let input = fixture.path().to_path_buf();
    let marker = unique_text("owner");
    write(&input.join("a.md"), &deck(&marker));

    let before = serve_temp_dirs();
    let mut child = spawn_serve(&input, EDIT_CLOSE_AFTER_MS, &[]);
    await_serve_window(&mut child, &before, SERVE_TIMEOUT);
    let served = served_site_dir(&mut child, &before, &marker, SERVE_TIMEOUT);
    // A lost first edit would read as a slow one, so let the child finish arming its watcher.
    thread::sleep(WATCH_ARM_SETTLE);

    // The edit is measured from a source write that has already returned, which is the instant
    // `SC-4`'s budget is about; everything the shipped command does to make it visible follows.
    let sentinel = unique_text("edit");
    write(&input.join("a.md"), &deck(&sentinel));
    let written = Instant::now();

    let served_page = await_served_text(&mut child, &served, "a.html", &sentinel, RELOAD_TIMEOUT);
    let latency = written.elapsed();

    assert!(
        latency <= RELOAD_BUDGET,
        "an edit must reach the site a real `serve` serves within {RELOAD_BUDGET:?} (SC-4), but \
         a.html took {latency:?} to carry the new slide"
    );
    assert!(
        !served_page.contains(&marker),
        "the rebuild must replace the page served before the edit, but a.html still carries the text \
         the earlier deck's last slide held"
    );

    let (status, stderr) = wait_for_exit(&mut child, SERVE_TIMEOUT);
    assert!(
        status.success(),
        "the preview process must exit 0 when its window closes, got {status}; stderr: {stderr}"
    );
}

/// `FR-12`: a source edited while `serve` is still starting up reaches the served page.
///
/// Mechanism A only, over two start-up windows — each a child caught at the instant its initial site
/// is on disk, which is the one interval in which nothing is watching ([`StartUpWindow`]). The first
/// window writes a deck inside the source tree the snapshot walks; the second writes the custom
/// template `slides.template` names, which lives outside that tree. Both writes go in with no
/// [`WATCH_ARM_SETTLE`] at all: a settle is exactly what this case must not have, because it would
/// move the write past the interval under test and the case would pass with that interval open.
///
/// The two are separate windows because one write can carry the other: a deck write alone already
/// provokes a rebuild that re-reads the template, so a template written beside it would reach the page
/// even if no snapshot covered it. Writing the template on its own is what makes the second window a
/// check of the resolved template paths `serve` records before the build, which a walk of `PATH`
/// cannot substitute for.
///
/// Needs a display and a WebView runtime, and on Linux a display server: run it with
/// `xvfb-run -a cargo test --test webview_smoke -- --ignored --test-threads=1`.
#[test]
#[ignore]
fn sc4_edit_during_start_up_is_not_lost() {
    let _serialised = temp_dir_guard();

    // The deck half: a source inside the tree the snapshot walks.
    let deck_marker = unique_text("start-up-owner");
    let deck_window = StartUpWindow::open(&deck_marker, &unique_text("start-up-template-owner"));
    let sentinel = unique_text("start-up-edit");
    deck_window.write_deck(&deck(&sentinel));
    let served_page = deck_window.await_page_and_exit(&sentinel);
    assert!(
        !served_page.contains(&deck_marker),
        "the rebuild must replace the page the initial build wrote, but a.html still carries the \
         text its last slide held"
    );

    // The template half: a source only the paths the configuration names can put in the snapshot.
    let template_marker = unique_text("start-up-template-base");
    let template_window =
        StartUpWindow::open(&unique_text("start-up-template-deck"), &template_marker);
    let template_sentinel = unique_text("start-up-template-edit");
    template_window.write_template(&template_sentinel);
    let served_page = template_window.await_page_and_exit(&template_sentinel);
    assert!(
        !served_page.contains(&template_marker),
        "the rebuild must replace the page the initial template produced, but a.html still carries \
         the text that template held"
    );
}

/// `SC-4`: invalid front matter shows the in-window overlay, and the fix clears it.
///
/// A failed rebuild keeps the last good page on screen (`AAP` 0.9.1's plan-then-commit split), prints
/// the diagnostic on `stderr` and paints it into the overlay through `window.__mkslidesError`, which
/// is the call this case reproduces with the same `serde_json` encoding `preview::window` uses.
///
/// Needs a display and a WebView runtime, and on Linux a display server: run it with
/// `xvfb-run -a cargo test --test webview_smoke -- --ignored --test-threads=1`.
#[test]
#[ignore]
fn sc4_overlay_on_invalid_front_matter_then_clears() {
    let fixture = fixture_copy();
    let input = fixture.path().to_path_buf();
    let workspace = workspace();
    let site = site_dir(&workspace);
    build(&input, &site, true).unwrap_or_else(|error| {
        panic!("the reference site must build before it is previewed: {error}")
    });

    let page = Harness::open(&site);
    page.load(ENTRY_DECK);
    page.ready();
    assert_eq!(
        page.text(OVERLAY_EXPRESSION),
        "false",
        "a page built from a good deck carries no overlay"
    );

    // Front matter that does not parse. `build_site` refuses it as D-4 before it touches the site
    // dir, so the page on screen stays the last good one.
    write(
        &input.join("a.md"),
        "---\ntheme: [unclosed\n---\n\n# Reference Deck A\n\nA deck whose front matter cannot parse.\n",
    );
    let failure = build(&input, &site, true)
        .expect_err("invalid front matter must fail the rebuild rather than replace the site");
    assert!(
        matches!(failure, MkslidesError::InvalidFrontMatterYaml { .. }),
        "the rebuild must report D-4, got {failure}"
    );
    // `preview::window` prints the diagnostic on stderr and then paints it into the page, so the
    // terminal and the overlay always show the user the same sentence.
    eprintln!("error: {failure}");
    page.run(&overlay_script(&failure.to_string()));

    page.wait_until(
        "the in-window overlay",
        OVERLAY_EXPRESSION,
        READY_TIMEOUT,
        |value| value == "true",
    );
    let shown = page.text("document.getElementById('__mkslides-error').textContent");
    assert!(
        shown.contains("invalid YAML"),
        "the overlay must carry the diagnostic the terminal got, but it shows {shown:?}"
    );
    assert!(
        shown.contains("a.md"),
        "the overlay must name the deck that failed, but it shows {shown:?}"
    );

    // The fix clears both: the rebuild succeeds, so the window clears the overlay and reloads onto
    // the corrected deck.
    write(&input.join("a.md"), &deck("mkslides-smoke-recovered"));
    build(&input, &site, true).unwrap_or_else(|error| panic!("the fixed deck must build: {error}"));
    page.run("window.__mkslidesClear()");
    page.reload();
    page.wait_until(
        "the cleared overlay",
        OVERLAY_EXPRESSION,
        RELOAD_TIMEOUT,
        |value| value == "false",
    );
    page.ready();
}

/// `SC-4`: with `--no-reload` the site carries no live client and no watcher, so nothing can reload
/// or report.
///
/// `--no-reload` starts no watcher and builds with `live` unset (`AAP` 0.4.1). The observable
/// consequences are exactly what this case checks, and each mechanism observes the clauses only it
/// can see:
///
/// * **Mechanism A**, a real `serve --no-reload` child ([`assert_no_reload_child_ignores_edits`]):
///   its temporary site directory carries no `__mkslides/live.js`, and an edited `a.md` leaves the
///   page the child serves byte for byte as it was, because the watcher that would have rebuilt it
///   was never started.
/// * **Mechanism B**, the in-process harness: a build with `live` unset emits no
///   `__mkslides/live.js`, the page carries no `window.__mkslidesError` and no
///   `window.__mkslidesClear`, and the same kind of edit leaves the slide a reader is looking at
///   showing the deck the build wrote — `AAP` 0.12.4's "the visible slide text is unchanged after
///   2.5 s".
///
/// Mechanism B's assertions can fail as well: reading back the page its own build wrote catches a
/// rebuild that reached that site, the slide text is read on the deck's last slide — where `deck`
/// puts its argument, so it is the content the edit would have replaced — and the reload the case
/// then sends is what would carry a rebuild into the visible slide. A `--no-reload` that armed a real
/// watcher is caught on Mechanism A's side (`FR-12`), which is the child a watcher would have rebuilt.
///
/// Mechanism A runs first, so a host with no display or no WebView runtime fails here — with the
/// child's own `stderr` in the failure — rather than passing on the scripted half alone.
///
/// Needs a display and a WebView runtime, and on Linux a display server: run it with
/// `xvfb-run -a cargo test --test webview_smoke -- --ignored --test-threads=1`.
#[test]
#[ignore]
fn sc4_no_reload_skips_watcher() {
    let fixture = fixture_copy();
    let input = fixture.path().to_path_buf();
    let workspace = workspace();
    let site = site_dir(&workspace);

    // Mechanism A first, and finished before the harness takes the window lock: the two locks this
    // file holds are acquired in the opposite order there, and no case may wait for both.
    assert_no_reload_child_ignores_edits(&input);

    // The deck this half builds carries a text only this run writes, so "the slide still shows the
    // built deck" is a claim about this run's content rather than about any deck of the fixture.
    let built = unique_text("no-reload-built");
    write(&input.join("a.md"), &deck(&built));
    build(&input, &site, false).unwrap_or_else(|error| {
        panic!("the reference site must build without the live client: {error}")
    });
    let live_client = site.join("__mkslides").join("live.js");
    assert!(
        !live_client.exists(),
        "--no-reload must not emit the live client, but {} exists",
        live_client.display()
    );

    let page = Harness::open(&site);
    page.load(ENTRY_DECK);
    page.ready();
    assert_eq!(
        page.text("typeof window.__mkslidesError"),
        "undefined",
        "without the live client a failed rebuild has nowhere to report to"
    );
    assert_eq!(
        page.text("typeof window.__mkslidesClear"),
        "undefined",
        "without the live client nothing clears an overlay"
    );

    // Park where the deck carries the built text: `deck` puts its argument on the last slide, so that
    // is the text an edit would replace and the one the comparison below is about.
    page.run(&format!("Reveal.slide({RELOAD_SLIDE}, 0)"));
    let parked = format!("{RELOAD_SLIDE}:0");
    page.wait_until("the parked slide", INDICES, READY_TIMEOUT, |value| {
        value == parked
    });
    let before = page.text(CURRENT_SLIDE_TEXT);
    assert!(
        before.contains(&built),
        "slide {RELOAD_SLIDE} must show the deck this case built, carrying {built:?}, but it reads \
         {before:?}"
    );

    // The edit a `--no-reload` must ignore, carrying a text of its own so nothing it reaches can be
    // mistaken for what the build wrote.
    let edited = unique_text("no-reload-edit");
    write(&input.join("a.md"), &deck(&edited));
    thread::sleep(NO_RELOAD_SETTLE);

    // The discriminating half: a `--no-reload` that armed a watcher would have rebuilt the served
    // page during the settle, and this reads the page the window is served from to see whether it did.
    let served_page = site.join("a.html");
    let on_disk = fs::read_to_string(&served_page)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", served_page.display()));
    assert!(
        on_disk.contains(&built),
        "`serve --no-reload` starts no watcher (FR-12, AAP 0.4.1), so the edit must leave {} \
         carrying the deck the build wrote ({built:?}), but that text is gone",
        served_page.display()
    );
    assert!(
        !on_disk.contains(&edited),
        "`serve --no-reload` starts no watcher (FR-12, AAP 0.4.1), so {} must not carry the edit \
         ({edited:?}), which only a rebuild could have put there",
        served_page.display()
    );

    // And the same absence through the window: this sends the reload a working watcher's rebuild
    // would have been followed by, and the slide a reader is on must still show the built deck.
    page.reload();
    page.ready();
    page.run(&format!("Reveal.slide({RELOAD_SLIDE}, 0)"));
    page.wait_until("the parked slide", INDICES, READY_TIMEOUT, |value| {
        value == parked
    });
    let after = page.text(CURRENT_SLIDE_TEXT);
    assert_eq!(
        before, after,
        "with --no-reload nothing watches the sources, so nothing rebuilds and reloads the page; \
         the window must still show the slide it showed"
    );
    assert!(
        !after.contains(&edited),
        "with --no-reload nothing rebuilds the page, but the slide carries the edit {edited:?}: \
         {after:?}"
    );
    assert!(
        !live_client.exists(),
        "--no-reload must still not emit the live client after an edit"
    );
}

// ---------------------------------------------------------------------------------------------
// `D-17` of `AAP` 0.4.7 and its `--strict` exemption (0.4.8, `DR-19`), plus the build-time half of
// `serve --strict`: the rows only a display and a real `serve` process can show. Both cases run the
// compiled binary as a child (Mechanism A).
// ---------------------------------------------------------------------------------------------

/// `mkslides serve --strict` in `dir`, with both streams captured and `hooks` set on the child.
///
/// [`serve_command`] already pipes `stderr` and arms the auto-close hook; this adds the `stdout`
/// pipe its other Mechanism A callers never read and the environment the case under test is about.
fn strict_serve_command(dir: &Path, hooks: &[(&str, &str)]) -> Command {
    let mut command = serve_command(dir, CLOSE_AFTER_MS, &["--strict"]);
    command.stdout(Stdio::piped());
    for (name, value) in hooks {
        command.env(name, value);
    }
    command
}

/// Runs `command` to completion in `dir`, returning its status, `stdout` and `stderr`.
///
/// The wait is bounded by `timeout`, which [`wait_for_exit`] enforces by stopping the child: a
/// regression that kept the window open would then fail the case instead of hanging the suite.
/// `stdout` is drained once the child has ended rather than while it runs, because `serve` writes
/// nothing there (`AAP` 0.4.2) — a run that filled the pipe would block and be reported by that
/// timeout, which is the diagnosis this wants rather than a case passing on the wrong stream.
fn run_to_exit(
    command: Command,
    dir: &Path,
    timeout: Duration,
) -> (std::process::ExitStatus, String, String) {
    let mut child = spawn_command(command, dir);
    let mut stdout_pipe = child
        .stdout
        .take()
        .expect("the child's stdout is piped by strict_serve_command");
    let (status, stderr) = wait_for_exit(&mut child, timeout);
    let mut stdout = String::new();
    let _ = stdout_pipe.read_to_string(&mut stdout);
    (status, stdout, stderr)
}

/// `D-17` under `--strict`: the watcher cannot start and the preview still opens and exits `0`.
///
/// `AAP` 0.4.7 fixes the row as `warning: file watching unavailable: <detail>; continuing without
/// hot reload`, and 0.4.8 exempts it from strict escalation (`DR-19`): a preview without hot reload
/// is still useful while a preview that refuses to open is not. `serve --strict` therefore exits `0`
/// once its window closes, writes nothing to `stdout` (0.4.2) and prints no `error:` line at all.
///
/// The failure comes from the watcher's debug-build hook, `MKSLIDES_NO_WATCHER` — a hook exists only
/// while `debug_assertions` is on (`AAP` 0.9.1) — because no filesystem on this host refuses a
/// watch. The sentence is pinned as a literal rather than imported from `mkslides::error`, so a
/// message that drifted from the contract fails this case instead of travelling with it.
///
/// The child's `stderr` also carries whatever the WebView runtime behind it writes there: the
/// graphics stack of a software-only X server prints `libEGL warning: …` lines of its own. The two
/// streams are therefore compared through the prefixes the tool's diagnostics carry (`AAP` 0.4.7) —
/// every line it prints starts with `warning: ` or `error: ` — which pins its output exactly and
/// leaves the runtime's chatter out of a comparison it has nothing to do with.
///
/// Needs a display and a WebView runtime, and on Linux a display server: run it with
/// `xvfb-run -a cargo test --test webview_smoke -- --ignored --test-threads=1`.
#[test]
#[ignore]
fn d17_watcher_unavailable_still_opens_the_window_under_strict() {
    const WATCHER_UNAVAILABLE: &str = "warning: file watching unavailable: MKSLIDES_NO_WATCHER is \
                                       set, so no filesystem watcher was started; continuing \
                                       without hot reload";

    let _serialised = temp_dir_guard();
    let fixture = fixture_copy();
    let started = Instant::now();
    let (status, stdout, stderr) = run_to_exit(
        strict_serve_command(fixture.path(), &[("MKSLIDES_NO_WATCHER", "1")]),
        fixture.path(),
        SERVE_TIMEOUT,
    );

    assert!(
        status.success(),
        "D-17 is exempt from strict escalation, so `serve --strict` must still exit 0 (AAP 0.4.8), \
         got {status}; stderr: {stderr}"
    );
    assert!(
        started.elapsed() >= Duration::from_millis(CLOSE_AFTER_MS),
        "the run returned after {:?}, before the window could have closed, so it left through some \
         other path than the event loop; stderr: {stderr}",
        started.elapsed()
    );
    assert!(
        stdout.is_empty(),
        "`serve` writes nothing to stdout (AAP 0.4.2), got {stdout:?}"
    );

    let diagnostics: Vec<&str> = stderr
        .lines()
        .filter(|line| line.starts_with("warning: ") || line.starts_with("error: "))
        .collect();
    assert_eq!(
        diagnostics,
        [WATCHER_UNAVAILABLE],
        "the run must print exactly the D-17 warning and no other diagnostic; stderr: {stderr}"
    );
    assert!(
        !stderr.lines().any(|line| line.starts_with("error: ")),
        "a strict run must not turn the watcher's absence into an error (AAP 0.4.8, DR-19); \
         stderr: {stderr}"
    );
}

/// `serve --strict` stops at a `D-6` warning in its initial build, before the window opens.
///
/// The initial build is where a strict `serve` meets its first warning (`AAP` 0.4.1: the switch
/// applies to the initial build and to every rebuild), so the run ends with `error: <warning>` and
/// exit `1` instead of opening a window on a deck it has just rejected — the half of `serve
/// --strict` no display-free suite can reach, because D-16's display probe runs first there. The
/// auto-close hook stays armed, so a regression that opened the window anyway would still end and
/// fail here rather than hang.
///
/// Needs a display and a WebView runtime, and on Linux a display server: run it with
/// `xvfb-run -a cargo test --test webview_smoke -- --ignored --test-threads=1`.
#[test]
#[ignore]
fn serve_strict_stops_at_a_front_matter_warning_without_opening_a_window() {
    let _serialised = temp_dir_guard();
    let fixture = fixture_copy();
    write(
        &fixture.path().join("b.md"),
        "---\ntheme: dracula\nnonsense: 1\n---\n\n# Deck B\n",
    );

    let (status, stdout, stderr) = run_to_exit(
        strict_serve_command(fixture.path(), &[]),
        fixture.path(),
        SERVE_TIMEOUT,
    );

    assert_eq!(
        status.code(),
        Some(1),
        "a strict `serve` must fail on its initial build's first warning (AAP 0.4.7); stderr: \
         {stderr}"
    );
    assert!(
        stdout.is_empty(),
        "a failing run writes nothing to stdout (AAP 0.4.2), got {stdout:?}"
    );
    assert_eq!(
        stderr, "error: unknown front matter key 'nonsense' in ./b.md\n",
        "the run must print the escalated D-6 sentence and nothing else"
    );
    assert!(
        !stderr.contains("no WebView runtime"),
        "the initial build refuses the deck before the preview's runtime check can answer, but \
         stderr carries D-16: {stderr}"
    );
}
