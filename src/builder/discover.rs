//! Deck discovery and output-path arithmetic.
//!
//! A deck is one Markdown file that becomes one reveal.js page. This module turns the user's
//! `PATH` — a directory of decks, or a single file — into the ordered list of [`Deck`]s the rest of
//! the build pipeline renders (FR-5), and it fixes the mapping from a source file to its page under
//! the site dir once, for every later stage (AAP 0.4.6): `a/b/deck.md` becomes `a/b/deck.html`.
//!
//! Four rules shape the walk:
//!
//! * **A hidden entry is skipped with its whole subtree.** An entry whose name starts with `.` is
//!   pruned at the walker, so a `.git` directory is never entered and a macOS `._deck.md` resource
//!   fork is never mistaken for a deck. The test applies below the root only: `PATH` itself may
//!   legitimately be `.`.
//! * **The site dir is skipped.** A build into `./site` must never discover the pages an earlier
//!   build wrote there. Both sides are compared after a *lexical* normalisation — see
//!   `lexical_absolute` — because on a first build the site dir does not exist yet, which is
//!   exactly when `fs::canonicalize` would fail.
//! * **Symbolic links are not followed.** A symlinked directory is never descended into, so a link
//!   cycle terminates instead of turning the walk into an unbounded one. A symlink that names a
//!   regular `.md` file is accepted as a deck: it cannot cycle, and authors do keep a deck beside
//!   the source it was generated from.
//! * **The order is deterministic.** Decks come back sorted by a byte comparison of their
//!   `/`-joined relative source path (NFR-7), so `B.md` precedes `a.md` (`0x42` before `0x61`) and
//!   the index page lists decks in the same order on every run and on every platform. Nothing
//!   downstream re-orders them.
//!
//! A directory `PATH` keeps the files whose extension is `md`, compared case-insensitively:
//! `DECK.MD` is a deck and `deck.markdown` is not, matching upstream's `suffix.lower() == ".md"`.
//! A file `PATH` is the only deck whatever its extension, because the user named it explicitly.
//!
//! Nothing here writes, prints or exits. A failure is one of the typed diagnostics of
//! [`crate::error::MkslidesError`], and an input holding no decks is `Ok(vec![])` rather than an
//! error: "no Markdown files found" is the empty-state warning `D-15`, which the caller reports
//! while still writing `index.html`.

use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use walkdir::{DirEntry, WalkDir};

use crate::error::MkslidesError;

/// Extension, without its dot, a file under a directory `PATH` must carry to be a deck (FR-5).
const DECK_EXTENSION: &str = "md";

/// Extension a deck's page carries under the site dir (AAP 0.4.6).
const PAGE_EXTENSION: &str = "html";

/// One Markdown deck found under the input path.
///
/// Produced by [`discover`] and consumed by the rest of the build pipeline: the source is read, the
/// page is written at `output_rel` below the site dir, and `rel_dir_depth` tells the renderer how
/// many `../` prefixes the page needs to reach the site root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deck {
    /// The deck's source file, as walked (joined to the input path).
    pub source: PathBuf,
    /// The deck's output page path, relative to the site dir (`a/b/deck.html`).
    pub output_rel: PathBuf,
    /// Number of directory levels above the site root: 0 for `deck.html`, 1 for `a/deck.html`.
    pub rel_dir_depth: usize,
}

