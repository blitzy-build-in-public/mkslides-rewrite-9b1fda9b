//! Debounced filesystem watching for `serve` (`FR-12`).
//!
//! `serve` needs to know when its sources change, and nothing more: this module turns the deck
//! source and the tracked path set into file events, collapses a burst of writes into a single
//! notification, and hands that notification to a caller-supplied callback. It never builds, never
//! touches the window and never prints — the caller owns all three.
//!
//! Three decisions shape it:
//!
//! * **Directories are watched, not files.** Per-file watches are unreliable across platforms,
//!   because an editor that replaces a file instead of rewriting it in place discards the watch; a
//!   directory watch survives every way of writing inside it. The parent directory of every tracked
//!   path is watched non-recursively, which covers the config file, the referenced assets and the
//!   custom templates wherever they live, and a directory `PATH` is watched *recursively* on top of
//!   that, because the decks beneath it are the sources `FR-12` names: `notify` extends a recursive
//!   watch to each directory created under it, so a deck written into a directory that did not exist
//!   when the preview started is still seen. Both sets are deduplicated and sorted, so startup is
//!   deterministic and a hundred decks in one directory cost one watch registration.
//! * **A batch fires the callback only when one of its event paths is a change.** Every rebuild
//!   writes into the site tree, and editors leave swap files beside the file they edit; without this
//!   filter `serve` would reload in a loop, each reload producing the events that trigger the next
//!   one. A path is a change when it is in the tracked set, or when it is a deck under a directory
//!   `PATH` — or a directory under it, which may come to hold decks — and no part of its way down
//!   from the source root is hidden, because discovery prunes hidden entries and a deck the build
//!   would never read must not trigger it (`FR-12`, `FR-5`). A path in the site dir never is: the
//!   preview writes there itself. A batch that only reports access is dropped too, and for the same
//!   reason: a rebuild opens every source it reads, an inotify watch on a directory reports those
//!   opens for the files inside it, and counting them would make each build start the next one.
//! * **One callback per quiet window, however many batches arrive.** The debouncer expires an event
//!   once it has aged past the timeout, checked on a tick a quarter of it, rather than after a lull
//!   in the writes; a save burst that arrives faster than that tick still reaches the handler as
//!   several batches. Firing on the last of them is what the callback waits for (`FR-12`): ten
//!   edits a second apart from each other become one rebuild, ten spread over ten seconds stay ten.
//!
//! The tracked set is not frozen at arming. `serve` re-reads its configuration on every rebuild
//! (`FR-12`), so a build can name a custom template or a local asset that the build which armed the
//! watcher never read; a filter fixed at arming time would drop every edit to such a file and the
//! served page would keep stale output. [`WatchHandle::tracked_set`] hands out a cloneable route to
//! the running filter, and `src/preview/window.rs` retargets it with the paths each successful build
//! reports, so the watcher watches what the configuration in use actually names. Only the tracked set
//! moves: the deck source root and the site dir are the rules the filter learned at arming, and they
//! are kept exactly as they are.
//!
//! The callback runs at most once per quiet window (`FR-12`), over the `debounce` the caller
//! supplies so that `src/preview/mod.rs` owns the fixed 200 ms and this module hard-codes nothing.
//! Coalescing a rebuild that is still in flight belongs to the window (`src/preview/window.rs`),
//! so this module may fire again while a previous rebuild is running and queues nothing itself.
//! Between changes the wait costs nothing at all: no timer ticks and no polling, just a thread
//! asleep in the kernel, which is what keeps an idle preview under `NFR-2`'s 1%.
//!
//! Starting the watcher is the only fallible step, and it fails as [`anyhow::Error`] naming the
//! directory it could not watch. The caller turns that into `D-17`
//! `file watching unavailable: <detail>; continuing without hot reload` and opens the preview
//! anyway (`FR-12`, AAP 0.4.8). There is no retry and no polling fallback: an OS event source
//! debounced by 200 ms, consumed by an event loop that waits rather than polls, is the whole
//! design (`NFR-2`).

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use notify::event::{CreateKind, EventKind, RemoveKind};
use notify::{RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{
    new_debouncer, DebounceEventResult, DebouncedEvent, Debouncer, RecommendedCache,
};

use crate::builder::discover::lexical_absolute;

/// The configured debouncer: the platform's recommended watcher over the recommended file-id
/// cache, so rename stitching works where the platform offers file ids.
type DebouncedWatcher = Debouncer<RecommendedWatcher, RecommendedCache>;

/// Extension, without its dot, a file under a directory `PATH` must carry to be a deck (`FR-5`).
///
/// Discovery owns this rule and reads it from its own constant; it is spelled again here rather than
/// exported, because it is the one word this module needs from a module whose internals are not its
/// business.
const DECK_EXTENSION: &str = "md";

/// Keeps the filesystem watcher alive, and stops it when dropped.
///
/// `serve` holds this for the whole life of its window: while the handle lives, a change to a
/// tracked path reaches the callback registered with [`spawn`]. Dropping the handle is the only
/// shutdown path needed (`FR-12`): the window's event loop exits the process rather than unwinding,
/// so the handle is dropped explicitly in the window-close handler, and the drop joins both threads
/// this module owns so no callback can run afterwards.
pub struct WatchHandle {
    /// `None` only while being dropped, which is what lets [`Drop`] take and stop the debouncer.
    debouncer: Option<DebouncedWatcher>,

    /// The thread that turns batches into one callback per quiet window; `None` only while dropping.
    pump: Option<JoinHandle<()>>,

    /// The route to the live filter, cloned out by [`WatchHandle::tracked_set`] (`FR-12`).
    tracked: TrackedSet,
}

impl WatchHandle {
    /// Wraps the running debouncer, the thread that collapses its batches into one change, and the
    /// route to the filter those batches are judged by.
    fn new(debouncer: DebouncedWatcher, pump: JoinHandle<()>, tracked: TrackedSet) -> Self {
        Self {
            debouncer: Some(debouncer),
            pump: Some(pump),
            tracked,
        }
    }

    /// A cloneable route that retargets this watcher's tracked set (`FR-12`).
    ///
    /// The caller keeps the handle alive — dropping it stops the watcher — and passes the route to
    /// whatever runs the rebuilds, so the tracked set follows each successful build while the handle
    /// itself stays in `serve`'s frame where nothing can drop it early (`src/preview/window.rs`).
    pub fn tracked_set(&self) -> TrackedSet {
        self.tracked.clone()
    }
}

impl Drop for WatchHandle {
    fn drop(&mut self) {
        // `Debouncer`'s own drop only raises a stop flag and leaves its thread to notice at the
        // next tick; `stop` joins it, so teardown is deterministic and nothing fires afterwards.
        // Stopping the debouncer first also drops the handler and with it the sending half of the
        // pump's channel, which is what lets the pump's own join return instead of blocking.
        if let Some(debouncer) = self.debouncer.take() {
            debouncer.stop();
        }
        if let Some(pump) = self.pump.take() {
            let _ = pump.join();
        }
    }
}

impl fmt::Debug for WatchHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The debouncer's internals are a platform watcher and two channels, and a thread's handle
        // prints nothing a reader can use: whether each is still held is the whole of the value
        // here, and printing more would tie this type to the crate's private layout.
        f.debug_struct("WatchHandle")
            .field("watching", &self.debouncer.is_some())
            .field("pumping", &self.pump.is_some())
            .finish()
    }
}

