//! The build pipeline: one call turns a `PATH` of Markdown decks into a static reveal.js site.
//!
//! [`discover`] turns a `PATH` into the ordered deck list the rest of the pipeline consumes
//! (`FR-5`), [`assets_copy`] finds the local files a deck references and copies them into the
//! site tree (`FR-8`), [`render`] turns a deck into its page (`FR-6`), and [`index`] renders the
//! listing page that links every deck (`FR-9`). [`build_site`] runs them in that order and owns the
//! only step that writes anything.
//!
//! # Plan, then commit
//!
//! The pipeline has two halfs. The **plan** half reads and renders everything in memory: every deck
//! page, the index page, the list of asset copies and the favicon. The **commit** half empties the
//! site dir and writes what the plan holds. The split is what makes three requirements true at once:
//!
//! * A failed rebuild leaves the last good site intact (`FR-12`), because nothing is deleted until
//!   the whole plan has succeeded. `serve` relies on exactly this: a typo in a deck shows an overlay
//!   over the page that still works instead of blanking the preview.
//! * `build` and a `serve` rebuild share one code path, which is why no `clean` flag, no cache and no
//!   incremental state exist (AAP 0.9.1).
//! * No hard error can occur after the site dir has been emptied (`PF-2`), because every fallible
//!   read, parse, merge and render has already happened by then.
//!
//! Every warning therefore sits in the plan half too: [`Diagnostics::warn`] returns `Err` under
//! `--strict`, and the `?` must abort the build *before* the site dir is touched, so that
//! `build --strict` on a bad input refuses rather than destroys.
//!
//! # The guard
//!
//! An input path that is the site dir, or inside it, is `D-14`: emptying the site dir would delete
//! the user's own sources. `src/cli.rs` performs the same check for the command line, and it is
//! repeated here because `src/preview` and the integration tests call [`build_site`] directly.
//!
//! # Diagnostic ownership
//!
//! This module emits the diagnostics of its own stages: `D-4` and `D-6` for front matter, `D-8` and
//! `D-9` for the theme names, `D-10` and `D-11` for referenced assets, `D-12` for templates, `D-13`
//! for the site dir, `D-14` for the guard and `D-15` for a deck-free input. Two rows belong to
//! callers and are never raised here: `D-5` for an unknown config key is `src/cli.rs`'s (the config
//! is already loaded when [`build_site`] is called, and a rebuild must not repeat it), and `D-17`
//! for an unavailable watcher is `src/preview`'s.
//!
//! Nothing here prints, spawns a thread, starts a process or reads a clock: the pipeline is a
//! synchronous function of its inputs (`NFR-1`, `NFR-7`).

pub mod assets_copy;
pub mod discover;
pub mod index;
pub mod render;

use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use crate::assets;
use crate::builder::assets_copy::{CopyJob, FaviconTarget};
use crate::builder::discover::Deck;
use crate::builder::index::SlideshowEntry;
use crate::builder::render::{TemplateKind, Templates};
use crate::config::frontmatter::{resolve_deck_settings, split_front_matter_in};
use crate::config::schema::Config;
use crate::error::{Diagnostics, MkslidesError, Warning};

/// Name of the listing page every build writes, whatever the config says (`FR-9`, AAP 0.4.6).
const INDEX_PAGE: &str = "index.html";

/// Everything one build needs.
///
/// `src/cli.rs` and `src/preview` construct it, so these six field names and types are a cross-file
/// contract. It is `Clone` because a preview rebuild is the same options applied again, and the
/// config is not reloaded between them: only the sources change.
#[derive(Debug, Clone)]
pub struct BuildOptions {
    /// The input `PATH`: a directory of decks or a single `.md` file.
    pub input: PathBuf,

    /// The site dir: created if absent, emptied if present.
    pub site_dir: PathBuf,

    /// The loaded typed config (AAP 0.4.4).
    pub config: Config,

    /// The config file that was actually loaded, when one was; `None` for built-in defaults.
    ///
    /// It reaches the watcher through [`BuildOutcome::watch_paths`], because editing the config must
    /// rebuild a served site (`FR-12`), and it is named as the referring file when the configured
    /// favicon is missing.
    pub config_file: Option<PathBuf>,

    /// The directory that relative `index.template`, `slides.template` and `slides.favicon` resolve
    /// against — the config file's directory (AAP 0.4.1).
    pub config_dir: Option<PathBuf>,

    /// True under `serve` without `--no-reload`: emit the live client (`FR-10`).
    pub live: bool,
}

/// What a successful build reports to its caller.
#[derive(Debug)]
pub struct BuildOutcome {
    /// Warnings this build emitted, excluding any the caller had already reported.
    pub warnings_emitted: usize,

