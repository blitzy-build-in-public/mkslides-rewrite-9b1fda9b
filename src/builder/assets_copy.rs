//! Extraction of the local assets a deck references, and their copying into the site tree
//! (`FR-8`, AAP 0.5.2).
//!
//! A built site has to work from `file://` with no network (`NFR-3`), so every file a deck points
//! at must sit beside the page under the site dir. This module finds those references in a deck
//! body, decides where each one lands in the site tree, and copies it there.
//!
//! **What counts as a reference.** Two shapes only, matched by a hand-written left-to-right scan:
//!
//! * Markdown images and links — `![alt](target)` and `[text](target)`. The target ends at the
//!   parenthesis closing the one it opened, so `![a](x(1).png)` yields `x(1).png`, and an
//!   unterminated one is abandoned at the end of its line rather than swallowing the rest of the
//!   deck.
//! * HTML attribute values — `src=`, `href=` and the three reveal.js background attributes that
//!   name a file: `data-background`, `data-background-image`, `data-background-video`,
//!   `data-background-iframe`. A name is matched without regard to case and its value may be
//!   quoted with `"` or `'` or left unquoted.
//!
//! Nothing else. This is a scanner, not a Markdown parser: the body is embedded verbatim and
//! rendered by reveal.js in the browser (`A3`), so nothing here needs to understand the document.
//! The remaining `data-background-*` attributes (`-size`, `-color`, `-position`, `-repeat`,
//! `-opacity`, `-transition`, `-gradient`, `-interactive`) carry CSS values rather than paths:
//! reading `data-background-size="cover"` as an asset would report `D-10` for a perfectly valid
//! deck and make a `--strict` build fail over it, so they are deliberately not scanned.
//!
//! **What is not an asset.** Anything that is not a relative local file is passed over silently
//! (`FR-8`: absolute URLs are left untouched): an empty target, a `#fragment` or `?query` target,
//! a protocol-relative `//host/…`, any target carrying a URI scheme (`http:`, `https:`, `data:`,
//! `mailto:`, `tel:`, `ftp:`), a link to another `.md` deck, and a site-root-absolute `/path`,
//! which is not a path this tool owns and would break the page-relative URLs of AAP 0.4.6.
//!
//! **Where an asset goes.** A reference is resolved against the *deck's own directory*, because
//! that is what a relative path in the deck means (AAP 0.4.6), and its destination is its path
//! relative to the input root, slash-joined: `b.md` referencing `img/pic.png` copies it to
//! `img/pic.png`, and `sub/c.md` referencing `../img/pic.png` copies it to the same place. A
//! reference that normalises outside the input root would land outside the site directory this
//! tool owns, so it is reported (`D-11`, DR-23) and not copied — the user is told where it points
//! and where that is relative to, instead of a file appearing somewhere nobody asked for.
//!
//! **What is not done here.** This module prints nothing, exits nothing and builds no diagnostic of
//! its own: it returns its findings and `builder::build_site` turns them into
//! [`Warning::MissingAsset`](crate::error::Warning::MissingAsset) and
//! [`Warning::AssetOutsideRoot`](crate::error::Warning::AssetOutsideRoot) through the strict-aware
//! diagnostics, which is the one place `--strict` escalates a warning into a failure (AAP 0.4.8).
//! Everything that touches the filesystem is in [`resolve_asset`], [`collect_deck_assets`],
//! [`favicon_target`] and [`copy`]; [`referenced_assets`] is a pure function of the body string,
//! which is what keeps the scanner's tests free of temporary files.
//!
//! Paths are folded lexically rather than through `fs::canonicalize`: a missing asset has to be
//! reported by its intended location, canonicalising fails for a path that does not exist, and
//! following symbolic links would compare a path as written against a path as resolved. No
//! `regex` crate either — AAP 0.9.1 fixes the dependency list, and the scanning below is
//! hand-written to stay inside it.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};

use percent_encoding::percent_decode_str;

use crate::builder::discover::{lexical_absolute, to_slash};
use crate::config::schema::Config;

/// Extension, without its dot, of a file that is a deck rather than an asset (FR-8).
///
/// A link between decks is not something to copy: the target deck gets its own page, and copying
/// the Markdown into the site would publish the source next to it.
const DECK_EXTENSION: &str = "md";

/// Attribute names whose value names a local file the built site has to carry (`FR-8`).
///
/// `data-background` is the deprecated single-value form reveal.js 3.x used for background images;
/// it costs nothing to keep and old decks are full of it.
const ASSET_ATTRIBUTES: [&str; 6] = [
    "src",
    "href",
    "data-background",
    "data-background-image",
    "data-background-video",
    "data-background-iframe",
];