/// A cloneable route to the live tracked set of one watcher (`FR-12`).
///
/// It exists because the filter is consulted on the debouncer's own thread while the tracked set is
/// updated from the thread that runs the rebuilds, so both have to reach the same one: the route
/// shares it rather than copying it. Retargeting takes effect on the next batch — there is no queue
/// to drain — so the set a change is judged against is always the one the last successful build
/// reported.
#[derive(Clone, Debug)]
pub struct TrackedSet {
    /// The filter [`spawn`] installed in the handler, which judges every batch with it.
    filter: Arc<RwLock<ChangeFilter>>,
}

impl TrackedSet {
    /// Retargets the tracked set to `tracked`, the paths a build just reported (`FR-12`).
    ///
    /// `tracked` is `BuildOutcome::watch_paths`: the decks, the config file, the referenced local
    /// assets and the custom templates that build actually read. Only that set changes — the deck
    /// source root and the site dir stay as [`spawn`] resolved them, because they are the rules that
    /// recognise a deck no build has read yet and exclude the tree the preview writes — so the
    /// retargeted path becomes a change while a non-deck under the source root still does not.
    pub fn retarget(&self, tracked: &[PathBuf]) {
        write_filter(&self.filter).retarget(tracked);
    }
}

/// Reads the shared filter, recovering the value if a panic ever poisoned the lock.
///
/// A poisoned lock is not a reason to stop watching: the only code that runs while it is held is
/// path comparison, and the filter it guards is still exactly the tracked set the last build
/// reported.
fn read_filter(filter: &RwLock<ChangeFilter>) -> RwLockReadGuard<'_, ChangeFilter> {
    filter.read().unwrap_or_else(PoisonError::into_inner)
}

/// Takes the shared filter for writing, recovering the value if a panic ever poisoned the lock.
///
/// See [`read_filter`]: the same recovery, for the one caller that replaces the tracked set.
fn write_filter(filter: &RwLock<ChangeFilter>) -> RwLockWriteGuard<'_, ChangeFilter> {
    filter.write().unwrap_or_else(PoisonError::into_inner)
}

/// Everything `serve` asks the watcher to watch (`FR-12`).
///
/// The filter cannot recognise a deck the last build never saw without knowing the source `PATH`,
/// and cannot leave the site dir alone without knowing where the preview writes: both therefore
/// travel with the tracked set a build reported, rather than being guessed at inside this module.
#[derive(Debug)]
pub struct WatchSpec {
    /// The tracked path set a build reported (`BuildOutcome::watch_paths`): the decks the build
    /// read, the config file, the referenced local assets and the custom templates.
    pub tracked: Vec<PathBuf>,

    /// The deck source `PATH` as the command line gave it: a directory of decks, or one deck file.
    ///
    /// A directory is the source tree, watched recursively so a deck created under it is seen; a
    /// file `PATH` is the only deck (`FR-5`), so it needs no directory of its own and the tracked
    /// set already covers it.
    pub source: PathBuf,

    /// The site dir every rebuild writes into; events inside it are never a change.
    pub site_dir: Option<PathBuf>,
}

