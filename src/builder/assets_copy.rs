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
//! **Code is not a reference.** A deck that documents its own markup quotes it in a fenced block or
//! an inline span, and a `src="missing.png"` inside one is a sample rather than a file the deck
//! needs: reading it would report `D-10` for a file that was never meant to exist and, under
//! `--strict`, fail the build over a perfectly good deck. The scan therefore steps over a fenced
//! block — up to three leading spaces, then a run of three or more backticks or of three or more
//! tildes, to the line that closes it with a run of the same character at least as long, or to the
//! end of the body when it is never closed — and over an inline span — a run of N backticks to the
//! next unescaped run of exactly N inside the block the opener sits in, which may cross a plain
//! line break, or just the run itself when the block ends first or the run is escaped. The block
//! bound matters: a stray backtick in one paragraph must not pair with another paragraph's stray
//! backtick and swallow the genuine references written between them, which would drop their copies
//! with no diagnostic at all, so every ambiguity is settled towards finding the reference rather
//! than towards dropping it. A code block indented by four spaces is deliberately *not* recognised
//! as a fence: an indented `src=` is as likely to be real HTML inside a nested element as a sample,
//! and skipping it would drop a copy the page needs, which is worse than the warning it avoids.
//!
//! **What is not an asset.** Anything that is not a relative local file is passed over silently
//! (`FR-8`: absolute URLs are left untouched): an empty target, a `#fragment` or `?query` target,
//! a protocol-relative `//host/…`, any target carrying a URI scheme (`http:`, `https:`, `data:`,
//! `mailto:`, `tel:`, `ftp:`), a link to another `.md` deck, and a site-root-absolute `/path`,
//! which is not a path this tool owns and would break the page-relative URLs of AAP 0.4.6.
//!
//! **Where an asset goes.** A reference is resolved against the *deck's own directory*, because
//! that is what a relative path in the deck means (AAP 0.4.6), and its destination is its path
//! relative to the input root, carried as path components: `b.md` referencing `img/pic.png` copies
//! it to `img/pic.png`, and `sub/c.md` referencing `../img/pic.png` copies it to the same place. A
//! reference that resolves outside the input root would land outside the site directory this tool
//! owns, so it is reported (`D-11`, DR-23) and not copied — the user is told where it points and
//! where that is relative to, instead of a file appearing somewhere nobody asked for.
//!
//! Containment is decided in the shape the filesystem gives a path, not only in the shape the deck
//! spelled: `![a](../../secret.png)` is refused for folding out of the root, and `![a](linked.png)`
//! where `linked.png` is a symbolic link to the same file is refused for the same reason once the
//! link is resolved. The two are one escape with two spellings and produce one `D-11` finding; a
//! link whose target stays inside the root is copied like the file it names.
//!
//! The destination is a `PathBuf` from the moment it is derived to the moment the file is written
//! (AAP 0.16.1: build every site-relative path with `Path`/`PathBuf` and convert to a URL only at
//! the last moment), so an asset under a directory whose name is not valid UTF-8 is copied to the
//! name it really carries. Only the `D-10` and `D-11` findings render a path as text, through the
//! deliberately lossy [`to_slash`], because there a message is the only thing the path becomes.
//!
//! A reference is trimmed exactly once on the way there. [`referenced_assets`] takes off the
//! surrounding `<>` Markdown uses for a target containing spaces and any trailing title (AAP
//! 0.9.1), and the resolver that follows takes the target as it stands: `![angled](<img/my pic.png>)`
//! is copied to `img/my pic.png`, not to the `img/my` a second trim would leave behind.
//!
//! **What is not done here.** This module prints nothing, exits nothing and builds no diagnostic of
//! its own: it returns its findings and `builder::build_site` turns them into
//! [`Warning::MissingAsset`](crate::error::Warning::MissingAsset) and
//! [`Warning::AssetOutsideRoot`](crate::error::Warning::AssetOutsideRoot) through the strict-aware
//! diagnostics, which is the one place `--strict` escalates a warning into a failure (AAP 0.4.8).
//! Everything that touches the filesystem is in [`resolve_asset`] and the private resolver it
//! shares with [`collect_deck_assets`], [`favicon_target`] and [`copy`]; [`referenced_assets`] is a
//! pure function of the body string, which is what keeps the scanner's tests free of temporary
//! files.
//!
//! The first containment test is the lexical fold and the second is the resolved one, in that
//! order. A missing asset has to be reported by its intended location, and `fs::canonicalize`
//! refuses a path that does not exist, so the spelling is what decides "not here" (`D-10`). The
//! spelling cannot decide "inside" on its own, because a path that stays under the root as written
//! may leave it once the filesystem follows a link; a candidate that resolves to a file is
//! therefore also required to be inside the root in the shape `discover::is_inside_dir` compares —
//! the crate's one answer to "which directory does this spelling name", which sees through a link
//! exactly as the `D-14` guard does. No `regex` crate either — AAP 0.9.1 fixes the dependency list,
//! and the scanning below is hand-written to stay inside it.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};

use percent_encoding::percent_decode_str;

use crate::builder::discover::{is_inside_dir, lexical_absolute, to_slash};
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

/// The shortest run of backticks or tildes that opens or closes a fenced code block.
const FENCE_LENGTH: usize = 3;

/// The most leading spaces a fenced code block may carry before its run of markers.
const FENCE_INDENT: usize = 3;

/// The fewest `-`, `*` or `_` characters a line may carry and still be a thematic break, which is
/// also how a deck spells a reveal.js slide separator.
const BREAK_LENGTH: usize = 3;

/// One copy operation: a source file inside the input root and the path it takes relative to the
/// site dir (AAP 0.4.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyJob {
    /// The file to read, as resolved from the deck's directory.
    pub source: PathBuf,
    /// Where it goes, relative to the site dir: `img/pic.png` for a deck at the root,
    /// `sub/img/pic.png` for the same reference written in `sub/c.md`. Carried as path components
    /// rather than as text so that a component which is not valid UTF-8 reaches the copy unchanged
    /// (AAP 0.16.1); [`copy`] joins it onto the site dir one component at a time.
    pub dest_rel: PathBuf,
}