    /// The paths `serve` should watch: the deck sources, the config file, the referenced assets and
    /// the user templates, absolute and deduplicated.
    pub watch_paths: Vec<PathBuf>,

    /// How many decks were found. Zero is legal: the index page is still written (`D-15`).
    pub deck_count: usize,
}

/// Builds the whole site: guard, discover, plan in memory, then commit to disk.
///
/// # Errors
///
/// Returns the typed diagnostic of whichever stage failed — `D-1`, `D-4`, `D-7` (from the config),
/// `D-12`, `D-13`, `D-14` — or [`MkslidesError::EscalatedWarning`] when `diagnostics` is strict and
/// the input produced a warning (AAP 0.4.8). A failure never leaves a half-written site dir: the
/// site is only touched once the plan is complete.
pub fn build_site(
    options: &BuildOptions,
    diagnostics: &mut Diagnostics,
) -> Result<BuildOutcome, MkslidesError> {
    let warnings_before = diagnostics.warnings_emitted();

    // An empty spelling names nothing: `""` joined to the current directory would silently mean
    // "the current directory" for the input and "the current directory, emptied" for the site dir.
    // Both keep the rows AAP 0.4.3 fixes for them instead.
    let input = checked_input(&options.input)?;
    let site_dir = checked_site_dir(&options.site_dir)?;

    if input.starts_with(&site_dir) {
        return Err(MkslidesError::InputInsideSiteDir {
            path: options.input.clone(),
            dir: options.site_dir.clone(),
        });
    }

    let plan = plan_site(options, &input, &site_dir, diagnostics)?;
    commit_site(options, &site_dir, &plan)?;

    Ok(BuildOutcome {
        warnings_emitted: diagnostics
            .warnings_emitted()
            .saturating_sub(warnings_before),
        watch_paths: plan.watch_paths,
        deck_count: plan.deck_count,
    })
}

/// Every output of one build, rendered in memory and waiting to be written.
struct SitePlan {
    /// The deck pages and the index page, in the order they are written.
    pages: Vec<PlannedPage>,
    /// The referenced assets to copy, deduplicated by destination across all decks.
    assets: Vec<CopyJob>,
    /// The favicon to copy to the site root, when the config names one that exists.
    favicon: Option<FaviconCopy>,
    /// The paths `serve` watches, in the order AAP 0.9.1's `R9` fixes.
    watch_paths: Vec<PathBuf>,
    /// How many decks this build rendered.
    deck_count: usize,
}

/// One rendered page: where it goes relative to the site dir, and its bytes.
struct PlannedPage {
    /// The page's path relative to the site dir (`a/b/deck.html`, `index.html`).
    dest_rel: PathBuf,
    /// The rendered HTML.
    contents: String,
}

/// The favicon copy: the file to read and the name it takes at the site root.
struct FaviconCopy {
    /// The configured favicon, resolved against the config file's directory.
    source: PathBuf,
    /// Its final path component, which is what both templates link.
    file_name: String,
}