/// Starts watching the directories that hold `spec.tracked` and the deck source, calling
/// `on_change` once no change has arrived for `debounce`.
///
/// `spec.tracked` is taken as the caller built it: it is not recomputed here. Only the parent
/// directory of each entry is watched (`RecursiveMode::NonRecursive`), deduplicated and sorted, so a
/// path with no parent or with the empty parent (`deck.md`) contributes nothing; a directory
/// `spec.source` is watched (`RecursiveMode::Recursive`) on top of that, because it is the tree the
/// build discovers decks in (`FR-12`). A parent the recursive watch already covers is registered
/// once, and every directory is resolved to an absolute, lexically normalised path before it is
/// registered, so a watch and the events it reports are compared in the same shape.
///
/// `debounce` is the window in which a burst of writes collapses into one callback, and it is used
/// twice for that: the debouncer ages events by it, and `pump_changes` waits out a full window
/// with no further change before calling back. `serve` passes [`Duration::from_millis`]`(200)`
/// (`FR-12`). `on_change` is a plain `Fn` and is called from a thread this module owns, so it must
/// not block on the event loop: `src/preview/window.rs` hands it a non-blocking
/// `EventLoopProxy` send.
///
/// The returned [`WatchHandle`] keeps the watcher alive and, through
/// [`WatchHandle::tracked_set`], retargets what counts as a change: `serve` hands that route to the
/// thread that runs its rebuilds, so the tracked set follows the paths each successful build reports
/// rather than staying at the set the initial build produced (`FR-12`).
///
/// # Errors
///
/// Returns an error naming the directory that could not be watched when the platform watcher
/// cannot be created or a watch cannot be registered — a directory that does not exist, an
/// unwatchable filesystem, or an exhausted kernel watch limit — and one from the thread that
/// collapses the batches. The caller reports it as `D-17` and continues without hot reload; this
/// module neither prints nor retries.
pub fn spawn(
    spec: &WatchSpec,
    debounce: Duration,
    on_change: impl Fn() + Send + 'static,
) -> Result<WatchHandle> {
    // One filter, shared: the handler judges every batch by it on the debouncer's thread, and
    // `WatchHandle::tracked_set` retargets it from the thread that runs the rebuilds (`FR-12`).
    let filter = Arc::new(RwLock::new(ChangeFilter::new(spec)));
    let plan = watch_plan(spec);
    let (sender, receiver) = mpsc::channel();

    // The handler is the whole filter: it sees debounced batches only, so a batch whose every path
    // is not a change sends nothing, and one that is sends a single unit down the channel. One unit
    // per batch is all the pump needs; how many batches one save burst produces is the debouncer's
    // business, not the callback's.
    let handler = {
        let filter = Arc::clone(&filter);
        move |result: DebounceEventResult| {
            // A watcher-level error (a kernel queue overrun, a watch the OS dropped) says nothing
            // about the sources; it is not a change, and this module has no diagnostic to print. The
            // next real event still arrives, so the batch is dropped rather than treated as an edit.
            if let Ok(events) = result {
                if batch_reports_change(&events, &read_filter(&filter)) {
                    // The send fails only once the pump has gone, which is when the handle is being
                    // dropped; there is nobody left to tell then.
                    let _ = sender.send(());
                }
            }
        }
    };

    let mut debouncer =
        new_debouncer(debounce, None, handler).context("could not start the filesystem watcher")?;

    for (directory, mode) in &plan {
        debouncer
            .watch(directory, *mode)
            .map_err(|error| anyhow!("could not watch {}: {error}", directory.display()))?;
    }

    // Started once every watch is registered, so a watch that cannot be registered fails without a
    // thread left behind to be joined.
    let pump = thread::Builder::new()
        .name("mkslides-debounce".to_string())
        .spawn(move || pump_changes(&receiver, debounce, on_change))
        .context("could not start the rebuild debounce thread")?;

    Ok(WatchHandle::new(debouncer, pump, TrackedSet { filter }))
}