/// Everything one deck's body references: the files to copy and the two findings `D-10` and `D-11`
/// name.
///
/// Both finding lists hold the same site-relative path a [`CopyJob`] would carry, rendered as the
/// `/`-joined text AAP 0.4.7 puts in the message — so the warning naming `img/pic.png` and the
/// copy destination `img/pic.png` name the same file, and SC-2's assertion that a strict failure
/// names the broken reference holds for a root deck and a nested one alike. That rendering is the
/// lossy one [`to_slash`] gives, which is right for a message: a finding is text, while the
/// destination it describes stays a real path.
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
        /// Its site-root-relative destination, as path components (AAP 0.16.1).
        dest_rel: PathBuf,
    },
    /// The reference resolves outside the root (`D-11`): skipped, never copied.
    OutsideRoot {
        /// The path the reference names, relative to the root: `../shared/logo.png` for a spelling
        /// that folds out of it, and the reference's own site-relative path for a link whose target
        /// leaves the root once it is resolved. Either way it is what the message names.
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
/// names no function for it. A configured path is confined to the directory it resolves against
/// (`D-11`, DR-23), so a favicon can only ever be a file the user offered this tool along with the
/// site, never one it was pointed at from somewhere else on the filesystem.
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
    /// The configured favicon resolves outside the config file's directory (`D-11`, DR-23), so it
    /// is neither copied nor linked.
    ///
    /// Copying it would publish a file the user never offered the tool, and the `<link rel="icon">`
    /// would name it on every page. A link inside that directory whose target leaves it is refused
    /// the same way, because the containment test resolves links rather than comparing spellings.
    /// Reported before existence is even looked at, so the diagnostic states the rule instead of
    /// "missing" (`D-11`, not `D-10`).
    OutsideRoot {
        /// The resolved path that escaped the directory it is confined to.
        path: PathBuf,
    },
}

/// Extracts every referenced local asset from a deck body (`FR-8`, AAP 0.9.1).
///
/// Returns the targets in order of first appearance, deduplicated by the target as normalised,
/// so `![a](img/pic.png)` and `![b](<img/pic.png>)` count once. A target keeps its `#fragment` or
/// `?query` here; dropping those is `resolve_normalised_reference`'s job, because a fragment
/// selects a slide rather than a file and only the resolver knows what it is looking for.
///
/// **Every target returned is normalised** — its surrounding `<>` and any trailing title are
/// already gone (AAP 0.9.1) — so a caller that resolves one must not normalise it again: a second
/// pass would split `<img/my pic.png>` at its space. [`collect_deck_assets`] therefore resolves
/// through `resolve_normalised_reference`, and [`resolve_asset`] is the entry point for a raw
/// target straight out of a deck.
///
/// Non-asset references of every kind listed in this module's documentation are simply absent from
/// the result, with no diagnostic: they are not mistakes.
///
/// The function reads no file and cannot fail.
pub fn referenced_assets(body: &str) -> Vec<String> {
    let bytes = body.as_bytes();
    let mut references = Distinct::default();
    let mut index = 0;
    while index < bytes.len() {
        if let Some(after_code) = code_skip_at(body, index) {
            index = after_code;
            continue;
        }
        let found =
            markdown_reference_at(body, index).or_else(|| attribute_reference_at(body, index));
        match found {
            Some((raw, next)) => {
                // What the scanner matched is raw — it still carries the surrounding `<>` and any
                // title the deck wrote — so it is normalised before it is tested or deduplicated,
                // and one target spelled two ways is recorded once (AAP 0.9.1).
                let target = normalise_reference(raw);
                if is_asset_reference(&target) {
                    references.push(target);
                }
                index = next;
            }
            None => index += 1,
        }
    }
    references.into_ordered()
}

/// Resolves one raw target against the deck's directory and the input root (AAP 0.9.1, `FR-8`).
///
/// `deck` is the deck's source file, whose parent directory is the base of resolution, and `root`
/// is the `PATH` the build was given, which decides both containment and the destination inside
/// the site dir. For a single-file `PATH` the caller passes that file's parent as `root`.
///
/// The argument is a *raw* target — the span a deck spells — so this entry point normalises it
/// first: surrounding whitespace, the surrounding `<>` Markdown uses for a target containing
/// spaces, and a trailing `"…"`/`'…'` title all come off (`normalise_reference`), which is the
/// trimming AAP 0.9.1 fixes for the scanner's targets. A caller that already holds a normalised
/// reference must not come through here, because normalising it twice splits it at its first
/// space; [`collect_deck_assets`] calls `resolve_normalised_reference` instead, and a direct
/// caller of this function passes what the deck wrote.
///
/// A target whose literal path does not exist but whose percent-decoded form does is resolved
/// through the decoded form. That is derived from the two-sided encoding rule of AAP 0.3.2: index
/// hrefs are percent-encoded while the custom protocol decodes request paths, so a deck may
/// legitimately spell a space or a non-ASCII name either way.
///
/// Never fails: every outcome, including "this is not an asset at all", is an [`AssetTarget`].
pub fn resolve_asset(deck: &Path, asset: &str, root: &Path) -> AssetTarget {
    resolve_normalised_reference(deck, &normalise_reference(asset), root)
}