/// Discovers the decks under `input` in the deterministic order NFR-7 requires.
///
/// `input` is either a directory, walked recursively, or a single file, which is then the only deck
/// whatever its extension (FR-5). `site_dir` is pruned from the walk together with its subtree, so
/// pages an earlier build wrote are never rediscovered.
///
/// # Errors
///
/// Returns [`MkslidesError::PathNotFound`] when `input` names no existing file or directory (`D-1`),
/// and [`MkslidesError::Other`] when the input can be neither a file nor a directory, or when a
/// `walkdir` step fails. A directory that cannot be read is reported with its path rather than
/// skipped silently, because a deck missing from the site without a diagnostic is the failure mode
/// NFR-8 forbids.
pub fn discover(input: &Path, site_dir: &Path) -> Result<Vec<Deck>, MkslidesError> {
    let metadata = read_metadata(input)?;
    if metadata.is_file() {
        return Ok(vec![single_file_deck(input)]);
    }
    if !metadata.is_dir() {
        return Err(MkslidesError::Other(anyhow::Error::msg(format!(
            "{} is neither a file nor a directory",
            input.display()
        ))));
    }

    let site_dir_abs = lexical_absolute(site_dir);
    let site_dir_name = site_dir_abs.file_name().map(OsStr::to_os_string);
    let mut found: Vec<(String, Deck)> = Vec::new();
    let walk = WalkDir::new(input)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| keep_entry(entry, &site_dir_abs, site_dir_name.as_deref()));
    for entry in walk {
        let entry = entry.map_err(|error| walk_failure(&error))?;
        if entry.file_type().is_dir() || !is_deck_entry(&entry) {
            continue;
        }
        let relative = entry.path().strip_prefix(input).map_err(|_| {
            MkslidesError::Other(anyhow::Error::msg(format!(
                "discovered {} outside the input path {}",
                entry.path().display(),
                input.display()
            )))
        })?;
        found.push((
            to_slash(relative),
            deck_for(entry.path().to_path_buf(), relative),
        ));
    }
    found.sort_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
    Ok(found.into_iter().map(|(_, deck)| deck).collect())
}

/// Renders `path` as a `/`-joined string, one component at a time.
///
/// Every site-relative URL this crate emits goes through here, because HTML and URLs use `/` on all
/// three platforms while `Path` renders `\` on Windows (AAP 0.3.2). `CurDir`, `RootDir` and a
/// Windows prefix contribute nothing, each `ParentDir` contributes `..`, and a component contributes
/// its own text, so the result never starts or ends with a separator and an empty path yields an
/// empty string. No component is folded: `a/../b` renders as `a/../b`.
///
/// The conversion is deliberately lossy. A path rendered here becomes a page link and a diagnostic
/// message, and neither can carry bytes that are not UTF-8, so a name that does not decode appears
/// with `U+FFFD` in place of the offending bytes rather than failing the build.
pub fn to_slash(path: &Path) -> String {
    let parts: Vec<String> = path
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            Component::ParentDir => Some("..".to_string()),
            Component::CurDir | Component::RootDir | Component::Prefix(_) => None,
        })
        .collect();
    parts.join("/")
}

/// Reads the metadata of the input path, naming it in both the missing and the unreadable case.
fn read_metadata(input: &Path) -> Result<fs::Metadata, MkslidesError> {
    fs::metadata(input).map_err(|error| match error.kind() {
        ErrorKind::NotFound => MkslidesError::PathNotFound {
            path: input.to_path_buf(),
        },
        _ => MkslidesError::Other(anyhow::Error::msg(format!(
            "cannot read {}: {error}",
            input.display()
        ))),
    })
}

/// The single deck a file `PATH` names (FR-5).
///
/// The extension is not examined: the user named this file, so it is the deck even when it is not
/// `.md`. Its page sits at the root of the site dir — `notes.txt` becomes `notes.html` — because a
/// file `PATH` has no directory structure to mirror.
fn single_file_deck(input: &Path) -> Deck {
    let file_name = match input.file_name() {
        Some(name) => name.to_os_string(),
        None => input.as_os_str().to_os_string(),
    };
    Deck {
        source: input.to_path_buf(),
        output_rel: PathBuf::from(file_name).with_extension(PAGE_EXTENSION),
        rel_dir_depth: 0,
    }
}