/// Runs the plan half of the pipeline: everything except the writes.
///
/// Emits `D-4`, `D-6`, `D-8`, `D-9`, `D-10`, `D-11`, `D-12` and `D-15`, and returns the pages, the
/// copy jobs and the paths to watch. A `?` on a warning under `--strict` leaves the function here,
/// before any file has been removed or written (AAP 0.9.1).
fn plan_site(
    options: &BuildOptions,
    input: &Path,
    site_dir: &Path,
    diagnostics: &mut Diagnostics,
) -> Result<SitePlan, MkslidesError> {
    let decks = discover::discover(input, site_dir)?;
    if decks.is_empty() {
        diagnostics.warn(Warning::NoMarkdown {
            path: options.input.clone(),
        })?;
    }

    // A single-file `PATH` resolves embedded references against its own directory, so a reference
    // beside the deck works; a directory `PATH` is its own root. Both spellings are kept: the
    // absolute one does the work, the user's decides how a path reads in a diagnostic (AAP 0.4.7).
    let single_file = input.is_file();
    let root = match input.parent() {
        Some(parent) if single_file => parent.to_path_buf(),
        _ => input.to_path_buf(),
    };
    let display_root = match options.input.parent() {
        Some(parent) if single_file => parent.to_path_buf(),
        _ => options.input.clone(),
    };

    let templates = Templates::resolve(&options.config, options.config_dir.as_deref())?;
    let environment = render::environment(&templates)?;

    let (favicon, favicon_copy) = resolve_favicon(options, diagnostics)?;

    // The bundled name sets are read once, not once per deck: they are derived from the embedded
    // payload, and a build of fifty decks has no reason to walk it a hundred times. They are what
    // D-8 and D-9 print as well as what raises them, so the warning cannot offer a name the site
    // could not serve.
    let themes = assets::available_themes();
    let highlight_themes = assets::available_highlight_themes();
    let mut warned_themes: HashSet<String> = HashSet::new();
    let mut warned_highlight_themes: HashSet<String> = HashSet::new();

    let mut plan = SitePlan {
        pages: Vec::with_capacity(decks.len() + 1),
        assets: Vec::new(),
        favicon: favicon_copy,
        watch_paths: Vec::new(),
        deck_count: decks.len(),
    };
    let mut slideshows: Vec<SlideshowEntry> = Vec::with_capacity(decks.len());
    let mut asset_sources: HashSet<PathBuf> = HashSet::new();
    let mut asset_watch_paths: Vec<PathBuf> = Vec::new();
    let mut asset_destinations: HashSet<String> = HashSet::new();

    for deck in &decks {
        let rel_source = deck
            .source
            .strip_prefix(&root)
            .unwrap_or(deck.source.as_path());
        let display_deck = display_root.join(rel_source);

        let text = read_deck(&deck.source, &display_deck)?;
        let (front_matter, body) = split_front_matter_in(&display_deck, &text)?;
        let front_matter = front_matter.unwrap_or_default();

        for key in &front_matter.unknown_keys {
            diagnostics.warn(Warning::UnknownFrontMatterKey {
                key: key.clone(),
                deck: display_deck.clone(),
            })?;
        }

        let settings = resolve_deck_settings(&options.config, &front_matter, &body, &display_deck)
            .with_base(render::base_for(deck.rel_dir_depth));

        // D-8 and D-9 name no deck, so a site-wide bad theme is reported once rather than once per
        // deck page. The set is only touched for a name that is actually missing.
        if !themes.contains(&settings.theme.as_str())
            && warned_themes.insert(settings.theme.clone())
        {
            diagnostics.warn(Warning::ThemeNotBundled {
                name: settings.theme.clone(),
                available: themes.clone(),
            })?;
        }
        if !highlight_themes.contains(&settings.highlight_theme.as_str())
            && warned_highlight_themes.insert(settings.highlight_theme.clone())
        {
            diagnostics.warn(Warning::HighlightThemeNotBundled {
                name: settings.highlight_theme.clone(),
                available: highlight_themes.clone(),
            })?;
        }

        let deck_assets = assets_copy::collect_deck_assets(&deck.source, &body, &root);
        for asset in &deck_assets.missing {
            diagnostics.warn(Warning::MissingAsset {
                asset: asset.clone(),
                deck: display_deck.clone(),
            })?;
        }
        for asset in &deck_assets.outside_root {
            diagnostics.warn(Warning::AssetOutsideRoot {
                asset: asset.clone(),
                deck: display_deck.clone(),
                root: display_root.clone(),
            })?;
        }
        for job in deck_assets.jobs {
            if asset_sources.insert(job.source.clone()) {
                asset_watch_paths.push(job.source.clone());
            }
            // Two decks may reference the same file; the site carries it once, at the destination
            // the first of them asked for (NFR-7 keeps that order stable).
            if asset_destinations.insert(job.dest_rel.clone()) {
                plan.assets.push(job);
            }
        }

        let context = render::slide_context(
            &settings,
            &options.config,
            favicon.clone(),
            &body,
            options.live,
        )?;
        let page = render::render_deck(&environment, &templates, &context)?;
        plan.pages.push(PlannedPage {
            dest_rel: deck.output_rel.clone(),
            contents: page,
        });
        slideshows.push(index::entry(
            &settings.title,
            &discover::to_slash(rel_source),
            &discover::to_slash(&deck.output_rel),
        ));
    }

    // Deck order is the index order, as discovered and never re-sorted here (NFR-7). A deck-free
    // input reaches the template's empty state through this same call (FR-9, D-15).
    let index_context = index::index_context(
        &options.config.index.title,
        favicon,
        slideshows,
        options.live,
    );
    let index_page = index::render_index(&environment, &templates, &index_context)?;
    plan.pages.push(PlannedPage {
        dest_rel: PathBuf::from(INDEX_PAGE),
        contents: index_page,
    });

    plan.watch_paths = watch_paths(&decks, options, &templates, asset_watch_paths);
    Ok(plan)
}