/// Resolves a reference that is already normalised, as [`referenced_assets`] hands it over.
///
/// The `<>` and title trimming of `normalise_reference` has already happened, so it must not
/// happen again here: `<img/my pic.png>` normalised a second time would lose everything from the
/// space on and look for `img/my`. That is why [`collect_deck_assets`] resolves through this
/// function rather than through [`resolve_asset`], and why the destination an asset is copied to is
/// the path the deck named (AAP 0.4.6).
///
/// Beyond the resolution rules [`resolve_asset`] documents, this one drops a `#fragment` or
/// `?query` from the reference ([`file_part`]), since a fragment selects a slide rather than a
/// file, and falls back to the percent-decoded spelling of a target whose literal form is absent.
fn resolve_normalised_reference(deck: &Path, reference: &str, root: &Path) -> AssetTarget {
    let target = file_part(reference);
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
///
/// The references it resolves are [`referenced_assets`]' normalised targets, so each one reaches
/// the filesystem exactly as the deck spelled it and is copied to its path relative to the input
/// root (AAP 0.4.6).
pub fn collect_deck_assets(deck: &Path, body: &str, root: &Path) -> DeckAssets {
    let mut assets = DeckAssets::default();
    let mut destinations: HashSet<PathBuf> = HashSet::new();
    // One accumulator per finding list, so a repeated path costs one set lookup rather than a walk
    // over the list built so far.
    let mut missing = Distinct::default();
    let mut outside_root = Distinct::default();
    for reference in referenced_assets(body) {
        // [`referenced_assets`] returns normalised targets, so they are resolved without going
        // through `normalise_reference` a second time (see `resolve_normalised_reference`).
        match resolve_normalised_reference(deck, &reference, root) {
            AssetTarget::File { source, dest_rel } => {
                if destinations.insert(dest_rel.clone()) {
                    assets.jobs.push(CopyJob { source, dest_rel });
                }
            }
            AssetTarget::Missing { dest_rel } => missing.push(dest_rel),
            AssetTarget::OutsideRoot { dest_rel } => outside_root.push(dest_rel),
            AssetTarget::NotAnAsset => {}
        }
    }
    assets.missing = missing.into_ordered();
    assets.outside_root = outside_root.into_ordered();
    assets
}

/// The directory a configured `slides.favicon` is confined to (`D-11`, DR-23).
///
/// A relative `slides.favicon` resolves against the config file's directory (AAP 0.4.1), so that
/// directory is the tree the favicon has to stay inside: it is where the user offered the file, and
/// anything else on the filesystem is a file this tool was never given. With no config file there
/// is nothing to resolve against and a relative path already stands against the working directory,
/// so `.` is the base.
pub(crate) fn favicon_base(config_dir: Option<&Path>) -> &Path {
    config_dir.unwrap_or(Path::new("."))
}

/// Resolves `config.slides.favicon` against the config file's directory (AAP 0.4.1, AAP 0.5.2).
///
/// A relative `slides.favicon` is resolved against the directory holding the config file, and
/// stands as it is when there is no config file at all, since a relative path used unchanged is
/// already resolved against the current working directory. The favicon is copied to the *site
/// root* rather than mirroring a source tree, because both templates link it by a
/// site-root-relative path and the index page has no directory of its own to reach back from.
///
/// That directory is also the boundary the configured path is held to (`D-11`, DR-23): a favicon
/// spelled `../../etc/passwd`, or one naming an absolute path somewhere else, is answered with
/// [`FaviconTarget::OutsideRoot`] rather than being read, copied to the site root and linked from
/// every page. The containment test runs before the existence test, so the answer states the rule
/// instead of "missing", and it compares resolved shapes, so a link that sits inside the directory
/// while pointing out of it is refused as well.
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
    if !is_inside_dir(favicon_base(config_dir), &resolved) {
        return FaviconTarget::OutsideRoot { path: resolved };
    }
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
/// The destination is assembled one path component at a time from `dest_rel` — a [`PathBuf`], so a
/// name that is not valid UTF-8 is copied to the name it really carries — never by formatting a
/// path onto the site root (AAP 0.16.1), and a component that is not a plain name is refused, so
/// even a destination this module did not produce itself can only name a file inside the site dir.
/// `dest_rel` is the asset's own path relative to `root` (AAP 0.4.6), so the copy lands where the
/// page referring to it will look.
///
/// The source is confined to `root`, the input root the plan resolved the reference against
/// (`D-11`, DR-23), and the copy asks that question twice: once before it opens the source and once
/// more with the source's handle held, which is the handle the bytes are then read from. The plan
/// made the same decision when it was made, but a plan and a commit are two moments — a path inside
/// the root then can be a link leading out of it now — so asking once is a window, not a rule.
///
/// # Errors
///
/// The failure says which side of the copy it came from, because the two are different diagnostics
/// (`NFR-8`): [`CopyError::Source`] is a file in the input tree that cannot be read — or one that
/// no longer resolves inside `root` — and [`CopyError::Destination`] is the site dir refusing a
/// file, a `dest_rel` this module will not assemble included. The source is opened, and its
/// containment asked, before anything is created, so a read-side failure is classified as one even
/// when the site dir is writable as well, and it leaves nothing behind in the site dir.
pub fn copy(job: &CopyJob, root: &Path, site_dir: &Path) -> Result<(), CopyError> {
    // The plan answered this of the same path (`found_at`); the copy answers it again, because the
    // plan's own build stands between the two.
    require_inside_root(job, root)?;
    // Opening the source is what separates the two sides: this failure belongs to the input tree.
    let mut source = fs::File::open(&job.source).map_err(|error| CopyError::Source {
        source: job.source.clone(),
        error,
    })?;
    // With the handle open, the path is asked once more, and it is this answer that the bytes below
    // are read under: a link planted between the plan and the `open` above is refused here, before
    // anything has been created. Copying through the handle instead of reopening the path is what
    // leaves no second resolution for a link to answer.
    require_inside_root(job, root)?;
    // Only a regular file is an asset. A directory, a device or a fifo inside the root is not
    // something a reference can publish, and `io::copy` would fail over the last two or wait on
    // them forever.
    let metadata = source.metadata().map_err(|error| CopyError::Source {
        source: job.source.clone(),
        error,
    })?;
    if !metadata.is_file() {
        return Err(CopyError::Source {
            source: job.source.clone(),
            error: io::Error::new(ErrorKind::InvalidInput, "it is not a regular file"),
        });
    }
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
    let mut file = fs::File::create(&destination).map_err(|error| CopyError::Destination {
        destination: destination.clone(),
        error,
    })?;
    io::copy(&mut source, &mut file).map_err(|error| CopyError::Destination {
        destination: destination.clone(),
        error,
    })?;
    // The mode comes over with the bytes, as the `fs::copy` this replaced carried it: an asset in
    // the site tree is the file the input tree holds, not whatever the creating call left behind.
    fs::set_permissions(&destination, metadata.permissions())
        .map_err(|error| CopyError::Destination { destination, error })?;
    Ok(())
}

/// Requires `job`'s source to resolve inside `root`, the tree the site is built from (`D-11`,
/// DR-23).
///
/// The question and the rule are [`is_inside_dir`]'s, which is the crate's one answer to "which
/// directory does this spelling name" and therefore the answer the plan's own containment check
/// gives. What differs is when it is asked: the plan asks it of a path, and [`copy`] asks it of the
/// same path with the source already open, so a path that has become a link out of the tree since
/// the plan is refused rather than followed. The refusal is a read-side failure because the source
/// is the file the user has to put back, and its cause says where the path now leads and that
/// nothing was copied.
fn require_inside_root(job: &CopyJob, root: &Path) -> Result<(), CopyError> {
    if is_inside_dir(root, &job.source) {
        return Ok(());
    }
    Err(CopyError::Source {
        source: job.source.clone(),
        error: io::Error::new(
            ErrorKind::PermissionDenied,
            format!(
                "it now resolves outside {} and was not copied",
                root.display()
            ),
        ),
    })
}

/// One resolved candidate path, and where it lands relative to the root.
enum Found {
    /// A copyable file inside the root, with its site-root-relative destination.
    Copyable {
        /// The file to copy.
        source: PathBuf,
        /// Its site-root-relative destination, as path components (AAP 0.16.1).
        dest_rel: PathBuf,
    },
    /// Something inside the root that is not a file: a directory, or the root itself.
    NotAnAsset,
    /// Nothing at that path inside the root.
    Absent {
        /// The site-root-relative path that was looked for.
        dest_rel: String,
    },
    /// A path that resolves outside the root: a spelling that folds out of it, or a link inside it
    /// whose target leaves it.
    Outside {
        /// The path as seen from the root: `..` segments for a spelling that escaped by folding, and
        /// the reference's own site-relative path for a link that escaped once resolved.
        dest_rel: String,
    },
}

/// Resolves `target` against `deck_dir` and classifies where it lands relative to `root`.
///
/// `root` and `deck_dir` are absolute and folded, so the first containment decision is a
/// component-wise prefix test between two paths in the same shape — no substring matching on path
/// text, and no `fs::canonicalize` yet, whose answer would depend on which parts of the tree happen
/// to exist. That test is what keeps a missing asset reported by its intended location (`D-10`).
///
/// It cannot be the only one. A path that stays inside the root as written may leave it once the
/// filesystem resolves it, which is what a symbolic link inside the root pointing outside it does;
/// following the link would copy a file from outside the tree the tool owns into the site it
/// publishes. A candidate that resolves to a file is therefore also required to be inside the root
/// in the shape `discover::is_inside_dir` compares, and one that is not is `D-11` — the same
/// finding the lexical escape produces, because the two are one escape with two spellings (DR-23).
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
    let inside = match candidate.strip_prefix(root) {
        Ok(inside) => inside,
        Err(_) => {
            return Found::Outside {
                dest_rel: relative_slash(root, &candidate),
            }
        }
    };
    // The destination keeps `inside`'s own components, so a name that is not valid UTF-8 is the
    // name the asset is copied under (AAP 0.16.1). The two findings below do render it as text,
    // which is what a message needs.
    let dest_rel = inside.to_path_buf();
    match fs::metadata(&candidate) {
        // The spelling is inside the root, but a link may still lead out of it: the resolved shape
        // is what the copy's containment rule is judged in (`D-11`, DR-23).
        Ok(metadata) if metadata.is_file() && !is_inside_dir(root, &candidate) => Found::Outside {
            dest_rel: relative_slash(root, &candidate),
        },
        Ok(metadata) if metadata.is_file() => Found::Copyable {
            source: candidate,
            dest_rel,
        },
        Ok(_) => Found::NotAnAsset,
        Err(_) => Found::Absent {
            dest_rel: to_slash(&dest_rel),
        },
    }
}