/// Calls `on_change` once after `quiet` passes with no further change (`FR-12`).
///
/// The debouncer hands over one unit per batch that reported a change, and it expires an event once
/// it has aged past the timeout rather than after a lull, so one save burst can arrive as several
/// batches. Waiting out a full `quiet` after the last of them is what turns those batches into a
/// single rebuild, and re-arming on every unit is what keeps the window a trailing one: a change
/// that arrives while the window is open starts it again rather than being lost or firing twice.
///
/// The first receive blocks until there is something to do and every later one is a timeout, so an
/// idle preview costs no CPU at all (`NFR-2`) — no timer ticks, no polling, and a thread asleep in
/// the kernel until the watcher wakes it.
///
/// A disconnect ends the loop: it means [`WatchHandle`] is being dropped, so the debouncer and the
/// handler holding the sending half of the channel are gone and no later change can arrive.
fn pump_changes(receiver: &mpsc::Receiver<()>, quiet: Duration, on_change: impl Fn()) {
    while receiver.recv().is_ok() {
        loop {
            match receiver.recv_timeout(quiet) {
                // Another change inside the window: the quiet period starts again from here.
                Ok(()) => continue,
                // The whole window passed with nothing new, which is the change to rebuild for.
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        on_change();
    }
}

/// The directories to watch and how, in the order they are registered (`FR-12`).
///
/// A directory `PATH` is the one recursive entry: it is the deck source, and `notify` extends a
/// recursive watch to every directory created beneath it, which is what makes a deck in a brand-new
/// sub-directory visible. Each tracked path keeps its non-recursive parent watch unless the
/// recursive one already covers it, so a config file, a referenced asset or a custom template
/// outside the source tree stays watched. Resolving every path with [`lexical_absolute`] first puts
/// the two sets in one shape, and the ordered map both deduplicates and sorts them — which is what
/// keeps startup deterministic.
fn watch_plan(spec: &WatchSpec) -> Vec<(PathBuf, RecursiveMode)> {
    let mut plan = BTreeMap::new();
    let source = source_root(&spec.source);
    if let Some(root) = &source {
        plan.insert(root.clone(), RecursiveMode::Recursive);
    }
    for parent in parent_dirs(&spec.tracked) {
        let directory = lexical_absolute(&parent);
        if source
            .as_ref()
            .is_some_and(|root| directory.starts_with(root))
        {
            continue;
        }
        plan.entry(directory).or_insert(RecursiveMode::NonRecursive);
    }
    plan.into_iter().collect()
}

/// The deck source as an absolute, lexically normalised directory, when `PATH` names one (`FR-12`).
///
/// A file `PATH` is the only deck (`FR-5`), so it contributes no directory here: the tracked set
/// already holds it. A `PATH` whose metadata cannot be read contributes nothing either — registering
/// its watch is what reports that, in the tracked parents or in the source root itself.
fn source_root(source: &Path) -> Option<PathBuf> {
    std::fs::metadata(source)
        .ok()
        .filter(|metadata| metadata.is_dir())
        .map(|_| lexical_absolute(source))
}

/// The directories to watch: the parent of every tracked path, deduplicated and sorted.
///
/// A path with no parent (the filesystem root) and a path whose parent is empty (`deck.md`, which
/// names no directory a watcher could be given) contribute nothing. Sorting by path bytes keeps
/// watch registration deterministic, which is what makes a failed startup reproducible.
fn parent_dirs(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut directories = BTreeSet::new();
    for path in paths {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                directories.insert(parent.to_path_buf());
            }
        }
    }
    directories.into_iter().collect()
}

/// The tracked set: every path as the caller spelled it, absolutely and lexically normalised, and
/// canonically where it resolves.
///
/// Event paths arrive as the watcher recorded them, which can differ from the caller's spelling —
/// a `.` component, a relative path, or a symlinked temporary directory such as macOS's `/var` →
/// `/private/var`. Retaining every spelling makes the comparison a plain path equality test, so a
/// sibling whose name merely starts with a tracked name can never match.
fn tracked_paths(paths: &[PathBuf]) -> BTreeSet<PathBuf> {
    let mut tracked = BTreeSet::new();
    for path in paths {
        tracked.insert(path.clone());
        tracked.insert(lexical_absolute(path));
        if let Ok(canonical) = std::fs::canonicalize(path) {
            tracked.insert(canonical);
        }
    }
    tracked
}

/// Whether the debounced batch contains at least one change.
fn batch_reports_change(events: &[DebouncedEvent], filter: &ChangeFilter) -> bool {
    events.iter().any(|event| {
        event
            .event
            .paths
            .iter()
            .any(|path| filter.is_change(&event.event.kind, path))
    })
}

/// What makes one filesystem event a change `serve` has to rebuild for (`FR-12`).
///
/// Built from the [`WatchSpec`], because each rule needs a piece of it: the tracked set for the
/// paths the last build read, the source root for the decks it has not read yet, and the site dir
/// for the one tree the preview writes itself. Only the tracked set moves after that — a rebuild
/// re-reads the configuration, so it can read a custom template or an asset the build that armed
/// this filter never named — while the other two stay exactly as arming resolved them.
#[derive(Debug)]
struct ChangeFilter {
    /// The tracked paths in every spelling an event can arrive in (see [`tracked_paths`]).
    tracked: BTreeSet<PathBuf>,

    /// The deck source as an absolute, normalised directory, when `PATH` names one.
    source: Option<PathBuf>,

    /// The site dir as an absolute, normalised directory, when `serve` named one.
    site_dir: Option<PathBuf>,
}

impl ChangeFilter {
    /// Builds the filter for one watcher, resolving the paths the same way [`watch_plan`] does.
    fn new(spec: &WatchSpec) -> Self {
        Self {
            tracked: tracked_paths(&spec.tracked),
            source: source_root(&spec.source),
            site_dir: spec.site_dir.as_deref().map(lexical_absolute),
        }
    }

    /// Replaces the tracked set with the paths a build just reported (`FR-12`).
    ///
    /// Deliberately nothing else: the source root and the site dir are resolved from the filesystem
    /// at arming, and resolving them again here would make a rule depend on a stat that can fail
    /// while the preview runs. The set is resolved by [`tracked_paths`], so a retargeted path is
    /// matched in every spelling an event arrives in, exactly as an armed one is.
    fn retarget(&mut self, tracked: &[PathBuf]) {
        self.tracked = tracked_paths(tracked);
    }

    /// Whether one event path reports a change, cheapest and most decisive rule first.
    ///
    /// An access never is one; nothing inside the site dir ever is; a tracked path always is. What
    /// remains can only be a source under a directory `PATH`, which is what makes a deck created or
    /// removed while the preview runs reach the callback even though no build has ever seen it.
    fn is_change(&self, kind: &EventKind, path: &Path) -> bool {
        reports_content_change(kind)
            && !self.is_in_site_dir(path)
            && (paths_are_tracked(std::slice::from_ref(&path), &self.tracked)
                || self.is_source_deck(kind, path))
    }