/// One copy operation: a source file inside the input root and the `/`-joined path it takes
/// relative to the site dir (AAP 0.4.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyJob {
    /// The file to read, as resolved from the deck's directory.
    pub source: PathBuf,
    /// Where it goes, relative to the site dir and `/`-joined on every platform: `img/pic.png` for
    /// a deck at the root, `sub/img/pic.png` for the same reference written in `sub/c.md`.
    pub dest_rel: String,
}

/// Everything one deck's body references: the files to copy and the two findings `D-10` and `D-11`
/// name.
///
/// Both finding lists hold the same `/`-joined site-relative path a [`CopyJob`] would carry, which
/// is the name AAP 0.4.7 gives the offending asset in the message — so the warning naming
/// `img/pic.png` and the copy destination `img/pic.png` are the same string, and SC-2's assertion
/// that a strict failure names the broken reference holds for a root deck and a nested one alike.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeckAssets {
    /// One job per distinct destination, in order of first appearance.
    pub jobs: Vec<CopyJob>,
    /// References inside the root that resolve to nothing, for `D-10`.
    pub missing: Vec<String>,
    /// References that normalise outside the root and are therefore not copied, for `D-11`.
    pub outside_root: Vec<String>,
}

/// The outcome of resolving one reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssetTarget {
    /// The asset exists inside the root; `dest_rel` is its site-root-relative destination.
    File {
        /// The file to copy.
        source: PathBuf,
        /// Its site-root-relative, `/`-joined destination.
        dest_rel: String,
    },
    /// The reference normalises to a path outside the root (`D-11`): skipped, never copied.
    OutsideRoot {
        /// The lexically relative path from the root, which begins with `../` for the escape that
        /// produced it and is what the message names.
        dest_rel: String,
    },
    /// The reference resolves inside the root but the file is absent (`D-10`).
    Missing {
        /// The site-root-relative path that was looked for.
        dest_rel: String,
    },
    /// The reference resolves inside the root to something that is not a copyable file — a
    /// directory, or the root itself.
    ///
    /// AAP 0.9.1 lists the first three variants; this fourth one is what lets the resolver say
    /// "not an asset" without inventing a `D-10` warning for a link to a folder, which AAP 0.4.7
    /// does not have and which would fail a `--strict` build over a perfectly ordinary link.
    NotAnAsset,
}

/// The resolved site favicon.
///
/// Derived from AAP 0.5.2, which gives this module the favicon copy alongside the deck assets but
/// names no function for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FaviconTarget {
    /// No `slides.favicon` was configured, so no `<link>` is emitted.
    Absent,
    /// The favicon exists; `file_name` is the name it takes at the site root, which is what the
    /// templates receive as the site-root-relative `favicon` path.
    File {
        /// The configured file, resolved against the config file's directory.
        source: PathBuf,
        /// Its final path component: the name it carries at the site root.
        file_name: String,
    },
    /// The configured favicon does not exist, so it is not linked and not copied.
    ///
    /// A dead `<link rel="icon">` is worse than none, so the caller passes `None` to the template.
    Missing {
        /// The resolved path that was looked for.
        path: PathBuf,
    },
}

/// Extracts every referenced local asset from a deck body (`FR-8`, AAP 0.9.1).
///
/// Returns the targets in order of first appearance, deduplicated by the target as normalised,
/// so `![a](img/pic.png)` and `![b](<img/pic.png>)` count once. A target keeps its `#fragment` or
/// `?query` here; dropping those is [`resolve_asset`]'s job, because a fragment selects a slide
/// rather than a file and only the resolver knows what it is looking for.
///
/// Non-asset references of every kind listed in this module's documentation are simply absent from
/// the result, with no diagnostic: they are not mistakes.
///
/// The function reads no file and cannot fail.
pub fn referenced_assets(body: &str) -> Vec<String> {
    let bytes = body.as_bytes();
    let mut references: Vec<String> = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let found =
            markdown_reference_at(body, index).or_else(|| attribute_reference_at(body, index));
        match found {
            Some((raw, next)) => {
                push_reference(&mut references, raw);
                index = next;
            }
            None => index += 1,
        }
    }
    references
}