/// Renders `target` relative to `root` as a `/`-joined string, `..` segments included.
///
/// Only a path that escaped the root reaches here, by its spelling or — inside the tree as written
/// — through a link that left it, so the result legitimately begins with `../` in the first case
/// and names the reference's own site-relative path in the second. Either way it is what tells the
/// user where the reference points and why it cannot be copied into a site directory confined to
/// the root the tool owns (DR-23).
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

/// Distinct strings in first-appearance order, with a set behind the membership test.
///
/// [`referenced_assets`]' result and the two finding lists of [`DeckAssets`] are ordered by first
/// appearance and hold one entry per distinct value, so this is the one place that deduplicates
/// them: `ordered` is what the caller receives, and `seen` answers "already recorded?" without
/// walking it. Searching `ordered` for each new value instead made extraction quadratic in the
/// number of references — n distinct targets cost n(n-1)/2 string comparisons, which is seconds for
/// a deck of 10^5 references — and every `serve` rebuild paid that again.
#[derive(Default)]
struct Distinct {
    /// The values in first-appearance order: the result the caller gets.
    ordered: Vec<String>,
    /// The same values, for a constant-time membership test.
    seen: HashSet<String>,
}

impl Distinct {
    /// Records `value` unless an equal one is already recorded, keeping one entry per value.
    fn push(&mut self, value: String) {
        if self.seen.insert(value.clone()) {
            self.ordered.push(value);
        }
    }

    /// The recorded values, in first-appearance order.
    fn into_ordered(self) -> Vec<String> {
        self.ordered
    }
}

/// Skips the code that starts at `index`, returning the index just past it (`FR-8`, `D-10`).
///
/// Code is not a reference: a deck that documents its own markup carries samples such as
/// `src="missing.png"` in a fenced block or an inline span, and reading one as a reference would
/// report `D-10` for a file that was never meant to exist and fail a `--strict` build over a
/// perfectly good deck. A fenced block is recognised only at the start of a line, because that is
/// the only place a fence opens; an inline span is recognised wherever its backticks are.
///
/// A run of backticks preceded by an odd number of consecutive backslashes is escaped literal text
/// rather than a delimiter: it opens no span, so only the run itself is stepped over and what
/// follows it is still scanned for references.
///
/// `None` means no code starts here, so the caller looks for a reference at this position instead.
fn code_skip_at(body: &str, index: usize) -> Option<usize> {
    let bytes = body.as_bytes();
    if index == 0 || bytes.get(index - 1) == Some(&b'\n') {
        if let Some(after_fence) = fenced_block_end(bytes, index) {
            return Some(after_fence);
        }
    }
    if bytes.get(index) != Some(&b'`') {
        return None;
    }
    let run = code_run(bytes, index);
    if is_escaped_run(bytes, index) {
        return Some(index + run);
    }
    Some(code_span_end(bytes, index, run))
}

/// The opening fence on the line that starts at `line_start`: its first marker's index, its marker
/// character and the length of its run.
///
/// An opening fence is a run of [`FENCE_LENGTH`] or more backticks or tildes, indented by at most
/// three spaces, with an optional info string after it. A fourth leading space makes the line
/// ordinary text or an indented code block rather than a fence, so such a line is not treated as
/// one here.
fn fence_opener_at(bytes: &[u8], line_start: usize) -> Option<(usize, u8, usize)> {
    let mut open = line_start;
    let mut indent = 0;
    while bytes.get(open) == Some(&b' ') && indent < FENCE_INDENT {
        open += 1;
        indent += 1;
    }
    let marker = *bytes.get(open)?;
    if marker != b'`' && marker != b'~' {
        return None;
    }
    let run = code_run(bytes, open);
    if run < FENCE_LENGTH {
        return None;
    }
    Some((open, marker, run))
}

/// The end of the fenced block whose line starts at `line_start`, when a fence opens there.
///
/// Whether the line opens a fence at all is [`fence_opener_at`]'s rule.
fn fenced_block_end(bytes: &[u8], line_start: usize) -> Option<usize> {
    let (open, marker, run) = fence_opener_at(bytes, line_start)?;
    Some(fence_end(bytes, open + run, marker, run))
}