    /// Whether `path` is the site dir or lies inside it, in any spelling it can arrive in.
    ///
    /// Every rebuild writes the whole site tree, so an event from inside it would make each build
    /// start the next; excluding it here rather than by what is watched is what lets the source root
    /// be watched recursively even when a user's `PATH` happens to contain the site dir's parent.
    fn is_in_site_dir(&self, path: &Path) -> bool {
        let Some(site_dir) = &self.site_dir else {
            return false;
        };
        path.starts_with(site_dir)
            || lexical_absolute(path).starts_with(site_dir)
            || std::fs::canonicalize(path).is_ok_and(|canonical| canonical.starts_with(site_dir))
    }

    /// Whether `path` is a source discovery would read from under a directory `PATH` (`FR-5`).
    ///
    /// Discovery prunes hidden entries and reads only `*.md`, so a hidden editor swap file, a
    /// `notes.txt` beside the decks or `a.md~` must not trigger a rebuild the build itself would
    /// ignore. A directory counts as a change even though no deck is one, because a deck may come
    /// or go with it; `notify` reports a removed directory as `Remove(Folder)`, whose metadata no
    /// longer resolves, which is why the kind is consulted as well as the filesystem.
    fn is_source_deck(&self, kind: &EventKind, path: &Path) -> bool {
        let Some(root) = &self.source else {
            return false;
        };
        let inside = [path.to_path_buf(), lexical_absolute(path)]
            .into_iter()
            .chain(std::fs::canonicalize(path).ok())
            .find(|spelling| spelling.starts_with(root));
        let Some(spelling) = inside else {
            return false;
        };
        let Ok(relative) = spelling.strip_prefix(root) else {
            return false;
        };
        !is_hidden(relative) && (has_deck_extension(&spelling) || is_directory(kind, &spelling))
    }
}

/// Whether an event kind reports a change rather than merely an access.
///
/// Only [`EventKind::Access`] is excluded, and it is excluded because the preview produces it
/// itself: `serve` rebuilds by opening every tracked source, and a directory watch reports those
/// opens for the files inside it, so treating them as changes makes every build trigger the next.
/// Every other kind — a write, a truncate, a rename, a removal, a metadata change, or one this
/// `notify` version does not name — is a change, which is the safe side to err on.
fn reports_content_change(kind: &EventKind) -> bool {
    !matches!(kind, EventKind::Access(_))
}

/// Whether any of `paths` is in the tracked set, comparing the spellings an event can arrive in.
fn paths_are_tracked(paths: &[&Path], tracked: &BTreeSet<PathBuf>) -> bool {
    paths.iter().copied().any(|path| {
        tracked.contains(path)
            || tracked.contains(&lexical_absolute(path))
            || std::fs::canonicalize(path).is_ok_and(|canonical| tracked.contains(&canonical))
    })
}

/// Whether any component of the path below the source root is hidden, as discovery prunes it.
///
/// A name starting with `.` is hidden (`FR-5`), which keeps editor swap files such as `.a.md.swp`
/// out along with the whole of a hidden directory: discovery never reads a deck inside one, so a
/// rebuild for it would produce the same site again.
fn is_hidden(relative: &Path) -> bool {
    relative.components().any(|component| match component {
        Component::Normal(name) => name.as_encoded_bytes().first() == Some(&b'.'),
        _ => false,
    })
}

/// Whether `path` carries the `md` extension discovery reads, compared case-insensitively (`FR-5`).
fn has_deck_extension(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(OsStr::new(DECK_EXTENSION)))
}