/// Resolves one reference against the deck's directory and the input root (AAP 0.9.1, `FR-8`).
///
/// `deck` is the deck's source file, whose parent directory is the base of resolution, and `root`
/// is the `PATH` the build was given, which decides both containment and the destination inside
/// the site dir. For a single-file `PATH` the caller passes that file's parent as `root`.
///
/// A target whose literal path does not exist but whose percent-decoded form does is resolved
/// through the decoded form. That is derived from the two-sided encoding rule of AAP 0.3.2: index
/// hrefs are percent-encoded while the custom protocol decodes request paths, so a deck may
/// legitimately spell a space or a non-ASCII name either way.
///
/// Never fails: every outcome, including "this is not an asset at all", is an [`AssetTarget`].
pub fn resolve_asset(deck: &Path, asset: &str, root: &Path) -> AssetTarget {
    let reference = normalise_reference(asset);
    let target = file_part(&reference);
    let root = lexical_absolute(root);
    let deck = lexical_absolute(deck);
    let deck_dir = deck.parent().unwrap_or_else(|| Path::new(""));

    match found_at(&root, deck_dir, target) {
        Found::Copyable { source, dest_rel } => AssetTarget::File { source, dest_rel },
        Found::NotAnAsset => AssetTarget::NotAnAsset,
        Found::Absent { dest_rel } => match percent_decoded(target) {
            Some(decoded) => match found_at(&root, deck_dir, &decoded) {
                Found::Copyable { source, dest_rel } => AssetTarget::File { source, dest_rel },
                Found::NotAnAsset => AssetTarget::NotAnAsset,
                Found::Absent { .. } => AssetTarget::Missing { dest_rel },
                Found::Outside { dest_rel } => AssetTarget::OutsideRoot { dest_rel },
            },
            None => AssetTarget::Missing { dest_rel },
        },
        Found::Outside { dest_rel } => AssetTarget::OutsideRoot { dest_rel },
    }
}

/// Extracts and resolves everything one deck references, in a single pass.
///
/// The orchestrator `builder::build_site` calls during its plan phase: it reports `missing` as
/// [`Warning::MissingAsset`](crate::error::Warning::MissingAsset) and `outside_root` as
/// [`Warning::AssetOutsideRoot`](crate::error::Warning::AssetOutsideRoot) against this deck, then
/// copies each job during its commit phase. Repetition is collapsed on both sides — one job per
/// distinct destination, and one finding per distinct path, so a deck that shows the same image
/// five times produces one copy and, if it is absent, one warning.
pub fn collect_deck_assets(deck: &Path, body: &str, root: &Path) -> DeckAssets {
    let mut assets = DeckAssets::default();
    let mut destinations: HashSet<String> = HashSet::new();
    for reference in referenced_assets(body) {
        match resolve_asset(deck, &reference, root) {
            AssetTarget::File { source, dest_rel } => {
                if destinations.insert(dest_rel.clone()) {
                    assets.jobs.push(CopyJob { source, dest_rel });
                }
            }
            AssetTarget::Missing { dest_rel } => push_unique(&mut assets.missing, dest_rel),
            AssetTarget::OutsideRoot { dest_rel } => {
                push_unique(&mut assets.outside_root, dest_rel)
            }
            AssetTarget::NotAnAsset => {}
        }
    }
    assets
}

/// Resolves `config.slides.favicon` against the config file's directory (AAP 0.4.1, AAP 0.5.2).
///
/// A relative `slides.favicon` is resolved against the directory holding the config file, and
/// stands as it is when there is no config file at all, since a relative path used unchanged is
/// already resolved against the current working directory. The favicon is copied to the *site
/// root* rather than mirroring a source tree, because both templates link it by a
/// site-root-relative path and the index page has no directory of its own to reach back from.
///
/// Derived from AAP 0.5.2, which gives this module the favicon copy alongside the deck assets but
/// names no function for it.
pub fn favicon_target(config: &Config, config_dir: Option<&Path>) -> FaviconTarget {
    let Some(configured) = config.slides.favicon.as_deref() else {
        return FaviconTarget::Absent;
    };
    let resolved = match config_dir {
        Some(dir) if configured.is_relative() => dir.join(configured),
        _ => configured.to_path_buf(),
    };
    let file_name = match resolved.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => return FaviconTarget::Missing { path: resolved },
    };
    match fs::metadata(&resolved) {
        Ok(metadata) if metadata.is_file() => FaviconTarget::File {
            source: resolved,
            file_name,
        },
        _ => FaviconTarget::Missing { path: resolved },
    }
}

/// Why one [`copy`] failed, on the side of the operation that failed.
///
/// A copy reads one file and writes another, and a bare [`io::Error`] cannot say which side it came
/// from. The difference is the diagnostic's: a destination the site dir will not take is `D-13`,
/// naming the directory the user chose with `-d`, while a source that cannot be read is a file in
/// the user's own input tree — the one thing they must change (`NFR-8`).
#[derive(Debug)]
pub enum CopyError {
    /// The source file could not be read: it is missing, or its permissions refuse the read.
    Source {
        /// The file that was to be read.
        source: PathBuf,
        /// The operating system's description of why it could not be read.
        error: io::Error,
    },
    /// The destination could not be assembled, created or written inside the site dir.
    Destination {
        /// The destination the job named, spelled as the copy would have written it.
        destination: PathBuf,
        /// The operating system's description of why it could not be written.
        error: io::Error,
    },
}

