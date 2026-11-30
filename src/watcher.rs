//! Debounced filesystem watching for `serve` (`FR-12`).
//!
//! `serve` needs to know when its sources change, and nothing more: this module turns the tracked
//! path set into file events, collapses a burst of writes into a single notification, and hands
//! that notification to a caller-supplied callback. It never builds, never touches the window and
//! never prints — the caller owns all three.
//!
//! Two decisions shape it:
//!
//! * **The parent directory of each tracked path is watched, not the path itself.** Per-file
//!   watches are unreliable across platforms, because an editor that replaces a file instead of
//!   rewriting it in place discards the watch; a directory watch survives every way of writing
//!   inside it. The directories are deduplicated and sorted, so startup is deterministic and a
//!   hundred decks in one directory cost one watch registration.
//! * **A batch fires the callback only when one of its event paths is in the tracked set.** Every
//!   rebuild writes into the site tree, and editors leave swap files beside the file they edit;
//!   without this filter `serve` would reload in a loop, each reload producing the events that
//!   trigger the next one. A batch whose paths are all untracked is dropped — and so is a batch that
//!   only reports access: a rebuild opens every source it reads, an inotify watch on a directory
//!   reports those opens for the files inside it, and counting them would make each build start the
//!   next one for the same reason.
//!
//! The callback runs at most once per debounced batch (`FR-12`), over the `debounce` the caller
//! supplies so that `src/preview/mod.rs` owns the fixed 200 ms and this module hard-codes nothing.
//! Coalescing a rebuild that is still in flight belongs to the window (`src/preview/window.rs`),
//! so this module may fire again while a previous rebuild is running and queues nothing itself.
//!
//! Starting the watcher is the only fallible step, and it fails as [`anyhow::Error`] naming the
//! directory it could not watch. The caller turns that into `D-17`
//! `file watching unavailable: <detail>; continuing without hot reload` and opens the preview
//! anyway (`FR-12`, AAP 0.4.8). There is no retry and no polling fallback: an OS event source
//! debounced by 200 ms, consumed by an event loop that waits rather than polls, is the whole
//! design (`NFR-2`).

use std::collections::BTreeSet;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use notify::{event::EventKind, RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{
    new_debouncer, DebounceEventResult, DebouncedEvent, Debouncer, RecommendedCache,
};

/// The configured debouncer: the platform's recommended watcher over the recommended file-id
/// cache, so rename stitching works where the platform offers file ids.
type DebouncedWatcher = Debouncer<RecommendedWatcher, RecommendedCache>;

/// Keeps the filesystem watcher alive, and stops it when dropped.
///
/// `serve` holds this for the whole life of its window: while the handle lives, a change to a
/// tracked path reaches the callback registered with [`spawn`]. Dropping the handle is the only
/// shutdown path needed (`FR-12`): the window's event loop exits the process rather than unwinding,
/// so the handle is dropped explicitly in the window-close handler, and the drop joins the
/// watcher's thread so no callback can run afterwards.
pub struct WatchHandle {
    /// `None` only while being dropped, which is what lets [`Drop`] take and stop the debouncer.
    debouncer: Option<DebouncedWatcher>,
}

impl WatchHandle {
    /// Wraps a running debouncer.
    fn new(debouncer: DebouncedWatcher) -> Self {
        Self {
            debouncer: Some(debouncer),
        }
    }
}

impl Drop for WatchHandle {
    fn drop(&mut self) {
        // `Debouncer`'s own drop only raises a stop flag and leaves its thread to notice at the
        // next tick; `stop` joins it, so teardown is deterministic and nothing fires afterwards.
        if let Some(debouncer) = self.debouncer.take() {
            debouncer.stop();
        }
    }
}

impl fmt::Debug for WatchHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The debouncer's internals are a platform watcher and two channels: no value here helps
        // a reader, and printing them would tie this type to the crate's private layout.
        f.debug_struct("WatchHandle")
            .field("watching", &self.debouncer.is_some())
            .finish()
    }
}