/// Whether `path` names a directory, by the filesystem or by what the event kind says it was.
///
/// The kind is consulted because a removed directory's metadata no longer resolves: `notify` still
/// reports `Remove(Folder)` for it, and a directory coming or going is a change because decks come
/// and go with it.
fn is_directory(kind: &EventKind, path: &Path) -> bool {
    matches!(
        kind,
        EventKind::Create(CreateKind::Folder) | EventKind::Remove(RemoveKind::Folder)
    ) || std::fs::metadata(path).is_ok_and(|metadata| metadata.is_dir())
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{mpsc, Arc};

    use notify::event::{AccessKind, DataChange, ModifyKind};

    use super::*;

    /// The debounce `serve` passes (`FR-12`).
    const DEBOUNCE: Duration = Duration::from_millis(200);

    /// A [`WatchSpec`] for the tests that watch one file: `tracked` paths, a file `source`, no site
    /// dir.
    ///
    /// A file `PATH` is the only deck (`FR-5`), which is what keeps a sibling `.md` beside it
    /// untracked; the cases that need a source tree build their spec where they can name one.
    fn spec(tracked: &[PathBuf], source: &Path) -> WatchSpec {
        WatchSpec {
            tracked: tracked.to_vec(),
            source: source.to_path_buf(),
            site_dir: None,
        }
    }

    /// Writes a fixture file, failing the test rather than panicking anonymously.
    fn write_fixture(path: &Path, contents: &str) {
        std::fs::write(path, contents).expect("fixture file is writable");
    }

    /// Waits for one callback, allowing for the debounce plus scheduling slack on a loaded host.
    ///
    /// No latency is asserted: this fails only when no event arrives at all, which is the rule AAP
    /// 0.10.2 sets for a test that depends on a real debounce.
    fn wait_for_call(receiver: &mpsc::Receiver<()>) {
        match receiver.recv_timeout(DEBOUNCE * 50) {
            Ok(()) => {}
            Err(error) => panic!("no filesystem event arrived: {error}"),
        }
    }

    #[test]
    fn parent_dirs_deduplicates_and_sorts() {
        let directories = parent_dirs(&[
            PathBuf::from("deck/a.md"),
            PathBuf::from("deck/b.md"),
            PathBuf::from("other/c.md"),
            PathBuf::from("top.md"),
            PathBuf::from("/"),
        ]);

        assert_eq!(
            directories,
            vec![PathBuf::from("deck"), PathBuf::from("other")]
        );
    }

    #[test]
    fn tracked_paths_compare_paths_rather_than_prefixes() {
        let dir = tempfile::tempdir().expect("temp dir");
        let deck = dir.path().join("a.md");
        write_fixture(&deck, "# a\n");
        let tracked = tracked_paths(std::slice::from_ref(&deck));

        assert!(
            paths_are_tracked(std::slice::from_ref(&deck.as_path()), &tracked),
            "the tracked file matches itself"
        );
        assert!(
            paths_are_tracked(&[&dir.path().join(".").join("a.md")], &tracked),
            "an equivalent spelling of the tracked path matches"
        );
        assert!(
            !paths_are_tracked(&[&dir.path().join("a.md.bak")], &tracked),
            "a sibling whose name starts with the tracked name does not match"
        );
        assert!(
            !paths_are_tracked(&[&dir.path().join(".a.md.swp")], &tracked),
            "an editor swap file does not match"
        );
    }

    #[test]
    fn spawn_errors_when_the_parent_directory_is_missing() {
        let dir = tempfile::tempdir().expect("temp dir");
        let deck = dir.path().join("a.md");
        write_fixture(&deck, "# a\n");
        let parent = dir.path().to_path_buf();
        drop(dir);
        assert!(!parent.exists(), "the parent directory is gone");

        let error = spawn(&spec(std::slice::from_ref(&deck), &deck), DEBOUNCE, || {})
            .expect_err("no watch can be registered");
        let detail = format!("{error:#}");
        assert!(
            detail.contains(&parent.display().to_string()),
            "the error names the directory it could not watch: {detail}"
        );
    }

    #[test]
    fn spawn_watches_a_real_directory_and_drops_cleanly() {
        let dir = tempfile::tempdir().expect("temp dir");
        let deck = dir.path().join("a.md");
        write_fixture(&deck, "# a\n");

        let handle = spawn(&spec(std::slice::from_ref(&deck), &deck), DEBOUNCE, || {})
            .expect("the deck's directory is watchable");
        drop(handle);
    }

    #[test]
    fn spawn_with_no_tracked_paths_watches_nothing() {
        // A file `PATH` is the single deck (`FR-5`), so this spec names no directory at all:
        // nothing to watch is not a failure.
        let handle = spawn(&spec(&[], Path::new("deck.md")), DEBOUNCE, || {})
            .expect("nothing to watch is not a failure");
        drop(handle);
    }

    #[test]
    fn a_tracked_write_reaches_the_callback_and_an_untracked_write_does_not() {
        let dir = tempfile::tempdir().expect("temp dir");
        let deck = dir.path().join("a.md");
        let sibling = dir.path().join("b.md");
        write_fixture(&deck, "# a\n");
        write_fixture(&sibling, "# b\n");

        let calls = Arc::new(AtomicUsize::new(0));
        let (sender, receiver) = mpsc::channel();
        let counter = Arc::clone(&calls);
        let handle = spawn(
            &spec(std::slice::from_ref(&deck), &deck),
            DEBOUNCE,
            move || {
                counter.fetch_add(1, Ordering::SeqCst);
                let _ = sender.send(());
            },
        )
        .expect("the deck's directory is watchable");

        write_fixture(&deck, "# a edited\n");
        wait_for_call(&receiver);

        // Let any residual batch from that write drain before measuring the untracked case.
        std::thread::sleep(DEBOUNCE * 2);
        receiver.try_iter().for_each(drop);
        let before = calls.load(Ordering::SeqCst);

        write_fixture(&sibling, "# b edited\n");
        std::thread::sleep(DEBOUNCE * 5);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            before,
            "a write to an untracked file must not trigger a rebuild"
        );

        write_fixture(&deck, "# a edited twice\n");
        wait_for_call(&receiver);
        assert!(calls.load(Ordering::SeqCst) > before);

        drop(handle);
    }

    #[test]
    fn reading_a_tracked_file_does_not_reach_the_callback() {
        let dir = tempfile::tempdir().expect("temp dir");
        let deck = dir.path().join("a.md");
        write_fixture(&deck, "# a\n");

        let calls = Arc::new(AtomicUsize::new(0));
        let (sender, receiver) = mpsc::channel();
        let counter = Arc::clone(&calls);
        let handle = spawn(
            &spec(std::slice::from_ref(&deck), &deck),
            DEBOUNCE,
            move || {
                counter.fetch_add(1, Ordering::SeqCst);
                let _ = sender.send(());
            },
        )
        .expect("the deck's directory is watchable");

        // A rebuild opens every source it reads, and a directory watch reports those opens for the
        // files inside it. Counting them would make each build start the next one, which is the
        // reload loop `serve` must not have.
        std::fs::read_to_string(&deck).expect("the deck is readable");
        assert!(
            receiver.recv_timeout(DEBOUNCE * 10).is_err(),
            "reading a tracked file must not trigger a rebuild"
        );

        // The watcher is still live, and a real change still arrives.
        write_fixture(&deck, "# a edited\n");
        wait_for_call(&receiver);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        drop(handle);
    }

    #[test]
    fn a_deck_created_in_the_source_directory_reaches_the_callback() {
        let dir = tempfile::tempdir().expect("temp dir");
        let deck = dir.path().join("a.md");
        write_fixture(&deck, "# a\n");

        let calls = Arc::new(AtomicUsize::new(0));
        let (sender, receiver) = mpsc::channel();
        let counter = Arc::clone(&calls);
        let handle = spawn(
            &spec(std::slice::from_ref(&deck), dir.path()),
            DEBOUNCE,
            move || {
                counter.fetch_add(1, Ordering::SeqCst);
                let _ = sender.send(());
            },
        )
        .expect("the source directory is watchable");

        // The deck no build has read yet: it is in no tracked set, so only the source root and the
        // deck-extension rule can recognise it (`FR-12`).
        write_fixture(&dir.path().join("fresh.md"), "# fresh\n");
        wait_for_call(&receiver);

        // A file beside it that discovery would never read does not trigger a rebuild.
        std::thread::sleep(DEBOUNCE * 2);
        receiver.try_iter().for_each(drop);
        let before = calls.load(Ordering::SeqCst);
        write_fixture(&dir.path().join("notes.txt"), "not a deck\n");
        std::thread::sleep(DEBOUNCE * 5);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            before,
            "a non-deck file must not trigger a rebuild"
        );

        // A directory created under the source root is a change — it may bring decks with it — and
        // the deck written into it afterwards is seen because the recursive watch grew to cover it.
        let nested = dir.path().join("nested");
        std::fs::create_dir(&nested).expect("the directory is creatable");
        wait_for_call(&receiver);
        std::thread::sleep(DEBOUNCE * 2);
        receiver.try_iter().for_each(drop);
        let before = calls.load(Ordering::SeqCst);
        write_fixture(&nested.join("inner.md"), "# inner\n");
        wait_for_call(&receiver);
        assert!(calls.load(Ordering::SeqCst) > before);

        drop(handle);
    }

    #[test]
    fn the_filter_counts_a_deck_or_a_directory_under_the_source_root() {
        let dir = tempfile::tempdir().expect("temp dir");
        let source = dir.path();
        let nested = source.join("sub");
        std::fs::create_dir(&nested).expect("the directory is creatable");
        let deck = source.join("a.md");
        write_fixture(&deck, "# a\n");
        let upper = source.join("DECK.MD");
        write_fixture(&upper, "# upper\n");
        let deep = nested.join("deep.md");
        write_fixture(&deep, "# deep\n");
        let removed = source.join("gone");
        let filter = ChangeFilter::new(&WatchSpec {
            tracked: Vec::new(),
            source: source.to_path_buf(),
            site_dir: None,
        });

        for (kind, path) in [
            (EventKind::Create(CreateKind::File), deck.as_path()),
            (
                EventKind::Modify(ModifyKind::Data(DataChange::Any)),
                deck.as_path(),
            ),
            (EventKind::Create(CreateKind::File), upper.as_path()),
            (EventKind::Create(CreateKind::File), deep.as_path()),
            (EventKind::Create(CreateKind::Folder), nested.as_path()),
            (EventKind::Remove(RemoveKind::Folder), removed.as_path()),
        ] {
            assert!(
                filter.is_change(&kind, path),
                "{kind:?} on {} is a change",
                path.display()
            );
        }
    }

    #[test]
    fn the_filter_ignores_what_discovery_would_not_read() {
        let dir = tempfile::tempdir().expect("temp dir");
        let source = dir.path();
        let site_dir = source.join("site");
        std::fs::create_dir(&site_dir).expect("the site dir is creatable");
        let elsewhere = tempfile::tempdir().expect("temp dir");
        let deck = source.join("a.md");
        write_fixture(&deck, "# a\n");
        let notes = source.join("notes.txt");
        write_fixture(&notes, "not a deck\n");
        let backup = source.join("a.md~");
        write_fixture(&backup, "# a\n");
        let swap = source.join(".a.md.swp");
        write_fixture(&swap, "swap\n");
        let hidden = source.join(".git").join("x.md");
        let served_deck = site_dir.join("a.md");
        write_fixture(&served_deck, "# built\n");
        let outside = elsewhere.path().join("elsewhere.md");
        write_fixture(&outside, "# outside\n");

        let filter = ChangeFilter::new(&WatchSpec {
            tracked: Vec::new(),
            source: source.to_path_buf(),
            site_dir: Some(site_dir.clone()),
        });

        for path in [&notes, &backup, &swap, &hidden, &served_deck, &outside] {
            assert!(
                !filter.is_change(&EventKind::Create(CreateKind::File), path),
                "{} is not a source the build reads",
                path.display()
            );
        }
        // The site dir itself is never a change either, whatever the preview puts in it.
        assert!(!filter.is_change(&EventKind::Create(CreateKind::Folder), &site_dir));
        // A read is never a change, however much the build depends on the file it opened.
        assert!(!filter.is_change(&EventKind::Access(AccessKind::Any), &deck));
    }

    #[test]
    fn the_filter_counts_a_tracked_path_wherever_it_lives() {
        let source = tempfile::tempdir().expect("temp dir");
        let elsewhere = tempfile::tempdir().expect("temp dir");
        let config = elsewhere.path().join("mkslides.yml");
        write_fixture(&config, "index:\n  title: Tracked\n");
        let filter = ChangeFilter::new(&WatchSpec {
            tracked: vec![config.clone()],
            source: source.path().to_path_buf(),
            site_dir: None,
        });

        assert!(
            filter.is_change(
                &EventKind::Modify(ModifyKind::Data(DataChange::Any)),
                &config
            ),
            "the config file is a change even outside the source tree"
        );
        assert!(
            !filter.is_change(
                &EventKind::Modify(ModifyKind::Data(DataChange::Any)),
                &elsewhere.path().join("mkslides.yml.bak")
            ),
            "a sibling of a tracked file is not tracked"
        );
    }

    /// A retargeted path becomes a change, and a non-deck under the source root still does not
    /// (`FR-12`).
    ///
    /// This is the case `serve` hits whenever its configuration renames a custom template: the
    /// rebuild that read the new configuration happens after the watcher was armed, so no filter
    /// built at arming time knows the template is a source. Its directory is watched — it sits beside
    /// a deck — and its writes do reach the handler, which is what makes the retarget the whole fix.
    #[test]
    fn a_retargeted_path_becomes_a_change_and_a_non_deck_still_does_not() {
        let dir = tempfile::tempdir().expect("temp dir");
        let deck = dir.path().join("a.md");
        let template = dir.path().join("custom_index.html.j2");
        let notes = dir.path().join("notes.txt");
        write_fixture(&deck, "# a\n");
        write_fixture(&template, "<!DOCTYPE html>\n");
        write_fixture(&notes, "not a deck\n");

        let calls = Arc::new(AtomicUsize::new(0));
        let (sender, receiver) = mpsc::channel();
        let counter = Arc::clone(&calls);
        let handle = spawn(
            &spec(std::slice::from_ref(&deck), &deck),
            DEBOUNCE,
            move || {
                counter.fetch_add(1, Ordering::SeqCst);
                let _ = sender.send(());
            },
        )
        .expect("the deck's directory is watchable");
        let tracked = handle.tracked_set();

        // The state the startup build leaves behind: the template's directory is watched because the
        // deck is in it, and its write reaches the handler, but no build has reported it as a source.
        write_fixture(&template, "<!DOCTYPE html>\n<!-- before the retarget -->\n");
        assert!(
            receiver.recv_timeout(DEBOUNCE * 10).is_err(),
            "a write to a path no build has reported must not trigger a rebuild"
        );

        // The next build named it, so the tracked set follows that build.
        tracked.retarget(&[deck.clone(), template.clone()]);
        write_fixture(&template, "<!DOCTYPE html>\n<!-- after the retarget -->\n");
        wait_for_call(&receiver);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // A file discovery would never read is still not a change: the retarget replaced the tracked
        // set and left the source-root rule exactly as it was armed.
        std::thread::sleep(DEBOUNCE * 2);
        receiver.try_iter().for_each(drop);
        let before = calls.load(Ordering::SeqCst);
        write_fixture(&notes, "still not a deck\n");
        std::thread::sleep(DEBOUNCE * 5);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            before,
            "a non-deck must not trigger a rebuild"
        );

        drop(handle);
    }

    /// A change stream inside one 200 ms window is one rebuild (`FR-12`).
    ///
    /// Ten saves 10 ms apart are a burst an editor produces in a second, and the debouncer alone
    /// reports them as several batches — it ages each event rather than waiting for a lull — so this
    /// is the count the quiet window exists to bring down to one. No latency is asserted, only how
    /// many callbacks there were; the second half proves the window re-arms after firing rather than
    /// latching shut.
    #[test]
    fn ten_saves_inside_one_window_are_one_rebuild() {
        let dir = tempfile::tempdir().expect("temp dir");
        let deck = dir.path().join("a.md");
        write_fixture(&deck, "# a\n");

        let calls = Arc::new(AtomicUsize::new(0));
        let (sender, receiver) = mpsc::channel();
        let counter = Arc::clone(&calls);
        let handle = spawn(
            &spec(std::slice::from_ref(&deck), &deck),
            DEBOUNCE,
            move || {
                counter.fetch_add(1, Ordering::SeqCst);
                let _ = sender.send(());
            },
        )
        .expect("the deck's directory is watchable");

        for edit in 0..10 {
            write_fixture(&deck, &format!("# a {edit}\n"));
            std::thread::sleep(DEBOUNCE / 20);
        }
        wait_for_call(&receiver);
        // Every late callback that the burst could still produce has the time to arrive here.
        std::thread::sleep(DEBOUNCE * 10);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "ten saves inside one window are one rebuild"
        );

        write_fixture(&deck, "# a after the quiet window\n");
        wait_for_call(&receiver);
        std::thread::sleep(DEBOUNCE * 10);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "a change after the window is a rebuild of its own"
        );

        drop(handle);
    }
}
