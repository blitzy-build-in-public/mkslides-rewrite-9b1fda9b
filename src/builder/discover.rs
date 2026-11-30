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
//!   build wrote there. The site dir and every entry are compared in the one shape
//!   `resolved_location` defines, so a spelling that reaches the same directory through a symlink,
//!   or through a different case where the filesystem ignores case, is still recognised: the
//!   filesystem decides the identity of a location that exists, and the lexical fold answers the
//!   site dir that does not exist yet, which is exactly when `fs::canonicalize` would fail.
//! * **No symbolic link is followed, for a directory or for a file.** A symlinked directory is never
//!   descended into, so a link cycle terminates instead of turning the walk into an unbounded one,
//!   and a symlinked file is never a deck: a link's target lies outside the tree the user named, and
//!   reading it would publish any file the build user can read (AAP 0.1.1). The one path that may be
//!   a link is a file `PATH`, which the user names explicitly — see [`single_file_deck`].
//! * **The order is deterministic.** Decks come back sorted by a byte comparison of the bytes the
//!   filesystem holds for their `/`-joined relative source path (NFR-7), so `B.md` precedes `a.md`
//!   (`0x42` before `0x61`) and the index page lists decks in the same order on every run and on
//!   every platform. The key is the path's own bytes and never [`to_slash`]'s rendering of them:
//!   two names that differ only in bytes which are not valid UTF-8 render alike, so a comparison of
//!   the rendering would leave their order to the walk. Nothing downstream re-orders the decks.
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

    // The shape every containment decision compares in, and the name the site dir is spelled with:
    // the walk prunes the directory `site_dir` resolves to, however the user reached it.
    let site_dir_abs = resolved_location(site_dir);
    let site_dir_name = site_dir_abs.file_name().map(OsStr::to_os_string);
    let mut found: Vec<(Vec<u8>, Deck)> = Vec::new();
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
            sort_key(relative),
            deck_for(entry.path().to_path_buf(), relative),
        ));
    }
    found.sort_by(|left, right| left.0.cmp(&right.0));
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
/// with `U+FFFD` in place of the offending bytes rather than failing the build. That loss is exactly
/// why discovery never orders decks by this rendering: two names that differ only in bytes which are
/// not valid UTF-8 render to the same string, and [`sort_key`] is what compares the bytes the
/// filesystem holds (NFR-7).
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

/// The key [`discover`] sorts a deck by: the bytes `path` holds, `/`-joined (NFR-7).
///
/// The order NFR-7 fixes is byte order of the relative path, so the comparison has to see the bytes
/// the filesystem holds. [`to_slash`] is the same path as a page link or a diagnostic message, and
/// its rendering is lossy by design, which is why it cannot serve as the key: two deck names that
/// differ only in bytes which are not valid UTF-8 — `deck-\xff.md` and `deck-\xfe.md` — both render
/// to `deck-\u{FFFD}.md`, a comparison of those renderings reports them equal, and the order between
/// them would be whatever the operating system's `readdir` returned.
///
/// The components are joined the way [`to_slash`] joins them, so the key of `a/b/deck.md` is
/// `b"a/b/deck.md"` and the two conversions agree on which components count: `Normal` contributes its
/// own bytes, each `ParentDir` contributes `..`, `CurDir`, `RootDir` and a Windows prefix contribute
/// nothing, and the key never starts or ends with a separator.
fn sort_key(path: &Path) -> Vec<u8> {
    let mut key: Vec<u8> = Vec::new();
    for component in path.components() {
        let part = match component {
            Component::Normal(part) => part.as_encoded_bytes(),
            Component::ParentDir => b"..",
            Component::CurDir | Component::RootDir | Component::Prefix(_) => continue,
        };
        if !key.is_empty() {
            key.push(b'/');
        }
        key.extend_from_slice(part);
    }
    key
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
    if site_dir_name.is_some_and(|name| entry.file_name().eq_ignore_ascii_case(name)) {
        // The name gate above is only the cheap half: it narrows the candidates to the entries a
        // site dir could be spelled as, in any case, and the resolved path then decides whether the
        // entry really is that directory. A link to the site dir, or a case-differing spelling of it
        // on a case-insensitive filesystem, resolves to the same location and is pruned.
        return resolved_location(entry.path()).as_path() != site_dir_abs;
    }
    true
}