/// Whether the walker keeps `entry`: the hidden-entry rule and the site-dir rule (FR-5).
///
/// `filter_entry` rather than a filter on the collected results, so a pruned directory is never
/// entered at all — that is what keeps the site-dir and hidden-entry rules cheap and what makes a
/// link cycle harmless.
fn keep_entry(entry: &DirEntry, site_dir_abs: &Path, site_dir_name: Option<&OsStr>) -> bool {
    if entry.depth() == 0 {
        // The root is never pruned: `PATH` itself may be `.`, whose name starts with a dot.
        return true;
    }
    if is_hidden(entry.file_name()) {
        return false;
    }
    if site_dir_name.is_some_and(|name| entry.file_name() == name) {
        return lexical_absolute(entry.path()).as_path() != site_dir_abs;
    }
    true
}

/// Whether `name` starts with the `.` that marks a hidden entry.
fn is_hidden(name: &OsStr) -> bool {
    name.as_encoded_bytes().first() == Some(&b'.')
}

/// Whether `entry` is a file this walk treats as a deck: a regular file, or a symlink to one, whose
/// extension is `md` in any case (FR-5).
fn is_deck_entry(entry: &DirEntry) -> bool {
    has_deck_extension(entry.path()) && is_regular_file(entry)
}

/// Whether `entry` names a regular file rather than a directory or another special file.
///
/// `follow_links(false)` reports a symbolic link as a link instead of its target, so a link to a
/// regular file is resolved explicitly here. A link to a directory is never descended into, which
/// is what keeps a link cycle terminating (AAP 0.3.2), and a link that resolves to nothing is not a
/// deck: the walk treats it as absent rather than aborting a build over a dangling link.
fn is_regular_file(entry: &DirEntry) -> bool {
    let file_type = entry.file_type();
    if file_type.is_file() {
        return true;
    }
    file_type.is_symlink() && fs::metadata(entry.path()).is_ok_and(|metadata| metadata.is_file())
}

/// Whether `path` carries the `md` extension, compared case-insensitively.
fn has_deck_extension(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(OsStr::new(DECK_EXTENSION)))
}

/// Builds the [`Deck`] for a source file at `relative` inside the input path (AAP 0.4.6).
fn deck_for(source: PathBuf, relative: &Path) -> Deck {
    let output_rel = relative.with_extension(PAGE_EXTENSION);
    let rel_dir_depth = output_rel.parent().map_or(0, |parent| {
        parent
            .components()
            .filter(|component| matches!(component, Component::Normal(_)))
            .count()
    });
    Deck {
        source,
        output_rel,
        rel_dir_depth,
    }
}

/// Resolves `path` against the current directory and folds its `.` and `..` components lexically.
///
/// This is the crate's one lexical-normalisation helper. The walk's site-dir comparison
/// ([`keep_entry`]), the input and site-dir guards, the path set `serve` watches and asset
/// resolution all call it, so two spellings of one location are put in one shape wherever
/// containment is decided, and no two stages can disagree about it.
///
/// Not `fs::canonicalize`: the site dir usually does not exist on a first build, so canonicalising
/// it would fail exactly when the site-dir skip rule and the `D-14` guard have to work; it also
/// fails for an asset that is missing, which `D-10` still has to name by its intended location; and
/// following links would compare the site dir by its target while the walk compares entry paths as
/// spelled. Folding components instead puts both sides in the same shape without touching the
/// filesystem. The cost is that a location reached through a symlink is compared as written, which
/// no build depends on.
pub(crate) fn lexical_absolute(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(current) => current.join(path),
            // Without a current directory there is nothing to join to. Comparing the path as
            // given still matches when both sides are relative, so the skip rule keeps working.
            Err(_) => path.to_path_buf(),
        }
    };
    fold_components(&absolute)
}