/// The index of the line that closes the fenced block whose content starts at `from`.
///
/// The returned index is the end of the closing line itself, so a reference written on the line
/// after the fence is still scanned. A block that is never closed ends at the end of the body,
/// which is where the renderer ends it too.
fn fence_end(bytes: &[u8], from: usize, marker: u8, open_run: usize) -> usize {
    let mut line = line_end(bytes, from).saturating_add(1);
    while line < bytes.len() {
        let end = line_end(bytes, line);
        if closes_fence(&bytes[line..end], marker, open_run) {
            return end;
        }
        line = end.saturating_add(1);
    }
    bytes.len()
}

/// Whether `line` is the closing fence for an opener of `open_run` `marker` characters.
///
/// The fence has to be the line's first non-space content and at least as long as the opener, and
/// nothing but spaces, tabs or a carriage return may follow it.
fn closes_fence(line: &[u8], marker: u8, open_run: usize) -> bool {
    let mut cursor = 0;
    while line.get(cursor) == Some(&b' ') {
        cursor += 1;
    }
    if line.get(cursor) != Some(&marker) {
        return false;
    }
    let run = code_run(line, cursor);
    run >= open_run
        && line[cursor + run..]
            .iter()
            .all(|&byte| matches!(byte, b' ' | b'\t' | b'\r'))
}

/// The index just past the code span opened by `run` backticks at `index`.
///
/// The span closes at the next unescaped run of exactly `run` backticks inside the block the
/// opener sits in, and it may cross a plain line break within that block, which is what CommonMark
/// allows. Reaching a line that opens a new block first, or the end of the body, means there is no
/// closing run: the backticks are then ordinary text and only the opening run itself is skipped, so
/// a stray backtick never swallows the references written after it.
fn code_span_end(bytes: &[u8], index: usize, run: usize) -> usize {
    let mut cursor = index + run;
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'\n' if starts_new_block(bytes, cursor + 1) => return index + run,
            b'`' => {
                let closing = code_run(bytes, cursor);
                if closing == run && !is_escaped_run(bytes, cursor) {
                    return cursor + run;
                }
                cursor += closing;
            }
            _ => cursor += 1,
        }
    }
    index + run
}

/// Whether the backtick run at `index` is escaped literal text rather than a code-span delimiter.
///
/// A run preceded by an odd number of consecutive backslashes is an escaped backtick (`` \` ``):
/// the CommonMark inline scanner reads the pair as text, so it opens no span and closes none. Two
/// backslashes escape each other instead, which leaves the run active.
fn is_escaped_run(bytes: &[u8], index: usize) -> bool {
    let mut cursor = index;
    let mut backslashes = 0;
    while cursor > 0 && bytes[cursor - 1] == b'\\' {
        cursor -= 1;
        backslashes += 1;
    }
    backslashes % 2 == 1
}

/// Whether the line starting at `line_start` opens a new Markdown block.
///
/// A code span is parsed inside one block, so it cannot reach a closing run across a block boundary.
/// After at most [`FENCE_INDENT`] leading spaces, a line begins a block when it is blank or
/// whitespace only, opens a fence, is an ATX heading, opens a blockquote, opens a list item, or is a
/// thematic break or slide separator. Anything else is inside the block — ordinary prose, including
/// the continuation line of one paragraph — so a span may cross that line break.
fn starts_new_block(bytes: &[u8], line_start: usize) -> bool {
    let start = line_start.min(bytes.len());
    let line = &bytes[start..line_end(bytes, start)];
    let line = match line.split_last() {
        Some((&b'\r', head)) => head,
        _ => line,
    };
    if line.iter().all(|&byte| matches!(byte, b' ' | b'\t')) {
        return true;
    }
    let indent = line.iter().take_while(|&&byte| byte == b' ').count();
    if indent > FENCE_INDENT {
        return false;
    }
    let content = &line[indent..];
    fence_opener_at(bytes, start).is_some()
        || opens_atx_heading(content)
        || content.first() == Some(&b'>')
        || opens_list_item(content)
        || is_thematic_break(content)
}

/// Whether `content` is an ATX heading marker: `#` followed by a space or the end of the line.
fn opens_atx_heading(content: &[u8]) -> bool {
    content.first() == Some(&b'#') && matches!(content.get(1), None | Some(&b' '))
}

/// Whether `content` opens a list item: `-`, `*` or `+` and then a space or tab, or digits and then
/// `.` or `)` and then a space or tab.
fn opens_list_item(content: &[u8]) -> bool {
    match content.first() {
        Some(&b'-' | &b'*' | &b'+') => {
            matches!(content.get(1), Some(&b' ') | Some(&b'\t'))
        }
        Some(first) if first.is_ascii_digit() => {
            let digits = content
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count();
            matches!(content.get(digits), Some(&b'.') | Some(&b')'))
                && matches!(content.get(digits + 1), Some(&b' ') | Some(&b'\t'))
        }
        _ => false,
    }
}

/// Whether `content` is a thematic break or a reveal.js slide separator: [`BREAK_LENGTH`] or more
/// `-`, `*` or `_` of one kind, with spaces allowed between them and nothing else on the line.
fn is_thematic_break(content: &[u8]) -> bool {
    let mut marker: Option<u8> = None;
    let mut count = 0;
    for &byte in content {
        match byte {
            b' ' => {}
            b'-' | b'*' | b'_' if marker.unwrap_or(byte) == byte => {
                marker = Some(byte);
                count += 1;
            }
            _ => return false,
        }
    }
    count >= BREAK_LENGTH
}

/// The length of the run of one repeated character that starts at `index`, or zero past the end.
fn code_run(bytes: &[u8], index: usize) -> usize {
    let Some(&marker) = bytes.get(index) else {
        return 0;
    };
    let mut end = index;
    while bytes.get(end) == Some(&marker) {
        end += 1;
    }
    end - index
}