/// Runs the commit half: empties the site dir and writes the plan.
///
/// Every failure here is `D-13` `error: site dir not writable: <dir>`, naming the site dir as the
/// user spelled it: creating the root, emptying it, writing a page or an asset, copying the
/// favicon and mirroring the embedded payload all write inside one directory the tool owns, so one
/// row covers them all and the reader learns the one path to fix.
fn commit_site(
    options: &BuildOptions,
    site_dir: &Path,
    plan: &SitePlan,
) -> Result<(), MkslidesError> {
    let display = options.site_dir.as_path();

    empty_site_dir(site_dir, display)?;
    write_pages(site_dir, display, &plan.pages)?;
    copy_assets(site_dir, display, &plan.assets)?;
    if let Some(favicon) = &plan.favicon {
        copy_favicon(site_dir, display, favicon)?;
    }

    // The payload is written unconditionally, whatever the config says: every page links
    // `revealjs/dist/*`, so a site without it is broken (FR-7, AAP 0.4.6).
    assets::write_payload(site_dir).map_err(|_: anyhow::Error| not_writable(display))?;
    if options.live {
        assets::write_live_client(site_dir).map_err(|_: anyhow::Error| not_writable(display))?;
    }

    Ok(())
}

/// Resolves the configured favicon once, before any page is rendered.
///
/// Returns the value the templates link (a site-root-relative name) and the copy the commit step
/// performs. A configured favicon that does not exist is `D-10` reported against the config file,
/// and yields no link at all: a dead `<link rel="icon">` is worse than none.
fn resolve_favicon(
    options: &BuildOptions,
    diagnostics: &mut Diagnostics,
) -> Result<(Option<String>, Option<FaviconCopy>), MkslidesError> {
    match assets_copy::favicon_target(&options.config, options.config_dir.as_deref()) {
        FaviconTarget::Absent => Ok((None, None)),
        FaviconTarget::File { source, file_name } => Ok((
            Some(file_name.clone()),
            Some(FaviconCopy { source, file_name }),
        )),
        FaviconTarget::Missing { path } => {
            let asset = options.config.slides.favicon.as_ref().map_or_else(
                || path.display().to_string(),
                |named| named.display().to_string(),
            );
            let referrer = options.config_file.clone().unwrap_or_else(|| path.clone());
            diagnostics.warn(Warning::MissingAsset {
                asset,
                deck: referrer,
            })?;
            Ok((None, None))
        }
    }
}

/// The paths `serve` watches, in the order AAP 0.9.1's `R9` fixes: the deck sources, the config
/// file, the referenced assets, then the user templates — absolute and deduplicated.
///
/// A path missing from this list is a file the preview never notices changing; a path on it that the
/// build does not read would make `serve` rebuild in a loop, which is why nothing else — the site
/// dir above all — appears here.
fn watch_paths(
    decks: &[Deck],
    options: &BuildOptions,
    templates: &Templates,
    assets: Vec<PathBuf>,
) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();

    for deck in decks {
        if seen.insert(deck.source.clone()) {
            paths.push(deck.source.clone());
        }
    }

    if let Some(config_file) = &options.config_file {
        let absolute_config = absolute(config_file);
        if seen.insert(absolute_config.clone()) {
            paths.push(absolute_config);
        }
    }

    for asset in assets {
        if seen.insert(asset.clone()) {
            paths.push(asset);
        }
    }

    for kind in [TemplateKind::Slide, TemplateKind::Index] {
        let configured = match kind {
            TemplateKind::Slide => options.config.slides.template.is_some(),
            TemplateKind::Index => options.config.index.template.is_some(),
        };
        if !configured {
            continue;
        }
        let template = absolute(Path::new(templates.name(kind)));
        if seen.insert(template.clone()) {
            paths.push(template);
        }
    }

    paths
}

/// Reads one deck as UTF-8 text.
///
/// AAP 0.4.7 has no row for an unreadable or non-UTF-8 deck, so the failure is the generic variant
/// carrying the deck's path: NFR-8 requires the message to name what the user must change, and the
/// path is that thing.
fn read_deck(path: &Path, display: &Path) -> Result<String, MkslidesError> {
    let bytes = fs::read(path).map_err(|error| {
        MkslidesError::Other(
            anyhow::Error::new(error)
                .context(format!("cannot read the deck {}", display.display())),
        )
    })?;
    String::from_utf8(bytes).map_err(|error| {
        MkslidesError::Other(
            anyhow::Error::new(error)
                .context(format!("the deck {} is not valid UTF-8", display.display())),
        )
    })
}

/// Empties `site_dir` and creates it again, or reports `D-13`.
///
/// The one place the pipeline deletes anything, and it sits after every fallible plan step so that a
/// build which cannot succeed never destroys the site it would have replaced (FR-12, PF-2).
fn empty_site_dir(site_dir: &Path, display: &Path) -> Result<(), MkslidesError> {
    match fs::metadata(site_dir) {
        Ok(metadata) if metadata.is_dir() => {
            fs::remove_dir_all(site_dir).map_err(|_| not_writable(display))?;
        }
        Ok(_) => return Err(not_writable(display)),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(_) => return Err(not_writable(display)),
    }
    fs::create_dir_all(site_dir).map_err(|_| not_writable(display))
}