impl std::fmt::Display for CopyError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CopyError::Source { source, error } => {
                write!(
                    formatter,
                    "cannot read the asset {}: {error}",
                    source.display()
                )
            }
            CopyError::Destination { destination, error } => {
                write!(formatter, "cannot write {}: {error}", destination.display())
            }
        }
    }
}

impl std::error::Error for CopyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            CopyError::Source { error, .. } | CopyError::Destination { error, .. } => Some(error),
        }
    }
}

/// Copies one job into `site_dir`, creating the directories it needs (`FR-8`).
///
/// The destination is assembled one `/`-separated segment at a time from `dest_rel`, never by
/// formatting a path onto the site root (AAP 0.16.1), and a segment that is empty, `.` or `..` is
/// refused — so even a destination this module did not produce itself can only name a file inside
/// the site dir.
///
/// # Errors
///
/// The failure says which side of the copy it came from, because the two are different diagnostics
/// (`NFR-8`): [`CopyError::Source`] is a file in the input tree that cannot be read, and
/// [`CopyError::Destination`] is the site dir refusing a file — a `dest_rel` this module will not
/// assemble included. The source is opened before anything is created, so a read-side failure is
/// classified as one even when the site dir is writable as well.
pub fn copy(job: &CopyJob, site_dir: &Path) -> Result<(), CopyError> {
    // Opening the source is what separates the two sides: this failure belongs to the input tree.
    // The copy below reopens it through `fs::copy`, which also carries the file's permissions over.
    fs::File::open(&job.source).map_err(|error| CopyError::Source {
        source: job.source.clone(),
        error,
    })?;
    let destination =
        copy_destination(site_dir, &job.dest_rel).map_err(|error| CopyError::Destination {
            destination: site_dir.join(&job.dest_rel),
            error,
        })?;
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).map_err(|error| CopyError::Destination {
            destination: destination.clone(),
            error,
        })?;
    }
    fs::copy(&job.source, &destination)
        .map_err(|error| CopyError::Destination { destination, error })?;
    Ok(())
}

/// One resolved candidate path, before its existence is known.
enum Found {
    /// A copyable file inside the root, with its site-root-relative destination.
    Copyable {
        /// The file to copy.
        source: PathBuf,
        /// Its site-root-relative, `/`-joined destination.
        dest_rel: String,
    },
    /// Something inside the root that is not a file: a directory, or the root itself.
    NotAnAsset,
    /// Nothing at that path inside the root.
    Absent {
        /// The site-root-relative path that was looked for.
        dest_rel: String,
    },
    /// A path that normalises outside the root.
    Outside {
        /// The path as seen from the root, `..` segments included.
        dest_rel: String,
    },
}

/// Resolves `target` against `deck_dir` and classifies where it lands relative to `root`.
///
/// `root` and `deck_dir` are absolute and folded, so containment is a component-wise prefix test
/// between two paths in the same shape — no substring matching on path text, and no
/// `fs::canonicalize`, whose answers would depend on which parts of the tree happen to exist.
///
/// A path that exists but cannot be read is reported as absent: it cannot be copied either way, and
/// `D-10` is the diagnostic that names it to the user.
fn found_at(root: &Path, deck_dir: &Path, target: &str) -> Found {
    if target.is_empty() {
        // Nothing to look for: an empty reference names no file, so it is not an asset at all and
        // must not produce a `D-10` naming nothing.
        return Found::NotAnAsset;
    }
    let candidate = lexical_absolute(&deck_dir.join(target));
    let dest_rel = match candidate.strip_prefix(root) {
        Ok(inside) => to_slash(inside),
        Err(_) => {
            return Found::Outside {
                dest_rel: relative_slash(root, &candidate),
            }
        }
    };
    match fs::metadata(&candidate) {
        Ok(metadata) if metadata.is_file() => Found::Copyable {
            source: candidate,
            dest_rel,
        },
        Ok(_) => Found::NotAnAsset,
        Err(_) => Found::Absent { dest_rel },
    }
}

/// Renders `target` relative to `root` as a `/`-joined string, `..` segments included.
///
/// Only a path that escaped the root reaches here, so the result legitimately begins with `../`:
/// that is what tells the user where the reference points and why it cannot be copied into a site
/// directory confined to the root the tool owns (DR-23).
fn relative_slash(root: &Path, target: &Path) -> String {
    let root: Vec<Component<'_>> = root.components().collect();
    let target: Vec<Component<'_>> = target.components().collect();
    let common = root
        .iter()
        .zip(target.iter())
        .take_while(|(left, right)| left == right)
        .count();
    let mut relative = PathBuf::new();
    for component in &root[common..] {
        if matches!(component, Component::Normal(_)) {
            relative.push("..");
        }
    }
    for component in &target[common..] {
        relative.push(component.as_os_str());
    }
    to_slash(&relative)
}