/// Folds `.` and `..` out of `path` component by component, leaving the filesystem alone.
///
/// A `..` cancels the component before it, and one with nothing left to cancel stays: `/..` folds
/// to `/` because there is nothing above a filesystem root, while `../x` folds to `../x`, so a
/// relative path that climbs out of its own start keeps its place instead of being rewritten into
/// a different relative path.
fn fold_components(path: &Path) -> PathBuf {
    let mut folded = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => folded.push(prefix.as_os_str()),
            Component::RootDir => folded.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => match folded.components().next_back() {
                Some(Component::Normal(_)) => {
                    folded.pop();
                }
                // A `..` that climbs above the root names the root itself, so leaving the path
                // alone is the correct result: it keeps `/..` folded to `/`.
                Some(Component::RootDir | Component::Prefix(_)) => {}
                None | Some(Component::ParentDir | Component::CurDir) => folded.push(".."),
            },
            Component::Normal(part) => folded.push(part),
        }
    }
    folded
}

/// Converts a walk failure into the generic diagnostic, naming the path that could not be read.
fn walk_failure(error: &walkdir::Error) -> MkslidesError {
    let reason = match error.io_error() {
        Some(io_error) => io_error.to_string(),
        None => error.to_string(),
    };
    let detail = match error.path() {
        Some(path) => format!("cannot read {}: {reason}", path.display()),
        None => format!("cannot walk the input path: {reason}"),
    };
    MkslidesError::Other(anyhow::Error::msg(detail))
}

#[cfg(test)]
mod tests {
    // Fixtures here use `expect`: a broken fixture is a failing test, not a condition the build
    // pipeline runs into, and the wording of the diagnostic it would produce is not what these
    // cases assert.

    use super::*;
    use tempfile::TempDir;

    /// An empty temp dir, so no case below writes inside the repository.
    fn workspace() -> TempDir {
        tempfile::tempdir().expect("temp dir")
    }