/// Writes the planned pages, creating the directories they sit in.
fn write_pages(
    site_dir: &Path,
    display: &Path,
    pages: &[PlannedPage],
) -> Result<(), MkslidesError> {
    for page in pages {
        let destination = site_dir.join(&page.dest_rel);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|_| not_writable(display))?;
        }
        fs::write(&destination, page.contents.as_bytes()).map_err(|_| not_writable(display))?;
    }
    Ok(())
}

/// Copies every referenced asset to its site-relative destination.
fn copy_assets(site_dir: &Path, display: &Path, jobs: &[CopyJob]) -> Result<(), MkslidesError> {
    for job in jobs {
        assets_copy::copy(job, site_dir).map_err(|_| not_writable(display))?;
    }
    Ok(())
}

/// Copies the favicon to the root of the site, where both templates link it from.
fn copy_favicon(
    site_dir: &Path,
    display: &Path,
    favicon: &FaviconCopy,
) -> Result<(), MkslidesError> {
    fs::copy(&favicon.source, site_dir.join(&favicon.file_name))
        .map(|_| ())
        .map_err(|_| not_writable(display))
}

/// The `D-13` diagnostic for a site dir that cannot be emptied or written.
fn not_writable(display: &Path) -> MkslidesError {
    MkslidesError::SiteDirNotWritable {
        dir: display.to_path_buf(),
    }
}

/// The input as an absolute path, or `D-1` when the user spelled it empty (AAP 0.4.3).
fn checked_input(input: &Path) -> Result<PathBuf, MkslidesError> {
    if input.as_os_str().is_empty() {
        return Err(MkslidesError::PathNotFound {
            path: input.to_path_buf(),
        });
    }
    Ok(absolute(input))
}

/// The site dir as an absolute path, or `D-13` when the user spelled it empty (AAP 0.4.3).
///
/// Checked before the path is made absolute: `""` joined to the current directory would name the
/// current directory, and emptying that is the last thing a mistyped `-d ''` should do.
fn checked_site_dir(site_dir: &Path) -> Result<PathBuf, MkslidesError> {
    if site_dir.as_os_str().is_empty() {
        return Err(not_writable(site_dir));
    }
    Ok(absolute(site_dir))
}

/// Resolves `path` against the current directory and folds its `.` and `..` components lexically.
///
/// Not `fs::canonicalize`: the site dir usually does not exist on a first build, so canonicalising
/// would fail exactly when the guard and the walk need an answer, and following links would compare
/// a path as resolved against entries as spelled. Folding puts both sides in one shape without
/// touching the filesystem.
fn absolute(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(current) => current.join(path),
            Err(_) => path.to_path_buf(),
        }
    };
    fold(&joined)
}

/// Folds `.` and `..` out of `path` component by component, leaving the filesystem alone.
fn fold(path: &Path) -> PathBuf {
    let mut folded = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => folded.push(prefix.as_os_str()),
            Component::RootDir => folded.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            // A `..` that climbs above the root names the root itself, so a failed pop is the
            // correct result: it keeps `/..` folded to `/`.
            Component::ParentDir => {
                folded.pop();
            }
            Component::Normal(part) => folded.push(part),
        }
    }
    folded
}

#[cfg(test)]
mod tests {
    // Fixtures here use `expect`: a broken fixture is a failing test, not a condition the build
    // pipeline runs into, and the wording of the diagnostic it would produce is not what these
    // cases assert.

    use std::path::Path;

    use tempfile::TempDir;

    use super::*;
    use crate::config::schema::Config;

    /// Options over `input`, built into `site_dir`, with the built-in config defaults.
    fn options(input: &Path, site_dir: &Path) -> BuildOptions {
        BuildOptions {
            input: input.to_path_buf(),
            site_dir: site_dir.to_path_buf(),
            config: Config::default(),
            config_file: None,
            config_dir: None,
            live: false,
        }
    }