/// The percent-decoded spelling of `target`, when it differs from `target` itself.
///
/// Derived from the two-sided encoding rule of AAP 0.3.2: index hrefs are percent-encoded while the
/// custom protocol decodes what it receives, so a deck may name an asset with spaces or non-ASCII
/// characters either as written or encoded, and both spellings should find the same file.
fn percent_decoded(target: &str) -> Option<String> {
    if !target.contains('%') {
        return None;
    }
    let decoded = percent_decode_str(target).decode_utf8().ok()?;
    if decoded.as_ref() == target {
        return None;
    }
    Some(decoded.into_owned())
}

/// Records one raw target if it names a local file, once, in first-appearance order.
fn push_reference(references: &mut Vec<String>, raw: &str) {
    let target = normalise_reference(raw);
    if !is_asset_reference(&target) || references.iter().any(|known| known == &target) {
        return;
    }
    references.push(target);
}

/// Appends `value` unless an equal one is already recorded, keeping one diagnostic per path.
fn push_unique(values: &mut Vec<String>, value: String) {
    if !values.contains(&value) {
        values.push(value);
    }
}

/// Matches a Markdown image or link target whose `](` starts at `index`.
///
/// Returns the raw target between the parentheses and the index just past the closing one. Nested
/// parentheses are counted, so `![a](x(1).png)` yields `x(1).png`, and the scan gives up at a line
/// break: an unbalanced parenthesis must cost one line and never the rest of the deck.
fn markdown_reference_at(body: &str, index: usize) -> Option<(&str, usize)> {
    let bytes = body.as_bytes();
    if bytes.get(index) != Some(&b']') || bytes.get(index + 1) != Some(&b'(') {
        return None;
    }
    let start = index + 2;
    let mut depth = 1usize;
    let mut cursor = start;
    while let Some(&byte) = bytes.get(cursor) {
        match byte {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&body[start..cursor], cursor + 1));
                }
            }
            b'\n' => return None,
            _ => {}
        }
        cursor += 1;
    }
    None
}

/// Matches an asset attribute value whose name starts at `index`.
///
/// Returns the raw value and the index just past it. A name is read only where it starts a word, so
/// the `src` inside `data-src` or `srcset` is not taken for an attribute of its own, and a value
/// runs to its closing quote or, unquoted, to the first whitespace or `>`.
fn attribute_reference_at(body: &str, index: usize) -> Option<(&str, usize)> {
    if !body.is_char_boundary(index) {
        return None;
    }
    let bytes = body.as_bytes();
    if index > 0 && continues_name(bytes[index - 1]) {
        return None;
    }
    let mut name_end = index;
    while name_end < bytes.len() && is_name_byte(bytes[name_end]) {
        name_end += 1;
    }
    if name_end == index || !is_asset_attribute(&body[index..name_end]) {
        return None;
    }
    let mut equals = name_end;
    while equals < bytes.len() && is_ascii_space(bytes[equals]) {
        equals += 1;
    }
    if bytes.get(equals) != Some(&b'=') {
        return None;
    }
    let mut value_start = equals + 1;
    while value_start < bytes.len() && is_ascii_space(bytes[value_start]) {
        value_start += 1;
    }
    match bytes.get(value_start) {
        Some(&quote) if quote == b'"' || quote == b'\'' => {
            let mut end = value_start + 1;
            while end < bytes.len() && bytes[end] != quote {
                end += 1;
            }
            if end >= bytes.len() {
                return None;
            }
            Some((&body[value_start + 1..end], end + 1))
        }
        Some(_) => {
            let mut end = value_start;
            while end < bytes.len() && !is_ascii_space(bytes[end]) && bytes[end] != b'>' {
                end += 1;
            }
            Some((&body[value_start..end], end))
        }
        None => None,
    }
}

/// Whether `name` is one of the attributes whose value names a local file (`FR-8`).
fn is_asset_attribute(name: &str) -> bool {
    ASSET_ATTRIBUTES
        .iter()
        .any(|attribute| name.eq_ignore_ascii_case(attribute))
}

/// Whether `byte` can continue an attribute name.
fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b':')
}

/// Whether `byte` ends the word an attribute name has to start, so `data-src`'s `src` is not one.
fn continues_name(byte: u8) -> bool {
    is_name_byte(byte) || byte == b'.'
}

/// Whether `byte` separates an attribute name from its `=` or ends an unquoted value.
fn is_ascii_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