/// Starts watching the directories that hold `paths`, calling `on_change` once per debounced batch
/// that touches one of them.
///
/// `paths` is the tracked set `builder::BuildOutcome::watch_paths` supplies — the deck files, the
/// config file, the referenced local assets and the custom templates — and is taken as the caller
/// built it: it is not recomputed here. Only the parent directory of each entry is
/// watched (`RecursiveMode::NonRecursive`), deduplicated and sorted, so a path with no parent or
/// with the empty parent (`deck.md`) contributes nothing.
///
/// `debounce` is the window in which a burst of writes collapses into one callback; `serve` passes
/// [`Duration::from_millis`]`(200)` (`FR-12`). `on_change` is a plain `Fn` and is called from the
/// watcher's thread, so it must not block on the event loop: `src/preview/window.rs` hands it a
/// non-blocking `EventLoopProxy` send.
///
/// # Errors
///
/// Returns an error naming the directory that could not be watched when the platform watcher
/// cannot be created or a watch cannot be registered — a directory that does not exist, an
/// unwatchable filesystem, or an exhausted kernel watch limit. The caller reports it as `D-17` and
/// continues without hot reload; this module neither prints nor retries.
pub fn spawn(
    paths: &[PathBuf],
    debounce: Duration,
    on_change: impl Fn() + Send + 'static,
) -> Result<WatchHandle> {
    let tracked = tracked_paths(paths);
    let directories = parent_dirs(paths);

    // The handler is the whole filter: it sees debounced batches only, so one batch means one
    // callback, and a batch that touches no tracked path means none.
    let handler = move |result: DebounceEventResult| {
        // A watcher-level error (a kernel queue overrun, a watch the OS dropped) says nothing about
        // the sources; it is not a change, and this module has no diagnostic to print. The next
        // real event still arrives, so the batch is dropped rather than treated as an edit.
        if let Ok(events) = result {
            if batch_is_tracked(&events, &tracked) {
                on_change();
            }
        }
    };

    let mut debouncer =
        new_debouncer(debounce, None, handler).context("could not start the filesystem watcher")?;

    for directory in &directories {
        debouncer
            .watch(directory, RecursiveMode::NonRecursive)
            .map_err(|error| anyhow!("could not watch {}: {error}", directory.display()))?;
    }

    Ok(WatchHandle::new(debouncer))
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

/// The tracked set: every path both as the caller spelled it and, where it resolves, canonically.
///
/// Event paths arrive as the watcher recorded them, which can differ from the caller's spelling —
/// a `.` component, or a symlinked temporary directory such as macOS's `/var` → `/private/var`.
/// Retaining both spellings makes the comparison a plain path equality test, so a sibling whose
/// name merely starts with a tracked name can never match.
fn tracked_paths(paths: &[PathBuf]) -> BTreeSet<PathBuf> {
    let mut tracked = BTreeSet::new();
    for path in paths {
        tracked.insert(path.clone());
        if let Ok(canonical) = std::fs::canonicalize(path) {
            tracked.insert(canonical);
        }
    }
    tracked
}

/// Whether the debounced batch contains at least one change to a tracked path.
fn batch_is_tracked(events: &[DebouncedEvent], tracked: &BTreeSet<PathBuf>) -> bool {
    events
        .iter()
        .filter(|event| reports_content_change(&event.event.kind))
        .any(|event| paths_are_tracked(&event.event.paths, tracked))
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

/// Whether any of `paths` is in the tracked set, comparing the raw spelling first and the
/// canonical spelling only when the raw one misses.
fn paths_are_tracked(paths: &[PathBuf], tracked: &BTreeSet<PathBuf>) -> bool {
    paths.iter().any(|path| {
        tracked.contains(path)
            || std::fs::canonicalize(path).is_ok_and(|canonical| tracked.contains(&canonical))
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{mpsc, Arc};

    use super::*;

    /// The debounce `serve` passes (`FR-12`).
    const DEBOUNCE: Duration = Duration::from_millis(200);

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
            paths_are_tracked(std::slice::from_ref(&deck), &tracked),
            "the tracked file matches itself"
        );
        assert!(
            paths_are_tracked(&[dir.path().join(".").join("a.md")], &tracked),
            "an equivalent spelling of the tracked path matches"
        );
        assert!(
            !paths_are_tracked(&[dir.path().join("a.md.bak")], &tracked),
            "a sibling whose name starts with the tracked name does not match"
        );
        assert!(
            !paths_are_tracked(&[dir.path().join(".a.md.swp")], &tracked),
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

        let error = spawn(&[deck], DEBOUNCE, || {}).expect_err("no watch can be registered");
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

        let handle = spawn(&[deck], DEBOUNCE, || {}).expect("the deck's directory is watchable");
        drop(handle);
    }

    #[test]
    fn spawn_with_no_tracked_paths_watches_nothing() {
        let handle = spawn(&[], DEBOUNCE, || {}).expect("nothing to watch is not a failure");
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
        let handle = spawn(std::slice::from_ref(&deck), DEBOUNCE, move || {
            counter.fetch_add(1, Ordering::SeqCst);
            let _ = sender.send(());
        })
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
        let handle = spawn(std::slice::from_ref(&deck), DEBOUNCE, move || {
            counter.fetch_add(1, Ordering::SeqCst);
            let _ = sender.send(());
        })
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
}