/// The index of the newline that ends the line holding `from`, or the length of `bytes` when that
/// is the last line and carries no newline.
fn line_end(bytes: &[u8], from: usize) -> usize {
    let start = from.min(bytes.len());
    match bytes[start..].iter().position(|&byte| byte == b'\n') {
        Some(offset) => start + offset,
        None => bytes.len(),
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

/// The destination inside `site_dir` for a relative path.
///
/// A destination reaching outside the site dir would put a copy somewhere the user never asked this
/// tool to write, so the components are checked rather than trusted: `collect_deck_assets` never
/// produces a path holding anything but plain names, and this refuses one that arrives by any other
/// route — a `.`, a `..`, a root or a Windows prefix is an error, and so is a path with no component
/// at all.
fn copy_destination(site_dir: &Path, dest_rel: &Path) -> io::Result<PathBuf> {
    let mut destination = site_dir.to_path_buf();
    let mut components = 0usize;
    for component in dest_rel.components() {
        let Component::Normal(part) = component else {
            return Err(invalid_destination(dest_rel));
        };
        destination.push(part);
        components += 1;
    }
    if components == 0 {
        return Err(invalid_destination(dest_rel));
    }
    Ok(destination)
}

/// The error a destination that is not a plain relative path produces.
fn invalid_destination(dest_rel: &Path) -> io::Error {
    io::Error::new(
        ErrorKind::InvalidInput,
        format!(
            "asset destination '{}' is not a plain relative path",
            dest_rel.display()
        ),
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

    /// Code is quoted, not referenced: a sample inside a fence or an inline span names no file the
    /// deck needs, while a real reference before it, after it or on the same line is still found
    /// (`FR-8`, `D-10`). A span also ends with the block it opened in, and an escaped backtick
    /// delimits nothing, so a stray opener never reaches a closing run across a block boundary and
    /// never swallows the references written between the two.
    #[test]
    fn code_fences_and_inline_spans_hold_no_references() {
        let cases: [(&str, &str, &[&str]); 25] = [
            (
                "backtick fence",
                concat!(
                    "```html\n",
                    "<img src=\"missing.png\">\n",
                    "```\n",
                    "![real](real.png)\n",
                ),
                &["real.png"],
            ),
            (
                "tilde fence",
                concat!(
                    "~~~html\n",
                    "<img src=\"missing.png\">\n",
                    "~~~\n",
                    "![real](real.png)\n",
                ),
                &["real.png"],
            ),
            (
                "indented fence",
                concat!(
                    "   ```\n",
                    "![a](in-code.png)\n",
                    "   ~~~ names the other marker\n",
                    "   ```\n",
                ),
                &[],
            ),
            (
                "unterminated fence ends with the body",
                concat!(
                    "```\n",
                    "![a](in-code.png)\n",
                    "\n",
                    "![b](also-in-code.png)\n"
                ),
                &[],
            ),
            (
                "a shorter run inside the fence does not close it",
                concat!(
                    "````\n",
                    "```\n",
                    "![a](in-code.png)\n",
                    "````\n",
                    "![real](real.png)\n",
                ),
                &["real.png"],
            ),
            (
                "single-backtick span beside a real reference",
                "See `![a](in-code.png)` then ![b](real.png)\n",
                &["real.png"],
            ),
            (
                "double-backtick span holding a single backtick",
                "``a ` b`` then ![b](real.png)\n",
                &["real.png"],
            ),
            (
                "span across a line break",
                concat!("`![a](in-code.png)\n", "still code` then ![b](real.png)\n"),
                &["real.png"],
            ),
            (
                "backticks with no closing run are literal text",
                "`not code ![b](real.png)\n",
                &["real.png"],
            ),
            (
                "references on both sides of a fence",
                concat!(
                    "![before](before.png)\n",
                    "\n",
                    "```\n",
                    "![x](skip.png)\n",
                    "```\n",
                    "\n",
                    "![after](after.png)\n",
                ),
                &["before.png", "after.png"],
            ),
            (
                "a four-space indented sample is still scanned",
                "    <img src=\"indented.png\">\n",
                &["indented.png"],
            ),
            (
                "a tilde run too short to be a fence",
                "~~struck~~ ![b](real.png)\n",
                &["real.png"],
            ),
            (
                "a stray opener in prose does not reach across a blank line",
                concat!(
                    "The backtick character ` is used for code\n",
                    "\n",
                    "![pic](img/real.png)\n",
                    "\n",
                    "Another ` appears here\n",
                ),
                &["img/real.png"],
            ),
            (
                "a stray opener inside a heading does not reach the next heading",
                concat!(
                    "# Heading with a ` in it\n",
                    "\n",
                    "![pic](img/pic.png)\n",
                    "\n",
                    "# Another ` heading\n",
                ),
                &["img/pic.png"],
            ),
            (
                "backslash-escaped backticks open no span",
                "A literal \\` mark then ![pic](img/real2.png) then another \\` mark\n",
                &["img/real2.png"],
            ),
            (
                "a stray opener does not swallow html attribute references",
                concat!(
                    "Unmatched ` here\n",
                    "\n",
                    "<img src=\"img/a.png\">\n",
                    "\n",
                    "<section data-background-image=\"media/clip.mp4\"></section>\n",
                    "\n",
                    "and another ` there\n",
                ),
                &["img/a.png", "media/clip.mp4"],
            ),
            (
                "a span crossing the continuation line of one paragraph",
                concat!(
                    "Prose `a code sample spanning\n",
                    "<img src=\"in-code.png\"> and closing` then ![b](real.png)\n",
                ),
                &["real.png"],
            ),
            (
                "a span does not cross a blank line",
                concat!(
                    "A stray ` opener\n",
                    "\n",
                    "![b](real.png) ` and a closer\n",
                ),
                &["real.png"],
            ),
            (
                "a span does not cross an ATX heading",
                concat!(
                    "A stray ` opener\n",
                    "# A heading\n",
                    "![b](real.png) ` and a closer\n",
                ),
                &["real.png"],
            ),
            (
                "a span does not cross a list item",
                concat!(
                    "A stray ` opener\n",
                    "- an item\n",
                    "![b](real.png) ` and a closer\n",
                ),
                &["real.png"],
            ),
            (
                "a span does not cross a slide separator",
                concat!(
                    "A stray ` opener\n",
                    "---\n",
                    "![b](real.png) ` and a closer\n",
                ),
                &["real.png"],
            ),
            (
                "a fence right after a stray opener",
                concat!(
                    "A stray ` opener\n",
                    "```\n",
                    "<img src=\"in-code.png\">\n",
                    "```\n",
                    "![b](real.png) and another `\n",
                ),
                &["real.png"],
            ),
            (
                "an escaped backtick does not close the span",
                "`sample \\` ![a](in-code.png) ` then ![b](real.png)\n",
                &["real.png"],
            ),
            (
                "a stray opener with CRLF line endings",
                concat!(
                    "The backtick character ` is used for code\r\n",
                    "\r\n",
                    "![pic](img/real.png)\r\n",
                    "\r\n",
                    "Another ` appears here\r\n",
                ),
                &["img/real.png"],
            ),
            (
                "a span crossing a line break with CRLF line endings",
                "A span `in\r\ncode` then ![b](real.png)\r\n",
                &["real.png"],
            ),
        ];

        for (case, body, expected) in cases {
            let found = referenced_assets(body);
            let found: Vec<&str> = found.iter().map(String::as_str).collect();
            assert_eq!(found, expected, "case: {case}");
        }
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

    /// The scale the extraction is judged at: a deck of 10^5 references is scanned once and yields
    /// each distinct target once, in first-appearance order.
    ///
    /// One entry per distinct target is the property at any size; a deck this large is what
    /// separates a membership test from a walk of the list built so far, whose cost grows with
    /// every reference already recorded. The expected result is sampled at its first, middle and
    /// last entry rather than materialised, because the 10^5 strings are the input and not the
    /// point.
    #[test]
    fn a_hundred_thousand_references_stay_ordered_and_distinct() {
        let mut distinct = String::new();
        for index in 0..100_000 {
            distinct.push_str(&format!("![p{index}](x{index}/../img/pic.png)\n"));
        }
        let found = referenced_assets(&distinct);
        assert_eq!(found.len(), 100_000);
        assert_eq!(found.first().map(String::as_str), Some("x0/../img/pic.png"));
        assert_eq!(
            found.get(50_000).map(String::as_str),
            Some("x50000/../img/pic.png")
        );
        assert_eq!(
            found.last().map(String::as_str),
            Some("x99999/../img/pic.png")
        );

        let mut repeated = String::new();
        for _ in 0..50_000 {
            repeated.push_str("![a](img/pic.png)\n![b](img/other.png)\n");
        }
        assert_eq!(
            referenced_assets(&repeated),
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
                dest_rel: PathBuf::from("img/pic.png"),
            }
        );
        assert_eq!(
            resolve_asset(&root.join("sub/c.md"), "img/pic.png", &root),
            AssetTarget::File {
                source: root.join("sub/img/pic.png"),
                dest_rel: PathBuf::from("sub/img/pic.png"),
            }
        );
        assert_eq!(
            resolve_asset(&root.join("sub/c.md"), "../img/pic.png", &root),
            AssetTarget::File {
                source: root.join("img/pic.png"),
                dest_rel: PathBuf::from("img/pic.png"),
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
                dest_rel: PathBuf::from("img/pic.png"),
            }
        );
        assert_eq!(
            resolve_asset(&root.join("a.md"), "img/pic%20one.png", &root),
            AssetTarget::File {
                source: root.join("img/pic one.png"),
                dest_rel: PathBuf::from("img/pic one.png"),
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

    /// A link that leaves the input root is the same escape as a lexical `../`, so it is refused the
    /// same way and reaches no copy job: following it would republish a file from outside the tree
    /// the build was given (`D-11`, DR-23).
    #[cfg(unix)]
    #[test]
    fn a_reference_through_a_link_that_leaves_the_root_is_never_copied() {
        use std::os::unix::fs::symlink;

        let (directory, root) = fixture();
        let secret = directory.path().join("secret.png");
        write(&secret, "outside bytes\n");
        symlink(&secret, root.join("linked.png")).expect("a link out of the input root");

        assert_eq!(
            resolve_asset(&root.join("a.md"), "linked.png", &root),
            AssetTarget::OutsideRoot {
                dest_rel: "linked.png".to_owned(),
            }
        );

        let assets = collect_deck_assets(&root.join("a.md"), "![a](linked.png)\n", &root);
        assert!(assets.jobs.is_empty(), "{:?}", assets.jobs);
        assert!(assets.missing.is_empty(), "{:?}", assets.missing);
        assert_eq!(assets.outside_root, vec!["linked.png"]);
    }

    /// A link that stays inside the root names a file the build may publish, so it is resolved and
    /// copied to the reference's own site-relative path exactly as a real file there would be.
    #[cfg(unix)]
    #[test]
    fn a_reference_through_a_link_that_stays_inside_the_root_is_still_copied() {
        use std::os::unix::fs::symlink;

        let (_directory, root) = fixture();
        symlink(root.join("img/pic.png"), root.join("img/alias.png"))
            .expect("a link inside the input root");

        assert_eq!(
            resolve_asset(&root.join("a.md"), "img/alias.png", &root),
            AssetTarget::File {
                source: root.join("img/alias.png"),
                dest_rel: PathBuf::from("img/alias.png"),
            }
        );
        assert_eq!(
            collect_deck_assets(&root.join("a.md"), "![a](img/alias.png)\n", &root).jobs,
            vec![CopyJob {
                source: root.join("img/alias.png"),
                dest_rel: PathBuf::from("img/alias.png"),
            }]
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
                dest_rel: PathBuf::from("img/pic.png"),
            }]
        );
        assert_eq!(assets.missing, vec!["img/nope.png"]);
        assert_eq!(assets.outside_root, vec!["../shared/logo.png"]);
    }

    /// An angled destination is normalised exactly once, so a space inside it survives to the copy
    /// job: normalising the scanner's output a second time would truncate `img/pic one.png` at its
    /// space and report `D-10` for a file that is right there (AAP 0.9.1, FR-8).
    #[test]
    fn an_angled_destination_with_a_space_reaches_its_copy_job_intact() {
        let (_directory, root) = fixture();
        let body = concat!(
            "![angled](<img/pic one.png>)\n",
            "\n",
            "[titled](<img/pic one.png> \"A title\")\n",
        );

        let assets = collect_deck_assets(&root.join("a.md"), body, &root);

        assert_eq!(
            assets.jobs,
            vec![CopyJob {
                source: root.join("img/pic one.png"),
                dest_rel: PathBuf::from("img/pic one.png"),
            }]
        );
        assert!(assets.missing.is_empty());
        assert!(assets.outside_root.is_empty());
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

    /// A favicon outside the directory its config file sits in is refused before its existence is
    /// even looked at, so the answer states the containment rule rather than "missing" (`D-11`,
    /// DR-23): the copy would publish a file the config never offered the tool and link it from
    /// every page.
    #[test]
    fn a_favicon_that_leaves_the_config_directory_is_refused() {
        let (directory, root) = fixture();
        let outside = directory.path().join("favicon.png");
        write(&outside, "icon bytes\n");

        let cases = [
            // A `..` escape, and the absolute spelling of the same file.
            (PathBuf::from("../favicon.png"), root.join("../favicon.png")),
            (outside.clone(), outside.clone()),
            // The rule is decided before existence, so an escaping path that is not there is this
            // finding rather than `D-10`.
            (PathBuf::from("../nope.png"), root.join("../nope.png")),
        ];

        for (configured, escaped) in cases {
            let mut config = Config::default();
            config.slides.favicon = Some(configured.clone());
            assert_eq!(
                favicon_target(&config, Some(&root)),
                FaviconTarget::OutsideRoot { path: escaped },
                "case: {}",
                configured.display()
            );
        }
    }

    /// The containment test compares resolved shapes, so a link that sits inside the config
    /// directory while pointing out of it is refused as the escape it really is (`D-11`, DR-23).
    #[cfg(unix)]
    #[test]
    fn a_favicon_that_links_out_of_the_config_directory_is_refused() {
        use std::os::unix::fs::symlink;

        let (directory, root) = fixture();
        let secret = directory.path().join("secret.png");
        write(&secret, "outside bytes\n");
        symlink(&secret, root.join("favicon.png"))
            .expect("a favicon link out of the config directory");

        let mut config = Config::default();
        config.slides.favicon = Some(PathBuf::from("favicon.png"));
        assert_eq!(
            favicon_target(&config, Some(&root)),
            FaviconTarget::OutsideRoot {
                path: root.join("favicon.png"),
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
            dest_rel: PathBuf::from("assets/img/pic.png"),
        };

        copy(&job, directory.path(), &site).expect("the asset is copied");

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
            dest_rel: PathBuf::from("img/gone.png"),
        };

        let error =
            copy(&job, directory.path(), &site).expect_err("a missing source cannot be read");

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
            dest_rel: PathBuf::from("img/pic.png"),
        };

        let error = copy(&job, directory.path(), &site)
            .expect_err("a regular file cannot become the site dir");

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
            dest_rel: PathBuf::from("../escape.png"),
        };

        let error =
            copy(&job, directory.path(), &site).expect_err("a traversing destination is refused");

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

    /// A destination carries the bytes of the name it came from, so an asset under a directory
    /// whose name is not valid UTF-8 is copied to that name rather than to a `U+FFFD`-substituted
    /// one that the page could never resolve (AAP 0.4.6, AAP 0.16.1). Comparing against a path
    /// built from the same raw bytes is what distinguishes the two spellings.
    #[cfg(unix)]
    #[test]
    fn a_destination_keeps_a_directory_name_that_is_not_valid_utf8() {
        use std::os::unix::ffi::OsStrExt;

        let directory = tempfile::tempdir().expect("temporary directory");
        let root = directory.path().join("slides");
        let odd = OsStr::from_bytes(b"bad\xffdir");
        let source = root.join(odd).join("img/pic.png");
        write(&source, "png bytes\n");
        let deck = root.join(odd).join("deck.md");
        write(&deck, "# Deck\n");

        let expected = PathBuf::from(odd).join("img/pic.png");
        assert_eq!(
            resolve_asset(&deck, "img/pic.png", &root),
            AssetTarget::File {
                source: source.clone(),
                dest_rel: expected.clone(),
            }
        );

        let assets = collect_deck_assets(&deck, "![pic](img/pic.png)\n", &root);
        assert_eq!(
            assets.jobs,
            vec![CopyJob {
                source: source.clone(),
                dest_rel: expected.clone(),
            }]
        );

        let site = directory.path().join("site");
        copy(&assets.jobs[0], &root, &site).expect("the asset is copied");
        assert_eq!(
            fs::read(site.join(&expected)).expect("the copied file keeps the raw byte"),
            fs::read(&source).expect("the source file")
        );
    }

    /// The containment the plan decided is decided again at the copy, under the source's own
    /// handle: an asset that was a file inside the root when the plan ran and is a link leading out
    /// of it by the time the copy runs is refused, and no byte of the file it leads to reaches the
    /// site dir (`D-11`, DR-23). A link that stays inside the root is still copied, because it is
    /// only the escape the rule refuses.
    #[cfg(unix)]
    #[test]
    fn a_source_that_becomes_a_link_out_of_the_root_is_refused() {
        use std::os::unix::fs::symlink;

        let (directory, root) = fixture();
        let site = directory.path().join("site");
        // The job the plan makes: the reference resolved against the deck's own directory and
        // confined to the root, while the tree still holds the file it names.
        let assets = collect_deck_assets(&root.join("a.md"), "![pic](img/pic.png)\n", &root);
        assert_eq!(assets.jobs.len(), 1, "the plan copies the reference");
        let planned = root.join("img/pic.png");

        // Between the plan and the commit: the planned file is replaced by a link out of the tree.
        let outside = directory.path().join("secret.png");
        write(&outside, "outside bytes\n");
        fs::remove_file(&planned).expect("remove the planned asset");
        symlink(&outside, &planned).expect("plant a link out of the root");

        let error = copy(&assets.jobs[0], &root, &site).expect_err("the escape is refused");

        match &error {
            CopyError::Source {
                source: named,
                error: cause,
            } => {
                assert_eq!(named, &planned, "the failure names the planned asset");
                assert_eq!(
                    cause.kind(),
                    ErrorKind::PermissionDenied,
                    "the refusal is the copy's, not the filesystem's: {cause}"
                );
            }
            other => panic!("expected a source-side failure, got {other:?}"),
        }
        let text = error.to_string();
        assert!(text.contains("resolves outside"), "{text}");
        assert!(text.contains(&root.display().to_string()), "{text}");
        assert!(
            !site.join("img/pic.png").exists(),
            "a refused copy publishes nothing"
        );
        assert!(
            !published_bytes(&site, "outside bytes"),
            "the bytes from outside the root appear in no file under the site dir"
        );

        // A link inside the root that names a file inside the root is the asset it names, so the
        // same job copies it: the rule refuses leaving the tree, not linking within it.
        fs::remove_file(&planned).expect("remove the planted link");
        write(&root.join("sub/img/pic.png"), "inside bytes\n");
        symlink(root.join("sub/img/pic.png"), &planned).expect("a link inside the root");

        copy(&assets.jobs[0], &root, &site).expect("the asset is copied");

        assert_eq!(
            fs::read(site.join("img/pic.png")).expect("the copied file"),
            "inside bytes\n".as_bytes(),
            "the copy carries the bytes of the file the link names"
        );
    }

    /// Whether any file under `dir` holds `needle`, so a test can assert that bytes from outside the
    /// input root were not published anywhere in the site tree. A directory that is not there holds
    /// nothing, which is what a site dir the copy never reached looks like.
    fn published_bytes(dir: &Path, needle: &str) -> bool {
        let Ok(entries) = fs::read_dir(dir) else {
            return false;
        };
        entries.flatten().any(|entry| {
            let path = entry.path();
            if path.is_dir() {
                published_bytes(&path, needle)
            } else {
                fs::read(&path).is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains(needle))
            }
        })
    }
}