    /// Writes `contents` to `relative` below `root`, creating the parent directories.
    fn write(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dir");
        }
        fs::write(&path, contents).expect("write file");
    }

    /// The page paths the build would write, in discovery order.
    fn pages(decks: &[Deck]) -> Vec<String> {
        decks
            .iter()
            .map(|deck| to_slash(&deck.output_rel))
            .collect()
    }

    /// The deck whose page is `page`.
    fn deck_at<'a>(decks: &'a [Deck], page: &str) -> &'a Deck {
        decks
            .iter()
            .find(|deck| deck.output_rel.as_path() == Path::new(page))
            .expect("a deck for the page")
    }

    /// `target` relative to `base`, or `None` when the two share no root component.
    fn relative_from(base: &Path, target: &Path) -> Option<PathBuf> {
        let base: Vec<Component> = base.components().collect();
        let target: Vec<Component> = target.components().collect();
        let common = base
            .iter()
            .zip(target.iter())
            .take_while(|(left, right)| left == right)
            .count();
        if common == 0 {
            return None;
        }
        let mut relative = PathBuf::new();
        for _ in common..base.len() {
            relative.push("..");
        }
        for component in &target[common..] {
            relative.push(component.as_os_str());
        }
        Some(relative)
    }

    #[test]
    fn hidden_entries_are_skipped_with_their_subtree() {
        let root = workspace();
        write(root.path(), "a.md", "# A");
        write(root.path(), "b.md", "# B");
        write(root.path(), ".hidden.md", "# Hidden");
        write(root.path(), "._resource.md", "# macOS resource fork");
        write(root.path(), ".git/c.md", "# Git");
        write(root.path(), ".drafts/d.md", "# Draft");

        let decks = discover(root.path(), &root.path().join("site")).expect("discover");

        assert_eq!(pages(&decks), ["a.html", "b.html"]);
    }

    #[test]
    fn the_site_dir_is_skipped_with_its_subtree() {
        let root = workspace();
        write(root.path(), "a.md", "# A");
        write(root.path(), "site/index.html", "<!DOCTYPE html>");
        write(root.path(), "site/deck.md", "# Page an earlier build wrote");
        write(root.path(), "site-other/b.md", "# B");

        let decks = discover(root.path(), &root.path().join("site")).expect("discover");

        // `site-other` shares a prefix with the site dir and is not inside it, so it is kept.
        assert_eq!(pages(&decks), ["a.html", "site-other/b.html"]);
    }

    #[test]
    fn the_site_dir_is_skipped_however_it_is_spelled() {
        let root = workspace();
        write(root.path(), "a.md", "# A");
        write(root.path(), "site/deck.md", "# Page an earlier build wrote");
        let site = root.path().join("site");

        let absolute = discover(root.path(), &site).expect("discover");
        assert_eq!(pages(&absolute), ["a.html"]);

        // Spelled with components the lexical fold has to remove, before the dir even exists.
        let spelled = site.join("..").join("missing").join("..").join("site");
        assert_eq!(
            pages(&discover(root.path(), &spelled).expect("discover")),
            ["a.html"]
        );

        // Spelled relative to the current directory, which is how `-d site` arrives.
        let current = std::env::current_dir().expect("current dir");
        let relative =
            relative_from(&current, &site).expect("the temp dir and the cwd share a root");
        assert!(relative.is_relative(), "{relative:?} should be relative");
        assert_eq!(
            pages(&discover(root.path(), &relative).expect("discover")),
            ["a.html"]
        );
    }

    #[test]
    fn only_the_md_extension_makes_a_deck_in_a_directory_walk() {
        let root = workspace();
        for name in ["B.MD", "a.md", "c.Md"] {
            write(root.path(), name, "# Deck");
        }
        for name in ["d.markdown", "e.txt", "README", "f.md.bak"] {
            write(root.path(), name, "not a deck");
        }

        let decks = discover(root.path(), &root.path().join("site")).expect("discover");

        assert_eq!(pages(&decks), ["B.html", "a.html", "c.html"]);
    }

    #[test]
    fn decks_are_sorted_by_byte_order_and_the_order_is_stable() {
        let root = workspace();
        for name in ["a.md", "B.md", "Z.md", "sub/c.md", "sub/B.md"] {
            write(root.path(), name, "# Deck");
        }

        let first = discover(root.path(), &root.path().join("site")).expect("discover");
        // Byte order, not case-insensitive order: `B` (0x42) and `Z` (0x5a) precede `a` (0x61).
        assert_eq!(
            pages(&first),
            ["B.html", "Z.html", "a.html", "sub/B.html", "sub/c.html"]
        );

        for _ in 0..3 {
            let again = discover(root.path(), &root.path().join("site")).expect("discover");
            assert_eq!(again, first);
        }
    }

    #[test]
    fn nested_decks_map_to_nested_pages() {
        let root = workspace();
        write(root.path(), "a.md", "# A");
        write(root.path(), "sub/c.md", "# C");
        write(root.path(), "deep/er/d.md", "# D");

        let decks = discover(root.path(), &root.path().join("site")).expect("discover");

        assert_eq!(pages(&decks), ["a.html", "deep/er/d.html", "sub/c.html"]);
        assert_eq!(deck_at(&decks, "a.html").rel_dir_depth, 0);
        assert_eq!(deck_at(&decks, "sub/c.html").rel_dir_depth, 1);
        assert_eq!(deck_at(&decks, "deep/er/d.html").rel_dir_depth, 2);
        assert_eq!(
            deck_at(&decks, "sub/c.html").source,
            root.path().join("sub/c.md")
        );
    }

    #[test]
    fn a_file_path_is_the_only_deck_whatever_its_extension() {
        let root = workspace();
        write(root.path(), "sub/notes.txt", "# Notes");
        write(root.path(), "other.md", "# Not discovered");
        let site = root.path().join("site");

        let loose = discover(&root.path().join("sub/notes.txt"), &site).expect("discover");
        assert_eq!(loose.len(), 1);
        assert_eq!(pages(&loose), ["notes.html"]);
        assert_eq!(loose[0].rel_dir_depth, 0);
        assert_eq!(loose[0].source, root.path().join("sub/notes.txt"));

        // A named file is a deck in its own right, so its directory is not walked.
        let markdown = discover(&root.path().join("other.md"), &site).expect("discover");
        assert_eq!(pages(&markdown), ["other.html"]);
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_directories_are_not_descended_and_a_link_cycle_terminates() {
        use std::os::unix::fs::symlink;

        let root = workspace();
        write(root.path(), "a.md", "# A");
        write(root.path(), "real/b.md", "# B");
        symlink(root.path(), root.path().join("loop")).expect("symlink loop");
        symlink(root.path().join("real"), root.path().join("linked")).expect("symlink dir");

        let started = std::time::Instant::now();
        let decks = discover(root.path(), &root.path().join("site")).expect("discover");

        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "the walk did not terminate promptly"
        );
        assert_eq!(pages(&decks), ["a.html", "real/b.html"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_to_a_deck_file_is_accepted() {
        use std::os::unix::fs::symlink;

        let root = workspace();
        write(root.path(), "a.md", "# A");
        symlink("a.md", root.path().join("linked.md")).expect("symlink file");

        let decks = discover(root.path(), &root.path().join("site")).expect("discover");

        assert_eq!(pages(&decks), ["a.html", "linked.html"]);
    }

    #[test]
    fn a_missing_path_is_the_path_not_found_diagnostic() {
        let root = workspace();
        let missing = root.path().join("absent");

        match discover(&missing, &root.path().join("site")) {
            Err(MkslidesError::PathNotFound { path }) => assert_eq!(path, missing),
            other => panic!("expected the D-1 diagnostic, got {other:?}"),
        }
    }

    #[test]
    fn an_input_holding_no_decks_yields_an_empty_list() {
        let root = workspace();
        let site = root.path().join("site");

        let empty = discover(root.path(), &site).expect("discover");
        assert!(empty.is_empty());

        write(root.path(), "site/old.md", "# Page an earlier build wrote");
        write(root.path(), "notes.txt", "not a deck");
        let only_noise = discover(root.path(), &site).expect("discover");
        assert!(only_noise.is_empty());
    }

    #[test]
    fn to_slash_joins_components_with_forward_slashes() {
        assert_eq!(to_slash(Path::new("a/b/c.md")), "a/b/c.md");
        assert_eq!(to_slash(Path::new("c.md")), "c.md");
        assert_eq!(to_slash(Path::new("")), "");
        assert!(!to_slash(Path::new("a/b/c.md")).contains('\\'));
    }

    #[test]
    fn to_slash_drops_roots_and_current_dir_but_keeps_parent_dir() {
        assert_eq!(to_slash(Path::new("/a/b")), "a/b");
        assert_eq!(to_slash(Path::new("./a/b")), "a/b");
        assert_eq!(to_slash(Path::new("a/../b")), "a/../b");
        assert!(!to_slash(Path::new("/a/b")).starts_with('/'));
        assert!(!to_slash(Path::new("a/")).ends_with('/'));
    }

    #[test]
    fn lexical_normalisation_folds_dot_and_dot_dot_without_the_filesystem() {
        let current = std::env::current_dir().expect("current dir");
        assert_eq!(
            lexical_absolute(Path::new("site")),
            fold_components(&current).join("site")
        );
        assert_eq!(
            lexical_absolute(Path::new("./site/../site")),
            lexical_absolute(Path::new("site"))
        );
        assert_eq!(
            lexical_absolute(Path::new("/a/b/../c")),
            PathBuf::from("/a/c")
        );
        assert_eq!(lexical_absolute(Path::new("/..")), PathBuf::from("/"));
    }

    #[test]
    fn lexical_normalisation_keeps_a_parent_dir_with_nothing_left_to_cancel() {
        assert_eq!(fold_components(Path::new("../x")), PathBuf::from("../x"));
        assert_eq!(
            fold_components(Path::new("../../x")),
            PathBuf::from("../../x")
        );
        assert_eq!(
            fold_components(Path::new("a/../../b")),
            PathBuf::from("../b")
        );
        assert_eq!(fold_components(Path::new("./../a")), PathBuf::from("../a"));
        assert_eq!(fold_components(Path::new("/../a")), PathBuf::from("/a"));
    }
}