    /// Writes `contents` to `path`, creating the directories above it.
    fn write(path: &Path, contents: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create the fixture directory");
        }
        fs::write(path, contents).expect("write the fixture file");
    }

    /// A source tree with a root deck that references an image and a deck in a sub-directory.
    fn fixture(root: &Path) {
        write(
            &root.join("a.md"),
            "# Deck A\n\n![Picture](img/pic.png)\n\n---\n\n## Second slide\n",
        );
        write(&root.join("sub/c.md"), "# Deck C\n");
        write(&root.join("img/pic.png"), "not really a png");
    }

    /// An empty temp dir to build inside, so no case writes into the repository.
    fn workspace() -> TempDir {
        TempDir::new().expect("a temporary workspace")
    }

    #[test]
    fn a_build_writes_every_page_the_payload_and_the_copied_asset() {
        let workspace = workspace();
        let input = workspace.path().join("slides");
        let site = workspace.path().join("site");
        fixture(&input);

        let outcome = build_site(&options(&input, &site), &mut Diagnostics::new(false))
            .expect("the build succeeds");

        assert_eq!(outcome.deck_count, 2);
        for path in [
            "index.html",
            "a.html",
            "sub/c.html",
            "img/pic.png",
            "revealjs/dist/reveal.js",
            "revealjs/dist/theme/black.css",
        ] {
            assert!(site.join(path).is_file(), "{path} should exist in the site");
        }

        let page = fs::read_to_string(site.join("a.html")).expect("read the deck page");
        assert!(page.contains("img/pic.png"), "{page}");
        assert!(
            page.contains("src=\"revealjs/dist/reveal.js\""),
            "a root deck reaches the payload without a prefix: {page}"
        );

        // `minijinja`'s HTML auto-escaping writes a `/` as `&#x2f;`, which the HTML parser decodes
        // before the attribute is used, so the link a reader sees in the file is the escaped one and
        // the link the browser follows is the plain one. Comparing the decoded spelling asserts the
        // property that matters: the site's own pages are reachable by relative path.
        let nested = fs::read_to_string(site.join("sub/c.html"))
            .expect("read the nested page")
            .replace("&#x2f;", "/");
        assert!(
            nested.contains("src=\"../revealjs/dist/reveal.js\""),
            "a deck one level down reaches the payload through `../`: {nested}"
        );

        let index = fs::read_to_string(site.join("index.html"))
            .expect("read the index")
            .replace("&#x2f;", "/");
        assert!(index.contains("href=\"a.html\""), "{index}");
        assert!(index.contains("href=\"sub/c.html\""), "{index}");
        assert!(
            !site.join("__mkslides/live.js").exists(),
            "`build` emits no live client"
        );
    }

    #[test]
    fn a_failed_rebuild_leaves_the_last_good_site_untouched() {
        let workspace = workspace();
        let input = workspace.path().join("slides");
        let site = workspace.path().join("site");
        fixture(&input);
        build_site(&options(&input, &site), &mut Diagnostics::new(false)).expect("the first build");

        let index_before = fs::read(site.join("index.html")).expect("read the index");
        let page_before = fs::read(site.join("a.html")).expect("read the deck page");

        write(
            &input.join("a.md"),
            "---\ntheme: [unclosed\n---\n\n# Deck A\n",
        );
        let error = build_site(&options(&input, &site), &mut Diagnostics::new(false))
            .expect_err("invalid front matter fails the build");
        assert!(
            matches!(error, MkslidesError::InvalidFrontMatterYaml { .. }),
            "{error}"
        );
        assert_eq!(
            fs::read(site.join("index.html")).expect("read the index"),
            index_before,
            "a failed rebuild must not touch the index page"
        );
        assert_eq!(
            fs::read(site.join("a.html")).expect("read the deck page"),
            page_before,
            "a failed rebuild must not touch the last good page"
        );

        write(&input.join("a.md"), "# Deck A fixed\n");
        build_site(&options(&input, &site), &mut Diagnostics::new(false))
            .expect("the corrected build succeeds");
        let page = fs::read_to_string(site.join("a.html")).expect("read the deck page");
        assert!(page.contains("Deck A fixed"), "{page}");
    }

    #[test]
    fn a_site_dir_that_contains_the_input_is_refused() {
        let workspace = workspace();
        let site = workspace.path().join("site");
        let input = site.join("slides");
        fixture(&input);

        let inside = build_site(&options(&input, &site), &mut Diagnostics::new(false))
            .expect_err("an input inside the site dir would be deleted");
        assert!(
            matches!(inside, MkslidesError::InputInsideSiteDir { .. }),
            "{inside}"
        );
        assert_eq!(
            inside.to_string(),
            format!(
                "input path {} is inside the site dir {}",
                input.display(),
                site.display()
            )
        );

        let fixture_dir = workspace.path().join("slides");
        fixture(&fixture_dir);
        let same = build_site(
            &options(&fixture_dir, &fixture_dir),
            &mut Diagnostics::new(false),
        )
        .expect_err("an input that is the site dir would be deleted");
        assert!(
            matches!(same, MkslidesError::InputInsideSiteDir { .. }),
            "{same}"
        );
        assert!(
            input.join("a.md").is_file(),
            "the sources survive the refusal"
        );
    }

    #[test]
    fn a_site_dir_below_the_input_is_built_and_skipped_by_discovery() {
        let workspace = workspace();
        let input = workspace.path().join("slides");
        fixture(&input);
        let site = input.join("site");

        let outcome = build_site(&options(&input, &site), &mut Diagnostics::new(false))
            .expect("a site dir inside the input is the documented layout");

        assert_eq!(outcome.deck_count, 2);
        write(&site.join("stale.md"), "# Stale\n");
        let outcome = build_site(&options(&input, &site), &mut Diagnostics::new(false))
            .expect("the second build succeeds");
        assert_eq!(
            outcome.deck_count, 2,
            "the pages of the previous build are not discovered as decks"
        );
        assert!(
            !site.join("stale.md").exists(),
            "the site dir is emptied before the pages are written"
        );
    }

    #[test]
    fn a_site_dir_that_is_a_file_is_not_writable() {
        let workspace = workspace();
        let input = workspace.path().join("slides");
        let site = workspace.path().join("site");
        fixture(&input);
        write(&site, "a file, not a directory");

        let error = build_site(&options(&input, &site), &mut Diagnostics::new(false))
            .expect_err("a file cannot become the site dir");

        assert!(
            matches!(error, MkslidesError::SiteDirNotWritable { .. }),
            "{error}"
        );
        assert_eq!(
            error.to_string(),
            format!("site dir not writable: {}", site.display())
        );
    }

    #[test]
    fn a_deck_free_input_writes_the_empty_index_and_warns_once() {
        let workspace = workspace();
        let input = workspace.path().join("empty");
        fs::create_dir_all(&input).expect("create the empty input");
        let site = workspace.path().join("site");

        let mut diagnostics = Diagnostics::new(false);
        let outcome = build_site(&options(&input, &site), &mut diagnostics)
            .expect("no decks is a successful build");

        assert_eq!(outcome.deck_count, 0);
        assert_eq!(outcome.warnings_emitted, 1);
        assert_eq!(diagnostics.warnings_emitted(), 1);
        let index = fs::read_to_string(site.join("index.html")).expect("read the index");
        assert!(index.contains("No slideshows found"), "{index}");
    }

    #[test]
    fn an_unbundled_theme_warns_leniently_and_fails_strictly() {
        let workspace = workspace();
        let input = workspace.path().join("slides");
        let site = workspace.path().join("site");
        fixture(&input);
        let mut config = Config::default();
        config.slides.theme = "nope".to_string();
        let mut configured = options(&input, &site);
        configured.config = config;

        let mut lenient = Diagnostics::new(false);
        let outcome = build_site(&configured, &mut lenient).expect("a lenient run only warns");
        assert_eq!(
            outcome.warnings_emitted, 1,
            "D-8 names no deck, so it is reported once for the whole build"
        );

        let strict = build_site(&configured, &mut Diagnostics::new(true))
            .expect_err("--strict escalates the warning");
        match strict {
            MkslidesError::EscalatedWarning(text) => {
                assert!(text.starts_with("theme 'nope' is not bundled"), "{text}");
            }
            other => panic!("expected an escalated warning, got {other:?}"),
        }
    }

    #[test]
    fn a_missing_asset_warns_leniently_and_fails_strictly() {
        let workspace = workspace();
        let input = workspace.path().join("slides");
        let site = workspace.path().join("site");
        fixture(&input);
        fs::remove_file(input.join("img/pic.png")).expect("remove the asset");

        let mut lenient = Diagnostics::new(false);
        let outcome = build_site(&options(&input, &site), &mut lenient)
            .expect("a lenient run builds the site anyway");
        assert_eq!(outcome.warnings_emitted, 1);
        assert!(!site.join("img/pic.png").exists(), "nothing was copied");

        let strict = build_site(&options(&input, &site), &mut Diagnostics::new(true))
            .expect_err("--strict escalates the missing asset");
        match strict {
            MkslidesError::EscalatedWarning(text) => {
                assert!(text.contains("missing asset 'img/pic.png'"), "{text}");
                assert!(text.contains("a.md"), "the deck is named: {text}");
            }
            other => panic!("expected an escalated warning, got {other:?}"),
        }
    }

    #[test]
    fn the_live_client_is_written_only_for_a_live_build() {
        let workspace = workspace();
        let input = workspace.path().join("slides");
        let site = workspace.path().join("site");
        fixture(&input);

        build_site(&options(&input, &site), &mut Diagnostics::new(false)).expect("a static build");
        assert!(!site.join("__mkslides/live.js").exists());

        let mut live = options(&input, &site);
        live.live = true;
        build_site(&live, &mut Diagnostics::new(false)).expect("a live build");
        assert!(site.join("__mkslides/live.js").is_file());
        let page = fs::read_to_string(site.join("a.html")).expect("read the deck page");
        assert!(page.contains("__mkslides/live.js"), "{page}");
        let index = fs::read_to_string(site.join("index.html")).expect("read the index");
        assert!(index.contains("__mkslides/live.js"), "{index}");
    }

    #[test]
    fn the_index_keeps_discovery_byte_order() {
        let workspace = workspace();
        let input = workspace.path().join("slides");
        let site = workspace.path().join("site");
        write(&input.join("B.md"), "# Upper\n");
        write(&input.join("a.md"), "# Lower\n");

        build_site(&options(&input, &site), &mut Diagnostics::new(false)).expect("the build");

        let index = fs::read_to_string(site.join("index.html")).expect("read the index");
        let upper = index.find("B.html").expect("B.html is listed");
        let lower = index.find("a.html").expect("a.html is listed");
        assert!(upper < lower, "byte order puts B.md before a.md: {index}");
    }

    #[test]
    fn watch_paths_cover_the_decks_the_config_the_asset_and_the_template() {
        let workspace = workspace();
        let input = workspace.path().join("slides");
        let site = workspace.path().join("site");
        fixture(&input);
        let config_file = workspace.path().join("mkslides.yml");
        write(&config_file, "slides:\n  template: custom.html.j2\n");
        let template = workspace.path().join("custom.html.j2");
        write(
            &template,
            "<!DOCTYPE html>\n<html><head><title>{{ title }}</title></head><body></body></html>\n",
        );

        let mut configured = options(&input, &site);
        configured.config.slides.template = Some(PathBuf::from("custom.html.j2"));
        configured.config_file = Some(config_file.clone());
        configured.config_dir = Some(workspace.path().to_path_buf());

        let outcome =
            build_site(&configured, &mut Diagnostics::new(false)).expect("the build succeeds");
        let paths = &outcome.watch_paths;

        for expected in [
            input.join("a.md"),
            input.join("sub/c.md"),
            config_file,
            input.join("img/pic.png"),
            template,
        ] {
            assert!(
                paths.contains(&expected),
                "{} should be watched: {paths:?}",
                expected.display()
            );
        }
        assert!(
            !paths.iter().any(|path| path.starts_with(&site)),
            "the site dir must never be watched, or a rebuild loops: {paths:?}"
        );

        let position = |path: &Path| paths.iter().position(|watched| watched == path);
        assert!(
            position(&input.join("a.md")) < position(&input.join("img/pic.png")),
            "the decks come before the assets: {paths:?}"
        );
    }

    #[test]
    fn the_outcome_counts_only_this_builds_warnings() {
        let workspace = workspace();
        let clean = workspace.path().join("clean");
        write(&clean.join("deck.md"), "# Deck\n");
        let site = workspace.path().join("site");

        let mut diagnostics = Diagnostics::new(false);
        diagnostics
            .warn(Warning::WatcherUnavailable {
                detail: "the test reported this one".to_string(),
            })
            .expect("a watcher warning is never fatal");

        let outcome =
            build_site(&options(&clean, &site), &mut diagnostics).expect("the build succeeds");

        assert_eq!(outcome.warnings_emitted, 0);
        assert_eq!(diagnostics.warnings_emitted(), 1);
    }

    #[test]
    fn an_empty_path_and_an_empty_site_dir_are_refused_before_anything_is_written() {
        let workspace = workspace();
        let input = workspace.path().join("slides");
        fixture(&input);
        let site = workspace.path().join("site");

        let mut empty_input = options(&input, &site);
        empty_input.input = PathBuf::new();
        let error = build_site(&empty_input, &mut Diagnostics::new(false))
            .expect_err("an empty PATH names nothing");
        assert!(
            matches!(error, MkslidesError::PathNotFound { .. }),
            "{error}"
        );
        assert_eq!(error.to_string(), "path not found: ");

        let mut empty_site = options(&input, &site);
        empty_site.site_dir = PathBuf::new();
        let error = build_site(&empty_site, &mut Diagnostics::new(false))
            .expect_err("an empty site dir cannot be written");
        assert!(
            matches!(error, MkslidesError::SiteDirNotWritable { .. }),
            "{error}"
        );
        assert_eq!(error.to_string(), "site dir not writable: ");
        assert!(!site.exists(), "nothing was created");
    }

    #[test]
    fn a_single_file_path_becomes_one_page_named_after_it() {
        let workspace = workspace();
        let input = workspace.path().join("slides");
        let deck = input.join("talk.md");
        write(&deck, "# Talk\n");
        let site = workspace.path().join("site");

        let outcome = build_site(&options(&deck, &site), &mut Diagnostics::new(false))
            .expect("a single-file build");

        assert_eq!(outcome.deck_count, 1);
        assert!(site.join("talk.html").is_file());
        let index = fs::read_to_string(site.join("index.html")).expect("read the index");
        assert!(index.contains("href=\"talk.html\""), "{index}");
        assert_eq!(
            outcome.watch_paths,
            vec![absolute(&deck)],
            "the one deck is the only source"
        );
    }
}