/// Normalises a raw target to the reference the rest of this module works with.
///
/// Surrounding whitespace goes first, then one pair of surrounding `<>` — the spelling Markdown
/// uses for a target containing spaces — then any trailing title, which is a tooltip
/// (`img.png "A title"` names the file `img.png`) rather than part of the path.
fn normalise_reference(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix('<') {
        if let Some(end) = rest.find('>') {
            return rest[..end].trim().to_owned();
        }
    }
    match trimmed.split_whitespace().next() {
        Some(first) => first.to_owned(),
        None => String::new(),
    }
}

/// The part of a reference that names a file: everything before a `#fragment` or `?query`.
///
/// A fragment selects a slide and a query selects an option, so neither belongs in the path that is
/// looked for on disk or copied into the site.
fn file_part(reference: &str) -> &str {
    let end = reference.find(['#', '?']).unwrap_or(reference.len());
    &reference[..end]
}

/// Whether a normalised reference names a relative local file this tool should copy (`FR-8`).
///
/// Everything else is passed over without a diagnostic, because it is not a mistake: an empty
/// target, a slide fragment or a query on the current page is not a file; a URL with a scheme or a
/// protocol-relative URL is somebody else's file; a site-root-absolute path is not a path this tool
/// owns and would break the page-relative URLs of AAP 0.4.6; and another deck has a page of its own
/// rather than being copied as an asset.
fn is_asset_reference(reference: &str) -> bool {
    let first = match reference.as_bytes().first() {
        Some(&first) => first,
        None => return false,
    };
    if matches!(first, b'#' | b'?' | b'/') {
        return false;
    }
    !has_uri_scheme(reference) && !has_deck_extension(file_part(reference))
}

/// Whether `reference` starts with a URI scheme, i.e. matches `^[A-Za-z][A-Za-z0-9+.\-]*:`.
fn has_uri_scheme(reference: &str) -> bool {
    let bytes = reference.as_bytes();
    match bytes.first() {
        Some(first) if first.is_ascii_alphabetic() => {}
        _ => return false,
    }
    for &byte in &bytes[1..] {
        match byte {
            b':' => return true,
            b'+' | b'.' | b'-' => {}
            _ if byte.is_ascii_alphanumeric() => {}
            _ => return false,
        }
    }
    false
}

/// Whether `path` carries the `md` extension, compared case-insensitively (`FR-8`, `FR-5`).
fn has_deck_extension(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(OsStr::new(DECK_EXTENSION)))
}

/// The destination inside `site_dir` for a `/`-joined relative path.
///
/// A destination reaching outside the site dir would put a copy somewhere the user never asked this
/// tool to write, so the segments are checked rather than trusted: `collect_deck_assets` never
/// produces such a path, and this refuses one that arrives by any other route.
fn copy_destination(site_dir: &Path, dest_rel: &str) -> io::Result<PathBuf> {
    if dest_rel.is_empty() {
        return Err(invalid_destination(dest_rel));
    }
    let mut destination = site_dir.to_path_buf();
    for segment in dest_rel.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(invalid_destination(dest_rel));
        }
        destination.push(segment);
    }
    Ok(destination)
}