/// Whether `name` starts with the `.` that marks a hidden entry.
fn is_hidden(name: &OsStr) -> bool {
    name.as_encoded_bytes().first() == Some(&b'.')
}

/// Whether `entry` is a file this walk treats as a deck: an entry that is a regular file in its own
/// right, whose extension is `md` in any case (FR-5).
fn is_deck_entry(entry: &DirEntry) -> bool {
    has_deck_extension(entry.path()) && is_regular_file(entry)
}

/// Whether `entry` is a regular file, judged by the entry's own type and never by what it points at.
///
/// `follow_links(false)` reports a symbolic link as a link instead of its target, so a link is not a
/// regular file here — not even a link to one. That is the rule for the whole walk: a link's target
/// is outside the tree the user named, and reading it would publish any file the build user can read
/// into the site (AAP 0.1.1). Judging the entry by itself is also what makes a link cycle harmless,
/// because nothing a link names is ever entered (AAP 0.3.2), and it needs no case for a dangling
/// link: a link is not a deck whether or not its target exists.
fn is_regular_file(entry: &DirEntry) -> bool {
    entry.file_type().is_file()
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
/// This is the crate's lexical normalisation. The absolute spellings the pipeline carries, the path
/// set `serve` watches, asset resolution and [`resolved_location`]'s fallback all call it, so two
/// spellings of one location are put in one shape wherever the filesystem is not consulted.
///
/// Containment is decided in [`resolved_location`]'s shape rather than here, because a lexical fold
/// cannot see that a symlink, or a second case of the same name on a case-insensitive filesystem,
/// reaches the directory it holds: the fold answers a location that does not exist yet, which is why
/// it is [`resolved_location`]'s fallback and not the rule itself.
///
/// Not `fs::canonicalize`, for that reason: the site dir usually does not exist on a first build, so
/// canonicalising it would fail exactly when the site-dir skip rule and the `D-14` guard have to
/// work, and it also fails for an asset that is missing, which `D-10` still has to name by its
/// intended location.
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

/// The shape a containment decision compares a location in.
///
/// This is the crate's one answer to "which directory does this spelling name", and every place
/// that decides whether one location is inside another compares in it: the walk's site-dir skip
/// ([`keep_entry`]), the builder's `D-14` guard and its refusals for a source the commit would
/// delete, and the command line's `D-14` check.
///
/// The part of the path that exists is resolved by the filesystem, so a location reached through a
/// symlink, or spelled in a different case on a filesystem that ignores case, is put in the same
/// shape as the directory it names. A lexical comparison cannot do that, and the difference is
/// exactly what a guard on the site dir turns on: one that sees a site dir spelled as a link refuses
/// the build, and one that does not lets the build empty the directory the link names.
///
/// A location that does not exist yet is answered by its nearest existing ancestor plus the rest of
/// the path as written, then folded. Canonicalising the whole path would be the direct answer, but
/// it fails for the case the site-dir rules have to answer most often: on a first build the site dir
/// does not exist, and `fs::canonicalize` refuses a path that is not there.
///
/// Nothing here panics. A path with no resolvable ancestor at all falls back to
/// [`lexical_absolute`], so two locations the filesystem will not describe still compare by their
/// spelling rather than aborting.
pub(crate) fn resolved_location(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(current) => current.join(path),
            // Without a current directory there is nothing to join to, and the lexical fold below
            // is the same answer `lexical_absolute` gives.
            Err(_) => path.to_path_buf(),
        }
    };
    // The nearest ancestor the filesystem will describe, `absolute` itself first: canonicalising
    // resolves every link on the way and gives back the directory's own spelling. Every ancestor of
    // `absolute` is its prefix, so `strip_prefix` cannot disagree with it.
    for ancestor in absolute.ancestors() {
        if let (Ok(base), Ok(remainder)) =
            (fs::canonicalize(ancestor), absolute.strip_prefix(ancestor))
        {
            return fold_components(&base.join(remainder));
        }
    }
    lexical_absolute(path)
}