/// The error a destination that is not a plain relative path produces.
fn invalid_destination(dest_rel: &str) -> io::Error {
    io::Error::new(
        ErrorKind::InvalidInput,
        format!("asset destination '{dest_rel}' is not a plain relative path"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes `contents` to `path`, creating the directories above it.
    fn write(path: &Path, contents: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create the fixture's parent directory");
        }
        fs::write(path, contents).expect("write the fixture file");
    }

    /// A temporary input root holding the decks and assets the resolution tests need.
    ///
    /// The directory is returned with the root so the caller keeps it alive: dropping it deletes
    /// the tree, and no test may write outside it.
    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let directory = tempfile::tempdir().expect("temporary directory");
        let root = directory.path().join("slides");
        write(&root.join("a.md"), "# Deck A\n");
        write(&root.join("img/pic.png"), "png bytes\n");
        write(&root.join("img/pic one.png"), "spaced bytes\n");
        write(&root.join("sub/c.md"), "# Deck C\n");
        write(&root.join("sub/img/pic.png"), "nested bytes\n");
        write(&directory.path().join("shared/logo.png"), "logo bytes\n");
        (directory, root)
    }

    #[test]
    fn markdown_images_and_links_yield_their_targets() {
        let body = concat!(
            "![alt](img/pic.png)\n",
            "\n",
            "[the notes](sub/notes.png)\n",
            "\n",
            "![parens](img/x(1).png)\n",
            "\n",
            "![angled](<img/my pic.png>)\n",
            "\n",
            "![titled](img/title.png \"A title\")\n",
        );
        assert_eq!(
            referenced_assets(body),
            vec![
                "img/pic.png",
                "sub/notes.png",
                "img/x(1).png",
                "img/my pic.png",
                "img/title.png",
            ]
        );
    }

    #[test]
    fn html_attribute_values_are_extracted_without_regard_to_case() {
        let body = concat!(
            "<img src=\"img/a.png\">\n",
            "<a href='docs/b.pdf'>b</a>\n",
            "<section data-background-image=\"img/bg.png\">\n",
            "<section data-background-video=\"media/clip.mp4\">\n",
            "<section data-background-iframe=\"frames/embed.html\">\n",
            "<section data-background=\"img/plain.png\">\n",
            "<img SRC=\"img/upper.png\">\n",
            "<img src=img/unquoted.png>\n",
            "<img data-src=\"img/lazy.png\" srcset=\"img/set.png 1x\">\n",
            "<section data-background-size=\"cover\">\n",
        );
        assert_eq!(
            referenced_assets(body),
            vec![
                "img/a.png",
                "docs/b.pdf",
                "img/bg.png",
                "media/clip.mp4",
                "frames/embed.html",
                "img/plain.png",
                "img/upper.png",
                "img/unquoted.png",
            ]
        );
    }

    #[test]
    fn references_that_are_not_local_files_are_passed_over() {
        let body = concat!(
            "[a](https://example.com/x.png)\n",
            "[b](HTTP://example.com/y.png)\n",
            "[c](//cdn.example.com/z.js)\n",
            "[d](mailto:me@example.com)\n",
            "![e](data:image/png;base64,AAAA)\n",
            "[f](#slide-2)\n",
            "[g](?print-pdf)\n",
            "[h](sub/other.md)\n",
            "[i](sub/other.MD)\n",
            "[j](sub/other.md#slide)\n",
            "<img src=\"/img/root.png\">\n",
            "<img src=\"\">\n",
            "[k](\n an unbalanced target)\n",
        );
        assert_eq!(referenced_assets(body), Vec::<String>::new());
    }

    #[test]
    fn duplicate_references_collapse_in_first_appearance_order() {
        let body = concat!(
            "![a](img/pic.png)\n",
            "![b](img/pic.png)\n",
            "![c](<img/pic.png>)\n",
            "![d](img/other.png)\n",
        );
        assert_eq!(
            referenced_assets(body),
            vec!["img/pic.png", "img/other.png"]
        );
    }

    #[test]
    fn a_reference_resolves_against_its_own_deck_directory() {
        let (_directory, root) = fixture();

        assert_eq!(
            resolve_asset(&root.join("a.md"), "img/pic.png", &root),
            AssetTarget::File {
                source: root.join("img/pic.png"),
                dest_rel: "img/pic.png".to_owned(),
            }
        );
        assert_eq!(
            resolve_asset(&root.join("sub/c.md"), "img/pic.png", &root),
            AssetTarget::File {
                source: root.join("sub/img/pic.png"),
                dest_rel: "sub/img/pic.png".to_owned(),
            }
        );
        assert_eq!(
            resolve_asset(&root.join("sub/c.md"), "../img/pic.png", &root),
            AssetTarget::File {
                source: root.join("img/pic.png"),
                dest_rel: "img/pic.png".to_owned(),
            }
        );
    }

    #[test]
    fn a_fragment_is_dropped_and_an_encoded_name_is_decoded() {
        let (_directory, root) = fixture();

        assert_eq!(
            resolve_asset(&root.join("a.md"), "img/pic.png#slide-2", &root),
            AssetTarget::File {
                source: root.join("img/pic.png"),
                dest_rel: "img/pic.png".to_owned(),
            }
        );
        assert_eq!(
            resolve_asset(&root.join("a.md"), "img/pic%20one.png", &root),
            AssetTarget::File {
                source: root.join("img/pic one.png"),
                dest_rel: "img/pic one.png".to_owned(),
            }
        );
    }

    #[test]
    fn absent_escaping_and_directory_references_are_kept_apart() {
        let (_directory, root) = fixture();

        assert_eq!(
            resolve_asset(&root.join("a.md"), "img/nope.png", &root),
            AssetTarget::Missing {
                dest_rel: "img/nope.png".to_owned(),
            }
        );
        assert_eq!(
            resolve_asset(&root.join("a.md"), "../shared/logo.png", &root),
            AssetTarget::OutsideRoot {
                dest_rel: "../shared/logo.png".to_owned(),
            }
        );
        assert_eq!(
            resolve_asset(&root.join("a.md"), "img", &root),
            AssetTarget::NotAnAsset
        );
        assert_eq!(
            resolve_asset(&root.join("a.md"), ".", &root),
            AssetTarget::NotAnAsset
        );
        assert_eq!(
            resolve_asset(&root.join("a.md"), "", &root),
            AssetTarget::NotAnAsset
        );
        assert_eq!(
            resolve_asset(&root.join("a.md"), "#slide-2", &root),
            AssetTarget::NotAnAsset
        );
    }

    #[test]
    fn collection_collapses_repeated_paths_on_every_list() {
        let (_directory, root) = fixture();
        let body = concat!(
            "![a](img/pic.png)\n",
            "![b](img/pic.png)\n",
            "![c](img/nope.png)\n",
            "![d](img/nope.png)\n",
            "![e](../shared/logo.png)\n",
            "![f](../shared/logo.png)\n",
        );

        let assets = collect_deck_assets(&root.join("a.md"), body, &root);
        assert_eq!(
            assets.jobs,
            vec![CopyJob {
                source: root.join("img/pic.png"),
                dest_rel: "img/pic.png".to_owned(),
            }]
        );
        assert_eq!(assets.missing, vec!["img/nope.png"]);
        assert_eq!(assets.outside_root, vec!["../shared/logo.png"]);
    }

    #[test]
    fn the_favicon_resolves_against_the_config_file_directory() {
        let (_directory, root) = fixture();
        write(&root.join("favicon.png"), "icon bytes\n");

        assert_eq!(
            favicon_target(&Config::default(), None),
            FaviconTarget::Absent
        );

        let mut config = Config::default();
        config.slides.favicon = Some(PathBuf::from("favicon.png"));
        assert_eq!(
            favicon_target(&config, Some(&root)),
            FaviconTarget::File {
                source: root.join("favicon.png"),
                file_name: "favicon.png".to_owned(),
            }
        );

        config.slides.favicon = Some(PathBuf::from("nope.png"));
        assert_eq!(
            favicon_target(&config, Some(&root)),
            FaviconTarget::Missing {
                path: root.join("nope.png"),
            }
        );
    }

    #[test]
    fn copying_creates_the_directories_the_asset_needs() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let source = directory.path().join("source/pic.png");
        write(&source, "png bytes\n");
        let site = directory.path().join("site");
        let job = CopyJob {
            source: source.clone(),
            dest_rel: "assets/img/pic.png".to_owned(),
        };

        copy(&job, &site).expect("the asset is copied");

        assert_eq!(
            fs::read(site.join("assets/img/pic.png")).expect("the copied file"),
            fs::read(&source).expect("the source file")
        );
    }

    #[test]
    fn copying_a_missing_source_names_the_source_not_the_site_dir() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let site = directory.path().join("site");
        let source = directory.path().join("slides/img/gone.png");
        let job = CopyJob {
            source: source.clone(),
            dest_rel: "img/gone.png".to_owned(),
        };

        let error = copy(&job, &site).expect_err("a missing source cannot be read");

        match &error {
            CopyError::Source {
                source: named,
                error: cause,
            } => {
                assert_eq!(named, &source, "the failure names the unreadable source");
                assert_eq!(cause.kind(), ErrorKind::NotFound, "the OS detail is kept");
            }
            other => panic!("expected a source-side failure, got {other:?}"),
        }
        let text = error.to_string();
        assert!(text.contains("cannot read the asset"), "{text}");
        assert!(text.contains(&source.display().to_string()), "{text}");
        assert!(
            !site.exists(),
            "a failed read creates nothing in the site dir"
        );
    }

    #[test]
    fn copying_into_a_destination_the_site_dir_cannot_take_names_it() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let source = directory.path().join("pic.png");
        write(&source, "png bytes\n");
        let site = directory.path().join("site");
        write(&site, "a file, not a directory");
        let job = CopyJob {
            source,
            dest_rel: "img/pic.png".to_owned(),
        };

        let error = copy(&job, &site).expect_err("a regular file cannot become the site dir");

        let expected = site.join("img/pic.png");
        match &error {
            CopyError::Destination { destination, .. } => {
                assert_eq!(destination, &expected, "the failure names the destination");
            }
            other => panic!("expected a destination-side failure, got {other:?}"),
        }
        let text = error.to_string();
        assert!(text.contains("cannot write"), "{text}");
        assert!(text.contains(&expected.display().to_string()), "{text}");
    }

    #[test]
    fn copying_refuses_a_destination_outside_the_site_dir() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let source = directory.path().join("pic.png");
        write(&source, "png bytes\n");
        let site = directory.path().join("site");
        let job = CopyJob {
            source,
            dest_rel: "../escape.png".to_owned(),
        };

        let error = copy(&job, &site).expect_err("a traversing destination is refused");

        // A destination this module will not assemble is still the site dir's refusal, not the
        // source's: the file it points at is readable, so only the destination can be at fault.
        match &error {
            CopyError::Destination {
                destination,
                error: cause,
            } => {
                assert_eq!(destination, &site.join("../escape.png"));
                assert_eq!(cause.kind(), ErrorKind::InvalidInput);
            }
            other => panic!("expected a destination-side failure, got {other:?}"),
        }
        assert!(!directory.path().join("escape.png").exists());
    }
}