/// Whether `path` is `dir` itself or lies inside it — the containment rule `D-14` is decided by.
///
/// `D-14` refuses an input inside the site dir because `build` empties that dir before it writes: a
/// source there would go with it, which is the outcome AAP 0.4.8 gives the row to prevent. The
/// comparison therefore answers what the filesystem answers rather than what the spelling says, so a
/// site dir reached through a symlink, or spelled in a different case where the filesystem ignores
/// case, contains what the directory it names contains.
///
/// Both sides go through [`resolved_location`], and the comparison is component-wise
/// ([`Path::starts_with`]) rather than by string prefix, so `site-archive` stays a sibling of `site`
/// instead of being read as a child of it.
///
/// An empty spelling names no directory, so nothing is inside it: `-d ''` is the `D-13` the builder
/// answers (`AAP` 0.4.3), which is the row that spelling belongs to rather than this one.
pub(crate) fn is_inside_dir(dir: &Path, path: &Path) -> bool {
    if dir.as_os_str().is_empty() {
        return false;
    }
    let dir = resolved_location(dir);
    // A directory that resolves to nothing names none either: `starts_with` reads the empty path as
    // a prefix of everything.
    !dir.as_os_str().is_empty() && resolved_location(path).starts_with(&dir)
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

    #[cfg(unix)]
    #[test]
    fn the_site_dir_is_skipped_when_it_is_reached_through_a_symlink() {
        use std::os::unix::fs::symlink;

        let root = workspace();
        write(root.path(), "a.md", "# A");
        write(root.path(), "site/deck.md", "# Page an earlier build wrote");
        symlink(root.path().join("site"), root.path().join("link")).expect("symlink dir");

        // `-d` spelled as the link: the directory it names is the one the walk has to prune, or the
        // build would read the pages of its own earlier output as decks.
        let decks = discover(root.path(), &root.path().join("link")).expect("discover");

        assert_eq!(pages(&decks), ["a.html"]);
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

    /// A deck name that does not decode is ordered by the bytes it holds, never by how it renders
    /// (`NFR-7`).
    ///
    /// The two names differ only in a byte that is not valid UTF-8, so `to_slash` renders both alike
    /// and a key taken from that rendering would leave the order to the walk. They are created in the
    /// reverse of the expected order, so the directory's own enumeration cannot supply the answer
    /// either.
    #[cfg(unix)]
    #[test]
    fn decks_are_ordered_by_the_bytes_of_a_name_that_is_not_utf8() {
        use std::ffi::OsString;
        use std::os::unix::ffi::{OsStrExt, OsStringExt};

        let root = workspace();
        for name in [b"deck-\xff.md".to_vec(), b"deck-\xfe.md".to_vec()] {
            fs::write(root.path().join(OsString::from_vec(name)), "# Deck").expect("write file");
        }

        let decks = discover(root.path(), &root.path().join("site")).expect("discover");

        let order: Vec<&[u8]> = decks
            .iter()
            .map(|deck| deck.output_rel.as_os_str().as_bytes())
            .collect();
        assert_eq!(
            order,
            [b"deck-\xfe.html".as_slice(), b"deck-\xff.html".as_slice()],
            "byte order puts 0xfe before 0xff"
        );
        // The key this order must not be taken from: both names render to one string, so sorting on
        // the renderings would see a tie and keep whatever order the walk returned.
        assert_eq!(
            to_slash(&decks[0].output_rel),
            to_slash(&decks[1].output_rel),
            "the lossy rendering ties the two names"
        );
    }

    /// The sort key carries the components `to_slash` carries, so the two conversions cannot
    /// disagree about which part of a path is in the order (`NFR-7`).
    #[test]
    fn the_sort_key_carries_the_same_components_as_to_slash_but_keeps_their_bytes() {
        for spelling in [
            "a/b/deck.md",
            "deck.md",
            "",
            "./a/b",
            "/a/b",
            "a/../b",
            "a/",
        ] {
            let path = Path::new(spelling);
            assert_eq!(
                String::from_utf8(sort_key(path)).expect("an ASCII key is UTF-8"),
                to_slash(path),
                "the key and the rendering disagree about {spelling:?}"
            );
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
    fn a_symlink_to_a_deck_file_is_not_discovered() {
        use std::os::unix::fs::symlink;

        // A file outside the walked root, so the link to it names a target the user never gave the
        // build: publishing it would disclose any file the build user can read (AAP 0.1.1).
        let outside = workspace();
        write(outside.path(), "secret.md", "# Outside the walked root");

        let root = workspace();
        write(root.path(), "a.md", "# A");
        symlink("a.md", root.path().join("linked.md")).expect("symlink file inside the tree");
        symlink(
            outside.path().join("secret.md"),
            root.path().join("outside.md"),
        )
        .expect("symlink file outside the tree");

        let decks = discover(root.path(), &root.path().join("site")).expect("discover");

        // Neither link is a deck, whether it stays in the tree or leaves it: the walk judges an entry
        // by its own type, so only the file the user actually holds there is discovered.
        assert_eq!(pages(&decks), ["a.html"]);
        let sources: Vec<&Path> = decks.iter().map(|deck| deck.source.as_path()).collect();
        assert!(
            !sources
                .iter()
                .any(|source| source.ends_with("linked.md") || source.ends_with("outside.md")),
            "no discovered page may name a link: {sources:?}"
        );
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
    fn resolved_location_answers_a_path_that_does_not_exist_with_the_lexical_fold() {
        let root = workspace();
        // A canonical base, so the comparison is about the missing components rather than about
        // whether the temporary directory's own path reaches its directory through a link.
        let base = fs::canonicalize(root.path()).expect("canonical workspace");
        let missing = base.join("site").join("open").join("..").join("open");
        assert!(
            !base.join("site").exists(),
            "the fixture must not exist yet"
        );

        assert_eq!(resolved_location(&missing), lexical_absolute(&missing));
        assert_eq!(resolved_location(&missing), base.join("site").join("open"));
    }

    #[cfg(unix)]
    #[test]
    fn resolved_location_resolves_a_symlinked_path_to_its_target() {
        use std::os::unix::fs::symlink;

        let root = workspace();
        write(root.path(), "site/deck.md", "# Deck");
        symlink(root.path().join("site"), root.path().join("link")).expect("symlink dir");
        let base = fs::canonicalize(root.path()).expect("canonical workspace");

        assert_eq!(
            resolved_location(&root.path().join("link")),
            base.join("site"),
            "a link to the site dir resolves to the directory itself"
        );
        assert_eq!(
            resolved_location(&root.path().join("link/deck.md")),
            base.join("site/deck.md"),
            "the components below the link are kept"
        );
        assert_ne!(
            lexical_absolute(&root.path().join("link")),
            base.join("site"),
            "the lexical fold is the comparison that cannot see the link"
        );
    }

    #[test]
    fn a_containment_check_never_reads_an_empty_spelling_as_a_directory() {
        // `-d ''` names no directory: made absolute it would be the working directory, and an input
        // there would be reported as inside "a directory the user never spelled". That spelling is
        // the `D-13` the builder answers instead, so containment has to say no to it.
        assert!(!is_inside_dir(Path::new(""), Path::new("/")));
        assert!(!is_inside_dir(Path::new(""), Path::new("deck.md")));
        assert!(is_inside_dir(Path::new("/a/b"), Path::new("/a/b/deck.md")));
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
