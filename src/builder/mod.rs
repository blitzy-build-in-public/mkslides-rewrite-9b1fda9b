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
//! The pipeline has two halves. The **plan** half reads and renders everything in memory: every deck
//! page, the index page, the list of asset copies and the favicon. The **commit** half stages that
//! whole tree inside the site dir and then installs it: it removes every entry the new site does not
//! have and renames each staged file onto its final path, so the site moves from one complete build
//! to the next and a path it already serves is never truncated, missing or half-written (`PF-2`).
//! The split is what makes four requirements true at once:
//!
//! * A failed rebuild leaves the last good site intact (`FR-12`), because nothing in the site dir is
//!   replaced until the whole plan has rendered *and* staged. `serve` relies on exactly this: a typo
//!   in a deck, a full disk or a denied write shows an overlay over the page that still works instead
//!   of blanking the preview.
//! * `build` and a `serve` rebuild share one code path, which is why no `clean` flag, no cache and no
//!   incremental state exist (AAP 0.9.1).
//! * No fault in the input reaches the site dir (`PF-2`): every fallible read, parse, merge, render,
//!   destination collision and source-inside-the-site-dir refusal happens before the first entry is
//!   removed, so a bad input costs the user the diagnostic and nothing else. The commit half absorbs
//!   the filesystem on the same terms: a failure while the plan is staged is `D-13` — or, for an
//!   asset source that cannot be read, an error naming that source — and the previous build stays
//!   installed, because the staged tree is never the served one.
//! * One site-relative path has exactly one producer. The listing page (`FR-9`) and the payload
//!   (`FR-7`) are reserved, so two decks on one page, a deck on the listing page or on a payload
//!   file, and an asset or a favicon on a page or on the favicon are all refused before the site dir
//!   is touched, by name, and no output can silently replace another. The one exception is a user
//!   asset that would replace a payload file: the site cannot work without its payload, so that copy
//!   is warned about and skipped rather than refused.
//!
//! Every warning therefore sits in the plan half too: [`Diagnostics::warn`] returns `Err` under
//! `--strict`, and the `?` must abort the build *before* the site dir is touched, so that
//! `build --strict` on a bad input refuses rather than destroys.
//!
//! # The guard
//!
//! An input path that is the site dir, or inside it, is `D-14`: the commit replaces everything the
//! site dir holds with the new build's output, so it would delete the user's own sources. `src/cli.rs`
//! performs the same check for the command line, and it is repeated here because `src/preview` and
//! the integration tests call [`build_site`] directly.
//!
//! # Diagnostic ownership
//!
//! This module emits the diagnostics of its own stages: `D-4` and `D-6` for front matter, `D-8` and
//! `D-9` for the theme names, `D-10` and `D-11` for referenced assets and for the configured
//! favicon, `D-12` for templates, `D-13` for the site dir, `D-14` for the guard and `D-15` for a
//! deck-free input. Two rows belong to callers and are never raised here: `D-5` for an unknown
//! config key is `src/cli.rs`'s (the config is already loaded when [`build_site`] is called, and a
//! rebuild must not repeat it), and `D-17` for an unavailable watcher is `src/preview`'s.
//!
//! The destination collisions of the plan half have no row in AAP 0.4.7 and so carry no D-number:
//! two decks on one page, a deck on the listing page or on a payload file, an asset on a page, an
//! asset on the favicon and a favicon on a page are the generic [`MkslidesError::Other`] message
//! naming both paths, and an asset on a payload path is [`Warning::AssetOnPayloadPath`]. Each row
//! of that table names one file or directory the user has to change, while these conditions are
//! about the relation between two producers of one site-relative path — something only a build that
//! plans its whole output before writing can see — so giving them D-numbers would put a condition
//! in the table that its own wording cannot express.
//!
//! Nothing here prints, spawns a thread, starts a process or reads a clock: the pipeline is a
//! synchronous function of its inputs (`NFR-1`, `NFR-7`).

pub mod assets_copy;
pub mod discover;
pub mod index;
pub mod render;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use walkdir::WalkDir;

use crate::assets;
use crate::builder::assets_copy::{CopyError, CopyJob, FaviconTarget};
use crate::builder::discover::Deck;
use crate::builder::index::SlideshowEntry;
use crate::builder::render::{TemplateKind, Templates};
use crate::config::frontmatter::{self, resolve_deck_settings, split_front_matter_in};
use crate::config::schema::Config;
use crate::error::{Diagnostics, MkslidesError, Warning};

/// Name of the listing page every build writes, whatever the config says (`FR-9`, AAP 0.4.6).
const INDEX_PAGE: &str = "index.html";

/// Everything one build needs.
///
/// `src/cli.rs` and `src/preview` construct it, so these six field names and types are a cross-file
/// contract. It is `Clone` because a build step may need the same options twice; a preview rebuild
/// does not clone them — `preview::window::rebuild_options` builds them again and re-reads the config
/// file first, so a config edit takes effect in the preview (`FR-12`).
#[derive(Debug, Clone)]
pub struct BuildOptions {
    /// The input `PATH`: a directory of decks or a single `.md` file.
    pub input: PathBuf,

    /// The site dir: created if absent, and left holding exactly this build's output when the build
    /// succeeds.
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
/// `D-12`, `D-13`, `D-14`, [`MkslidesError::Other`] for the conditions AAP 0.4.7 has no row for (a
/// deck that cannot be read or is not UTF-8, a destination collision, a planned source inside the
/// site dir, an asset source that became unreadable during the commit), or
/// [`MkslidesError::EscalatedWarning`] when `diagnostics` is strict and the input produced a warning
/// (AAP 0.4.8). No failure touches the last good site: the plan half renders every output before the
/// site dir is opened, and the commit half stages the whole tree inside it before it prunes what the
/// new site does not have and renames the staged files into place, so a plan-phase fault, a full disk
/// or a denied write leaves the previous build installed (`FR-12`, `PF-2`). The commit's own failures
/// are `D-13` — or, for an asset source that cannot be read at commit time, the generic variant
/// naming that source.
pub fn build_site(
    options: &BuildOptions,
    diagnostics: &mut Diagnostics,
) -> Result<BuildOutcome, MkslidesError> {
    let warnings_before = diagnostics.warnings_emitted();

    // An empty spelling names nothing: `""` joined to the current directory would silently mean
    // "the current directory" for the input and "the current directory, replaced" for the site dir.
    // Both keep the rows AAP 0.4.3 fixes for them instead.
    let input = checked_input(&options.input)?;
    let site_dir = checked_site_dir(&options.site_dir)?;

    if inside_site_dir(&site_dir, &input) {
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
    /// The input root every asset reference was resolved against, kept so the commit confines each
    /// copy to the same tree the plan confined it to (`D-11`, DR-23).
    root: PathBuf,
    /// The deck pages and the index page, in the order they are written.
    pages: Vec<PlannedPage>,
    /// The referenced assets to copy, deduplicated by destination across all decks.
    assets: Vec<CopyJob>,
    /// The favicon to copy to the site root, when the config names one that exists.
    favicon: Option<FaviconCopy>,
    /// The paths `serve` watches; [`watch_paths`] fixes which paths and in what order.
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

/// The favicon copy: the file to read, the name it takes at the site root, and the directory it is
/// confined to.
struct FaviconCopy {
    /// The configured favicon, resolved against the config file's directory.
    source: PathBuf,
    /// Its final path component: the name the file is written under at the site root, raw. Both
    /// templates link the percent-encoded form of it, which `resolve_favicon` produces.
    file_name: String,
    /// The directory the configured favicon is confined to — the config file's own — kept so the
    /// commit asks the containment question again against the same directory the plan asked it
    /// against (`D-11`, DR-23).
    root: PathBuf,
}

/// Runs the plan half of the pipeline: everything except the writes.
///
/// Emits `D-4`, `D-6`, `D-8`, `D-9`, `D-10`, `D-11`, `D-12` and `D-15`, refuses a plan that would
/// give one site-relative path two producers or copy a source the commit's own replacement of the
/// site tree would delete (see the module documentation), and returns the pages, the copies and the
/// paths to watch. A `?` on a warning under `--strict`, like a refusal, leaves the function here,
/// before any file has been removed or replaced (AAP 0.9.1, `PF-2`).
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

    // One site-relative path has exactly one producer (see the module documentation). Every page
    // destination is decided here, before a single file is rendered or written, so a plan that
    // would give one path two producers is refused while the site dir still holds the last good
    // build (`PF-2`). The listing page and the payload are the tool's own, so the page set an asset
    // may not land on starts with the pages and gains `index.html`. The keys are folded by
    // [`destination_key`], because two thirds of `NFR-5`'s matrix run on filesystems where
    // `Index.html` and `index.html` name one file.
    let payload_paths = payload_destinations(options.live);
    let mut page_destinations =
        deck_page_destinations(&decks, &root, &display_root, &payload_paths)?;
    page_destinations.insert(destination_key(INDEX_PAGE));

    let templates = Templates::resolve(&options.config, options.config_dir.as_deref())?;
    let environment = render::environment(&templates)?;

    let (favicon, favicon_copy) = resolve_favicon(options, diagnostics)?;
    // A favicon lands at the site root, so its final path component is the one page path it could
    // claim. Read here, before the copy moves into the plan, in the comparison's own shape.
    let favicon_name = favicon_copy
        .as_ref()
        .map(|copy| destination_key(&copy.file_name));

    // The bundled name sets are read once, not once per deck: they are derived from the embedded
    // payload, and a build of fifty decks has no reason to walk it a hundred times. They are what
    // D-8 and D-9 print as well as what raises them, so the warning cannot offer a name the site
    // could not serve, and they are the membership each page's two theme links are clamped to
    // (AAP 0.4.4).
    let themes = assets::available_themes();
    let highlight_themes = assets::available_highlight_themes();
    let mut warned_themes: HashSet<String> = HashSet::new();
    let mut warned_highlight_themes: HashSet<String> = HashSet::new();

    let mut plan = SitePlan {
        root: root.clone(),
        pages: Vec::with_capacity(decks.len() + 1),
        assets: Vec::new(),
        favicon: favicon_copy,
        watch_paths: Vec::new(),
        deck_count: decks.len(),
    };
    let mut slideshows: Vec<SlideshowEntry> = Vec::with_capacity(decks.len());
    let mut asset_sources: HashSet<PathBuf> = HashSet::new();
    let mut asset_watch_paths: Vec<PathBuf> = Vec::new();
    let mut asset_destinations: HashSet<PathBuf> = HashSet::new();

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

        // The clamp runs after the two blocks above because D-8 and D-9 name the value the author
        // wrote; from here on the page links a stylesheet the site actually carries, falling back to
        // the built-in default for a name the payload does not hold (AAP 0.4.4, 0.4.7).
        let settings = settings.with_bundled_themes(&themes, &highlight_themes);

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
            // An asset that lands on a page's path or on the favicon's would delete that output from
            // the site, so the plan refuses it and names the deck that asked for it (NFR-8). The
            // listing page is already in `page_destinations`, and the favicon is the site root's
            // other output; both sets are keyed by [`destination_key`].
            //
            // The destination itself is a real path (AAP 0.16.1); the text the message shows and
            // the key the sets compare are both its [`discover::to_slash`] rendering, which is the
            // spelling every other site-relative path in a diagnostic uses.
            let destination_text = discover::to_slash(&job.dest_rel);
            let destination = destination_key(&destination_text);
            if page_destinations.contains(&destination) {
                return Err(collision(format!(
                    "asset '{}' referenced from {} would replace the page '{}'; rename one of them",
                    destination_text,
                    display_deck.display(),
                    destination_text
                )));
            }
            if favicon_name.as_deref() == Some(destination.as_str()) {
                return Err(collision(format!(
                    "asset '{}' referenced from {} would replace the favicon '{}'; rename one of them",
                    destination_text,
                    display_deck.display(),
                    destination_text
                )));
            }
            // A source inside the site dir is gone by the time the copy runs, because the commit
            // replaces the site dir's contents with the new build's output (the reason D-14 keeps its
            // stronger refusal, AAP 0.4.8): the tool would delete the very file it is about to read
            // unless the build happens to write that same path, and then that output would be what
            // got copied. No row of AAP 0.4.7 covers a source in the site dir, so the plan refuses it
            // as the generic variant, naming the source, the deck that referenced it and the site dir
            // (`NFR-8`). This runs before the payload skip below, so a source that is both inside the
            // site dir and on a payload path is refused rather than warned about.
            if inside_site_dir(site_dir, &job.source) {
                return Err(collision(format!(
                    "asset '{}' referenced from {} is inside the site dir {}, whose contents the \
                     build replaces; move it outside the site dir",
                    job.source.display(),
                    display_deck.display(),
                    options.site_dir.display()
                )));
            }
            // The one collision that is reported instead of refused: the payload is what makes the
            // site work (`FR-7`), so its file keeps its own bytes and the user's copy is skipped,
            // the way D-11 skips one that resolves outside `PATH`. `--strict` still stops the build.
            if payload_paths.contains(&destination) {
                diagnostics.warn(Warning::AssetOnPayloadPath {
                    asset: destination_text.clone(),
                    deck: display_deck.clone(),
                    payload: destination_text.clone(),
                })?;
                continue;
            }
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
            &deck.output_rel,
        ));
    }

    // A favicon whose name is a page's would delete that page, so the plan refuses it as well; the
    // asset check above does not see it, because the favicon is not a referenced asset.
    if let Some(favicon) = &plan.favicon {
        if page_destinations.contains(&destination_key(&favicon.file_name)) {
            return Err(collision(format!(
                "favicon {} would replace the page '{}'; rename one of them",
                favicon.source.display(),
                favicon.file_name
            )));
        }
        // The commit replaces the site dir's contents, so a favicon configured inside it is deleted
        // before it can be read — the same condition the asset check above refuses, and for the same
        // reason (AAP 0.4.8). A favicon is named by the config file rather than by a deck, so the
        // config file is what the diagnostic names, and the resolved path stands in for it when the
        // config came from the defaults alone (`NFR-8`).
        if inside_site_dir(site_dir, &favicon.source) {
            let named = match &options.config_file {
                Some(config_file) => format!(" named in {}", config_file.display()),
                None => String::new(),
            };
            return Err(collision(format!(
                "favicon {}{named} is inside the site dir {}, whose contents the build replaces; \
                 move it outside the site dir",
                favicon.source.display(),
                options.site_dir.display()
            )));
        }
    }

    // D-8 and D-9 again, for the listing's own two links: `templates/index.html.j2` loads the
    // site-level theme and highlight theme, because AAP 0.9.3 gives both templates the same
    // stylesheet sequence. The listing links them from the config rather than from a deck, so a name
    // the payload does not hold has to be reported even when no deck uses it — a build whose every
    // deck overrides the theme in front matter, or one that found no decks at all, would otherwise
    // exit 0 with an index that links a stylesheet the site does not carry (D-8, D-9, NFR-8).
    //
    // The two sets are the deck loop's, so a name is still reported exactly once per build: when a
    // deck inherits a bad site-level name the deck loop reports it first and the check below finds it
    // there already, and a bundled name stays silent in both places.
    if !themes.contains(&options.config.slides.theme.as_str())
        && warned_themes.insert(options.config.slides.theme.clone())
    {
        diagnostics.warn(Warning::ThemeNotBundled {
            name: options.config.slides.theme.clone(),
            available: themes.clone(),
        })?;
    }
    // The highlight theme reaches the listing by the same route, so it needs the same check.
    if !highlight_themes.contains(&options.config.slides.highlight_theme.as_str())
        && warned_highlight_themes.insert(options.config.slides.highlight_theme.clone())
    {
        diagnostics.warn(Warning::HighlightThemeNotBundled {
            name: options.config.slides.highlight_theme.clone(),
            available: highlight_themes.clone(),
        })?;
    }

    // The listing links those two names, so they get the same clamp a deck's value gets in the loop
    // above: the warnings name the spelling the config wrote, and the page links a stylesheet the
    // site actually carries rather than one the payload does not hold (AAP 0.4.4, 0.4.7). Resolving
    // through `effective_settings` keeps one rule for both kinds of page instead of a second copy of
    // it here — a config naming, say, `../../theme` must not make the index and the deck pages
    // disagree about which stylesheet the site carries.
    let site_settings =
        frontmatter::effective_settings(&options.config, &frontmatter::FrontMatter::default())
            .with_bundled_themes(&themes, &highlight_themes);

    // Deck order is the index order, as discovered and never re-sorted here (NFR-7). A deck-free
    // input reaches the template's empty state through this same call (FR-9, D-15). The two theme
    // names are the config's: front matter is per deck, and the listing is not a deck (AAP 0.4.5).
    let index_context = index::index_context(
        &options.config.index.title,
        favicon,
        &site_settings.theme,
        &site_settings.highlight_theme,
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

/// Every deck's page path, refusing a plan that would give one page two producers (`NFR-8`).
///
/// A site-relative path has exactly one producer (see the module documentation), so two decks that
/// would write the same page — `a.md` and `a.MD` beside each other both become `a.html`, because the
/// deck extension is compared case-insensitively (`FR-5`) — a deck that would write over the
/// listing page (`FR-9`) and a deck that would write over a payload file (`FR-7`) are all refused
/// here, by name, before anything is rendered or written (`PF-2`). None of the three is a row of
/// AAP 0.4.7: the table describes the input path and the site dir, not the relation between two
/// producers, so all three are [`MkslidesError::Other`], the way [`read_deck`] reports an
/// unreadable deck. The checks run in this order across the whole discovery pass rather than as each
/// deck is reached, so the diagnostic a refused build prints never depends on where the loop
/// happened to be (`NFR-7`).
///
/// The two comparisons are deliberately different. Two decks are compared by their destination
/// path's own bytes, as discovered, because sources that differ only in case cannot coexist on a
/// case-insensitive filesystem — the collision the comparison is meant to catch is the one the
/// running platform can actually produce — and because a destination the rendering cannot carry, one
/// holding bytes that are not valid UTF-8, is a page the build really does write: two decks named
/// `deck-\xff.md` and `deck-\xfe.md` are two pages, which comparing their `U+FFFD` rendering would
/// refuse as one. A deck against the listing page and the payload is compared through
/// [`destination_key`], because those names belong to the tool and the deck that meets one of them is
/// a file the user can spell in any case. The set returned is keyed the same way, and the rendering
/// of a refused destination appears in the message only.
fn deck_page_destinations(
    decks: &[Deck],
    root: &Path,
    display_root: &Path,
    payload_paths: &HashSet<String>,
) -> Result<HashSet<String>, MkslidesError> {
    let destinations: Vec<(PathBuf, String, &Path)> = decks
        .iter()
        .map(|deck| {
            let rel_source = deck
                .source
                .strip_prefix(root)
                .unwrap_or(deck.source.as_path());
            (
                display_root.join(rel_source),
                discover::to_slash(&deck.output_rel),
                deck.output_rel.as_path(),
            )
        })
        .collect();

    let mut claimed: HashMap<&Path, &Path> = HashMap::with_capacity(destinations.len());
    for (deck, _, destination) in &destinations {
        if let Some(previous) = claimed.insert(destination, deck.as_path()) {
            return Err(collision(format!(
                "decks {} and {} both map to the page '{}'; rename one of them",
                previous.display(),
                deck.display(),
                discover::to_slash(destination)
            )));
        }
    }

    if let Some((deck, _, _)) = destinations
        .iter()
        .find(|(_, page, _)| page.eq_ignore_ascii_case(INDEX_PAGE))
    {
        return Err(collision(format!(
            "deck {} would be written to the page '{INDEX_PAGE}', which is the site's listing page; \
             rename the deck",
            deck.display()
        )));
    }

    if let Some((deck, page, _)) = destinations
        .iter()
        .find(|(_, page, _)| payload_paths.contains(&destination_key(page)))
    {
        return Err(collision(format!(
            "deck {} would be written to the payload file '{page}'; rename the deck",
            deck.display()
        )));
    }

    Ok(destinations
        .into_iter()
        .map(|(_, page, _)| destination_key(&page))
        .collect())
}

/// The key two site-relative destinations are compared by (`NFR-5`, `NFR-8`).
///
/// ASCII case-folded, because two thirds of `NFR-5`'s matrix — macOS and Windows — run on
/// filesystems where `Index.html` and `index.html` name one file: a deck, an asset or a favicon
/// spelled in a different case than the page it would replace takes that page on those platforms,
/// where a byte comparison would have let the build through and lost the deck. The fold is ASCII
/// because that is what a page name, a payload path and an asset path are built from; a name that
/// folds together only under full Unicode case mapping is left alone rather than guessed at.
fn destination_key(path: &str) -> String {
    path.to_ascii_lowercase()
}

/// The site-relative paths the commit writes on the tool's own behalf (`FR-7`, `FR-10`).
///
/// Every build writes the payload mirror, and `serve` without `--no-reload` also writes the live
/// client, so the set grows by that one path when `live` is set. The plan refuses a deck on one of
/// these paths and skips a user asset that would replace one. Keys are [`destination_key`]s, the
/// comparison's own shape, so a caller may test a destination of any spelling against the set.
fn payload_destinations(live: bool) -> HashSet<String> {
    let mut paths: HashSet<String> = assets::payload_paths()
        .into_iter()
        .map(|path| destination_key(&path))
        .collect();
    if live {
        paths.insert(destination_key(assets::LIVE_CLIENT_PATH));
    }
    paths
}

/// The refusal a plan condition raises.
///
/// No row of AAP 0.4.7 covers two producers of one site-relative path, nor a planned source that
/// the commit's own replacement of the site tree would delete, so neither condition carries a
/// D-number and both are reported as the generic variant, whose message names the paths the user has
/// to change (`NFR-8`).
fn collision(message: String) -> MkslidesError {
    MkslidesError::Other(anyhow::Error::msg(message))
}

/// True when `path` is the site dir or lies inside it, by the crate's one containment rule.
///
/// [`is_inside_dir`](discover::is_inside_dir) compares both sides in `resolved_location`'s shape, so
/// the three places that ask this question — the `D-14` guard above, and the two plan refusals for an
/// asset source and a favicon the commit's replacement would delete — agree with each other and with
/// the walk's site-dir skip. A source that reaches the site dir through a symlink, or through a
/// case-differing spelling of it on a filesystem that ignores case, is therefore refused rather than
/// deleted before it can be read, and a sibling whose name merely starts the same — `slides/site-2`
/// beside `slides/site` — is still recognised as the sibling it is.
///
/// The rule is `D-14`'s, which AAP 0.4.8 keeps because the commit replaces the site dir's contents:
/// whatever the site dir holds and the new build does not write is gone.
fn inside_site_dir(site_dir: &Path, path: &Path) -> bool {
    discover::is_inside_dir(site_dir, path)
}

/// Runs the commit half: stages the whole plan inside the site dir, then installs the staged tree.
///
/// A failure here names what the user must change (`NFR-8`). Creating the site dir, staging the plan
/// inside it, pruning it and renaming the staged files all write inside one directory the tool owns,
/// so those are `D-13` `error: site dir not writable: <dir>`, naming the site dir as the user spelled
/// it. Copying an asset is the one step with two sides: a destination the site dir refuses is still
/// `D-13`, while a source that cannot be read is reported naming the asset, because that file — not
/// the site dir — is what the user has to fix.
///
/// Nothing the site dir already serves is touched until the whole plan has been written into
/// [`BuildStaging`]'s tree, so every failure up to that point — a full disk, a denied write, an asset
/// source that has gone away — leaves the previous build installed and served (`FR-12`, `PF-2`). The
/// site dir itself is never removed and re-created, which is what keeps its mode and its permissions
/// the caller's across a `serve` rebuild and across a `-d` directory its owner narrowed.
fn commit_site(
    options: &BuildOptions,
    site_dir: &Path,
    plan: &SitePlan,
) -> Result<(), MkslidesError> {
    let display = options.site_dir.as_path();

    create_site_dir(site_dir, display)?;
    let staging = BuildStaging::create(site_dir, display)?;
    write_pages(staging.root(), display, &plan.pages)?;
    copy_assets(&plan.root, staging.root(), display, &plan.assets)?;
    if let Some(favicon) = &plan.favicon {
        copy_favicon(staging.root(), display, favicon)?;
    }

    // The payload is written unconditionally, whatever the config says: every page links
    // `revealjs/dist/*`, so a site without it is broken (FR-7, AAP 0.4.6).
    assets::write_payload(staging.root()).map_err(|_: anyhow::Error| not_writable(display))?;
    if options.live {
        assets::write_live_client(staging.root())
            .map_err(|_: anyhow::Error| not_writable(display))?;
    }

    staging.install(site_dir, display)
}

/// Resolves the configured favicon once, before any page is rendered.
///
/// Returns the value the templates link — a site-root-relative name, **percent-encoded**, because
/// that is what AAP 0.9.3's `favicon` variable is and what a browser needs: a name carrying `#`
/// would otherwise be split at the fragment and a name carrying `%` would not decode — and the copy
/// the commit step performs, which keeps the raw name so the file is written under the name the user
/// gave it. A configured favicon that does not exist is `D-10` reported against the config file, and
/// one that resolves outside the config file's directory is `D-11` reported the same way; both yield
/// no link at all, because a dead `<link rel="icon">` is worse than none and a file from outside the
/// tree the build reads is not the user's to publish (DR-23). Under `--strict` that warning is the
/// run's failure with its text unchanged and before the site dir is touched (`D-11`, AAP 0.4.8).
fn resolve_favicon(
    options: &BuildOptions,
    diagnostics: &mut Diagnostics,
) -> Result<(Option<String>, Option<FaviconCopy>), MkslidesError> {
    match assets_copy::favicon_target(&options.config, options.config_dir.as_deref()) {
        FaviconTarget::Absent => Ok((None, None)),
        FaviconTarget::File { source, file_name } => Ok((
            // The context value is the encoded form of the copied name: the commit writes the file
            // under `file_name` exactly as it is, and both templates link this spelling of it
            // (`FR-9`, AAP 0.9.3). One caller, so the encoding happens once.
            Some(index::encode_path(&file_name)),
            Some(FaviconCopy {
                source,
                file_name,
                root: assets_copy::favicon_base(options.config_dir.as_deref()).to_path_buf(),
            }),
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
        // A favicon outside the directory it resolves against is the favicon spelling of the escape
        // `D-11` refuses for a deck asset, so it is reported in the same words: the copy would
        // publish a file the user never offered this tool and link it from every page (DR-23). The
        // configured spelling is what the message names, the config file is the reference the user
        // must edit, and the boundary it escaped is the directory that config file sits in.
        FaviconTarget::OutsideRoot { path } => {
            let asset = options.config.slides.favicon.as_ref().map_or_else(
                || path.display().to_string(),
                |named| named.display().to_string(),
            );
            let referrer = options.config_file.clone().unwrap_or_else(|| path.clone());
            let root = assets_copy::favicon_base(options.config_dir.as_deref()).to_path_buf();
            diagnostics.warn(Warning::AssetOutsideRoot {
                asset,
                deck: referrer,
                root,
            })?;
            Ok((None, None))
        }
    }
}

/// The paths `serve` watches, in the order `FR-12` and AAP 0.9.2's `BuildOutcome` row fix: the deck
/// sources, the config file, the referenced assets, then the user templates — absolute and
/// deduplicated.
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
        let absolute_config = discover::lexical_absolute(config_file);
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
        let template = discover::lexical_absolute(Path::new(templates.name(kind)));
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

/// Creates the site dir when it is absent, or reports `D-13` when the path cannot be a directory.
///
/// A path that resolves to a directory is the site dir, so one that reaches it through a symbolic
/// link is followed and the build writes and prunes through the link: the site dir is the directory
/// the path names, which is how the `D-14` guard, the walk's site-dir skip and the containment rules
/// already read one (`AAP` 0.4.1, 0.4.3). A path that resolves to anything else is refused rather
/// than replaced — a regular file, a symlink to one, and a link with no target, which no create can
/// turn into a directory — because the site dir is the caller's, and the build rewrites its contents
/// rather than the directory itself, so the mode and the ownership it was given survive every build
/// and every rebuild (`FR-12`, `PF-2`).
///
/// The directory that is created carries the mode `create_dir_all` gives it. One that already exists
/// keeps the mode it has, because the site dir is the caller's and its permissions are not the
/// build's to change: `serve` builds into a temporary tree created owner-only, since that tree holds
/// the author's own deck sources and must stay reachable only by the user running `serve` for as long
/// as it exists (`FR-2`), and this step runs on the initial build and on every rebuild after it — a
/// mode it widened here would stay widened for the rest of the preview. A `-d` site dir is the same
/// question in another voice: a directory its owner narrowed to `0o700`, or gave a set-group bit,
/// keeps it after a build.
fn create_site_dir(site_dir: &Path, display: &Path) -> Result<(), MkslidesError> {
    // The metadata of the directory the path names, link followed: that directory is what the build
    // writes into and prunes, so a site dir that is a symlink to one is accepted with it.
    match fs::metadata(site_dir) {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err(not_writable(display)),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            // Following the link found nothing. A path that is only absent is created with its
            // parents (`AAP` 0.4.3), while a link whose target does not exist already occupies the
            // name, so it is `D-13` instead of a create that cannot succeed.
            if fs::symlink_metadata(site_dir).is_ok() {
                return Err(not_writable(display));
            }
            fs::create_dir_all(site_dir).map_err(|_| not_writable(display))
        }
        Err(_) => Err(not_writable(display)),
    }
}

/// The prefix every staging directory's name starts with.
const STAGING_PREFIX: &str = ".mkslides-staging-";

/// The process-wide counter a staging directory's name takes its sequence number from.
static STAGING_SEQ: AtomicU64 = AtomicU64::new(0);

/// The build-owned staging tree inside the site dir, and its removal on the way out.
///
/// Every file the commit writes lands here first, so the site dir keeps serving the previous build
/// while the new one is written and the install step can replace a file with one `rename` instead of
/// truncating it in place (`FR-12`, `PF-2`). The tree sits inside the site dir rather than beside it
/// so that every rename stays on one filesystem, and so that neither the site dir's parent nor its
/// permissions have to be relied on.
struct BuildStaging {
    /// The staging directory itself: `<site>/.mkslides-staging-<pid>-<seq>`.
    root: PathBuf,
}

impl BuildStaging {
    /// Reserves an empty staging directory inside `site_dir`, or reports `D-13`.
    ///
    /// The name carries the process id and a number from [`STAGING_SEQ`], which is what keeps two
    /// builds in one process from sharing a tree; a name that is taken anyway — a directory a run
    /// with this process id left behind — is retried with the next number.
    fn create(site_dir: &Path, display: &Path) -> Result<Self, MkslidesError> {
        let name = loop {
            let sequence = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
            let name = format!("{STAGING_PREFIX}{}-{sequence}", std::process::id());
            match fs::create_dir(site_dir.join(&name)) {
                Ok(()) => break name,
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(_) => return Err(not_writable(display)),
            }
        };
        Ok(Self {
            root: site_dir.join(name),
        })
    }

    /// The directory the plan is written into.
    fn root(&self) -> &Path {
        &self.root
    }

    /// Installs the staged tree into `site_dir`: prunes what the new site does not write, creates the
    /// staged directories, then renames every staged file onto its final path.
    ///
    /// The order is what makes the replacement observable only as whole builds, which is what the
    /// preview's protocol handler reads the same tree for (`FR-12`): creating a directory is
    /// idempotent, the prune removes only paths the new site does not write, and `rename` replaces a
    /// file in one step, so a reader of a path both builds carry sees either the previous file or the
    /// new one, never a missing, truncated or half-written one. Files are renamed rather than copied,
    /// so the install costs no second pass over the payload (`NFR-1`), and both lists are sorted so
    /// the sequence does not depend on the filesystem's iteration order (`NFR-7`). The staging
    /// directory itself goes last, in the [`Drop`] that runs when the commit returns.
    ///
    /// A walk, a removal, a directory or a rename the site dir refuses is `D-13` (`NFR-8`). Every
    /// path this step has not reached still holds the previous build's file, so a failure part-way
    /// leaves the site readable rather than empty.
    fn install(&self, site_dir: &Path, display: &Path) -> Result<(), MkslidesError> {
        let (directories, files) = self.staged_entries(display)?;
        prune_site_dir(site_dir, &self.root, &directories, &files, display)?;
        for relative in &directories {
            fs::create_dir_all(site_dir.join(relative)).map_err(|_| not_writable(display))?;
        }
        for relative in &files {
            fs::rename(self.root.join(relative), site_dir.join(relative))
                .map_err(|_| not_writable(display))?;
        }
        Ok(())
    }

    /// The staged tree's relative directory paths and relative file paths, each sorted (`NFR-7`).
    ///
    /// Links are not followed, and anything that is not a directory is collected with the files: the
    /// build stages only the entries it wrote, so an entry that is not a directory is one to rename
    /// rather than one to enter.
    fn staged_entries(
        &self,
        display: &Path,
    ) -> Result<(Vec<PathBuf>, Vec<PathBuf>), MkslidesError> {
        let mut directories: Vec<PathBuf> = Vec::new();
        let mut files: Vec<PathBuf> = Vec::new();
        for entry in WalkDir::new(&self.root).min_depth(1).follow_links(false) {
            let entry = entry.map_err(|_| not_writable(display))?;
            let relative = entry
                .path()
                .strip_prefix(&self.root)
                .map_err(|_| not_writable(display))?;
            if entry.file_type().is_dir() {
                directories.push(relative.to_path_buf());
            } else {
                files.push(relative.to_path_buf());
            }
        }
        directories.sort();
        files.sort();
        Ok((directories, files))
    }
}

impl Drop for BuildStaging {
    /// Removes the staging tree best-effort, so a commit that failed leaves no staging entry behind.
    ///
    /// After a successful install the tree holds nothing but the directories the renames emptied, so
    /// removing it is the commit's last step. `Drop` cannot report a failure, and it does not need
    /// to: a staging directory that survives — because the process was killed between the install and
    /// this drop, or because the filesystem refused the removal — is an entry the new site does not
    /// write, so the next build's prune removes it.
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Removes every entry of `site_dir` the new site does not write, skipping the staging tree.
///
/// This is the step that keeps the site dir holding exactly one build's output, which is the `-d`
/// contract of `AAP` 0.4.1: a page whose deck was deleted, a payload file another release shipped and
/// a directory no page sits in any more are all gone once it has run. The staging tree is skipped by
/// path, because the files inside it are the ones this build installs; a staging directory another
/// run left behind is walked and removed like any other entry, which is what cleans up after a build
/// that was killed.
///
/// Files and symbolic links go first, then the directories deepest first, so a directory is removed
/// only once everything inside it is gone. Both lists are sorted, so the order the entries are removed
/// in does not depend on the filesystem (`NFR-7`). A walk or a removal the site dir refuses is `D-13`
/// (`NFR-8`).
fn prune_site_dir(
    site_dir: &Path,
    staging: &Path,
    directories: &[PathBuf],
    files: &[PathBuf],
    display: &Path,
) -> Result<(), MkslidesError> {
    let staged_directories: HashSet<&Path> = directories.iter().map(PathBuf::as_path).collect();
    let staged_files: HashSet<&Path> = files.iter().map(PathBuf::as_path).collect();

    let mut stale_files: Vec<PathBuf> = Vec::new();
    let mut stale_directories: Vec<PathBuf> = Vec::new();
    let walk = WalkDir::new(site_dir)
        .min_depth(1)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| entry.path() != staging);
    for entry in walk {
        let entry = entry.map_err(|_| not_writable(display))?;
        let relative = entry
            .path()
            .strip_prefix(site_dir)
            .map_err(|_| not_writable(display))?;
        if entry.file_type().is_dir() {
            if !staged_directories.contains(relative) {
                stale_directories.push(relative.to_path_buf());
            }
        } else if !staged_files.contains(relative) {
            // A symbolic link is collected here rather than with the directories, because the walk
            // does not follow links: it is removed as the entry it is, never as the path it names.
            stale_files.push(relative.to_path_buf());
        }
    }

    stale_files.sort();
    for relative in &stale_files {
        fs::remove_file(site_dir.join(relative)).map_err(|_| not_writable(display))?;
    }

    // Deepest first, so a directory is empty by the time it is removed; the path breaks a tie between
    // two directories at the same depth so the order is the same on every platform (`NFR-7`).
    stale_directories.sort_by(|left, right| {
        right
            .components()
            .count()
            .cmp(&left.components().count())
            .then_with(|| right.cmp(left))
    });
    for relative in &stale_directories {
        fs::remove_dir(site_dir.join(relative)).map_err(|_| not_writable(display))?;
    }

    Ok(())
}

/// Writes the planned pages into the staging tree, creating the directories they sit in.
fn write_pages(stage: &Path, display: &Path, pages: &[PlannedPage]) -> Result<(), MkslidesError> {
    for page in pages {
        let destination = stage.join(&page.dest_rel);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|_| not_writable(display))?;
        }
        fs::write(&destination, page.contents.as_bytes()).map_err(|_| not_writable(display))?;
    }
    Ok(())
}

/// Copies every referenced asset to its site-relative destination in the staging tree.
///
/// Every copy is confined to `root`, the input root the plan resolved its references against, and
/// confined again at the moment of the copy, so a source that leaves the tree between the plan and
/// the commit is refused rather than published (`D-11`, DR-23).
///
/// The two sides of a copy are reported differently, because only one of them is the site dir's
/// failure (`NFR-8`): a destination the staging tree — and so the site dir it lives in — will not
/// take is `D-13` `error: site dir not writable: <dir>` naming the directory as the user spelled it,
/// while a source that cannot be read is [`MkslidesError::Other`] naming the asset — a condition AAP
/// 0.4.7 has no row for, reported the way [`read_deck`] reports an unreadable deck.
fn copy_assets(
    root: &Path,
    stage: &Path,
    display: &Path,
    jobs: &[CopyJob],
) -> Result<(), MkslidesError> {
    for job in jobs {
        assets_copy::copy(job, root, stage).map_err(|error| match error {
            CopyError::Destination { .. } => not_writable(display),
            // The cause this arm attaches is what tells the user whether the file is gone, is a
            // directory, or is denied to them, and it is what `Other`'s `Display` prints after the
            // context, so the context names only what the tool was doing.
            CopyError::Source { source, error } => MkslidesError::Other(
                anyhow::Error::new(error)
                    .context(format!("cannot read the asset {}", source.display())),
            ),
        })?;
    }
    Ok(())
}

/// Copies the favicon to the root of the staging tree, where both templates link it from.
///
/// The favicon is republished from the site root and linked from every page, so it is held to the
/// containment DR-23 states at the moment of the copy as well as when the plan decided it: the copy
/// is [`assets_copy::copy`], the one confined copy the crate has, which asks that question again
/// with the source's handle held and reads the bytes through that handle. A favicon replaced by a
/// link leaving the config file's directory between the plan and the commit is therefore refused
/// rather than published, and no byte of the file it leads to reaches the site (`D-11`, DR-23,
/// `FR-8`).
///
/// The two sides of the copy are reported differently, exactly as [`copy_assets`] reports them
/// (`NFR-8`): a destination the staging tree — and so the site dir it lives in — will not take is
/// `D-13` `error: site dir not writable: <dir>`, while a source that cannot be read is
/// [`MkslidesError::Other`] naming the favicon, a condition AAP 0.4.7 has no row for.
fn copy_favicon(stage: &Path, display: &Path, favicon: &FaviconCopy) -> Result<(), MkslidesError> {
    // The favicon lands at the site root under its own file name (DR-28), so the job's destination
    // is that name alone — a path component, never a spelling a `..` could fold out of the tree.
    let job = assets_copy::CopyJob {
        source: favicon.source.clone(),
        dest_rel: PathBuf::from(&favicon.file_name),
    };
    assets_copy::copy(&job, &favicon.root, stage).map_err(|error| match error {
        CopyError::Destination { .. } => not_writable(display),
        // The cause this arm attaches says where the favicon now leads, or why it cannot be read,
        // and it is what `Other`'s `Display` prints after the context, so the context names only
        // what the tool was doing.
        CopyError::Source { source, error } => MkslidesError::Other(
            anyhow::Error::new(error)
                .context(format!("cannot read the favicon {}", source.display())),
        ),
    })
}

/// The `D-13` diagnostic for a site dir that cannot be created, pruned or written.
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
    Ok(discover::lexical_absolute(input))
}

/// The site dir as an absolute path, or `D-13` when the user spelled it empty (AAP 0.4.3).
///
/// Checked before the path is made absolute: `""` joined to the current directory would name the
/// current directory, and rewriting that is the last thing a mistyped `-d ''` should do.
fn checked_site_dir(site_dir: &Path) -> Result<PathBuf, MkslidesError> {
    if site_dir.as_os_str().is_empty() {
        return Err(not_writable(site_dir));
    }
    Ok(discover::lexical_absolute(site_dir))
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

    /// The `href` of the page's `<link rel="icon">`, when it emits one.
    fn icon_href(page: &str) -> Option<&str> {
        let marker = "rel=\"icon\" href=\"";
        let start = page.find(marker)? + marker.len();
        let rest = &page[start..];
        Some(&rest[..rest.find('"')?])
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

        // Every path the page carries is one this crate composed, so it arrives as a safe string and
        // is written spelled with plain `/`: a deck one level down reaches the payload through `../`
        // and the bytes in the file are the bytes a browser resolves.
        let nested = fs::read_to_string(site.join("sub/c.html")).expect("read the nested page");
        assert!(
            nested.contains("src=\"../revealjs/dist/reveal.js\""),
            "a deck one level down reaches the payload through `../`: {nested}"
        );
        assert!(
            !nested.contains("&#x2f;"),
            "a crate-composed path was escape-encoded: {nested}"
        );

        let index = fs::read_to_string(site.join("index.html")).expect("read the index");
        assert!(index.contains("href=\"a.html\""), "{index}");
        assert!(index.contains("href=\"sub/c.html\""), "{index}");
        assert!(
            !index.contains("&#x2f;"),
            "a crate-composed path was escape-encoded: {index}"
        );
        assert!(
            !site.join("__mkslides/live.js").exists(),
            "`build` emits no live client"
        );
    }

    /// A favicon whose name carries URL syntax is linked percent-encoded on every page that links
    /// it, and the encoding round-trips to the file the commit step copied (`FR-9`, AAP 0.9.3).
    ///
    /// The three names are the cases the encoding exists for: `#` would end the reference at a
    /// fragment, `%` would be read as the start of an escape sequence, and `&` would start a
    /// character reference inside the `href` attribute, which names a file that was never written.
    #[test]
    fn a_favicon_name_is_percent_encoded_in_every_page_that_links_it() {
        for (name, encoded) in [
            ("logo#1.png", "logo%231.png"),
            ("100%.png", "100%25.png"),
            ("a&b.png", "a%26b.png"),
        ] {
            let workspace = workspace();
            let input = workspace.path().join("slides");
            let site = workspace.path().join("site");
            fixture(&input);
            write(&input.join(name), "icon bytes");

            let mut configured = options(&input, &site);
            configured.config.slides.favicon = Some(PathBuf::from(name));
            configured.config_dir = Some(input.clone());

            build_site(&configured, &mut Diagnostics::new(false)).expect("the build succeeds");

            assert!(
                site.join(name).is_file(),
                "the favicon is copied under its own name"
            );
            for relative in ["index.html", "a.html"] {
                let page = fs::read_to_string(site.join(relative)).expect("read the page");
                let href =
                    icon_href(&page).unwrap_or_else(|| panic!("{relative} links no icon: {page}"));
                assert_eq!(href, encoded, "{relative} links the name unencoded: {page}");
                assert_eq!(
                    percent_encoding::percent_decode_str(href).collect::<Vec<u8>>(),
                    name.as_bytes(),
                    "{relative}'s href does not decode to the copied name"
                );
            }
        }
    }

    /// `slides.favicon` naming a path outside the config file's directory is `D-11`: the file is
    /// neither copied to the site root nor linked from any page, and under `--strict` the same
    /// warning is the build's failure with its text unchanged (`D-11`, DR-23, AAP 0.4.8).
    #[test]
    fn a_favicon_outside_the_config_directory_is_reported_and_never_published() {
        let workspace = workspace();
        let input = workspace.path().join("slides");
        let site = workspace.path().join("site");
        fixture(&input);
        write(
            &workspace.path().join("favicon_out.png"),
            "an icon from outside the input",
        );
        let config_file = input.join("mkslides.yml");
        write(&config_file, "slides:\n  favicon: ../favicon_out.png\n");

        let mut configured = options(&input, &site);
        configured.config.slides.favicon = Some(PathBuf::from("../favicon_out.png"));
        configured.config_file = Some(config_file.clone());
        configured.config_dir = Some(input.clone());

        let mut lenient = Diagnostics::new(false);
        let outcome = build_site(&configured, &mut lenient).expect("a lenient run only warns");
        assert_eq!(
            outcome.warnings_emitted, 1,
            "the escaping favicon is the build's only warning"
        );
        assert!(
            !site.join("favicon_out.png").exists(),
            "a file from outside the config directory is never republished"
        );
        for relative in ["index.html", "a.html"] {
            let page = fs::read_to_string(site.join(relative)).expect("read the page");
            assert_eq!(
                icon_href(&page),
                None,
                "{relative} must link no icon: {page}"
            );
        }

        let index_before = fs::read(site.join("index.html")).expect("read the first build");
        let strict = build_site(&configured, &mut Diagnostics::new(true))
            .expect_err("--strict escalates the warning");
        match strict {
            MkslidesError::EscalatedWarning(text) => assert_eq!(
                text,
                format!(
                    "asset '../favicon_out.png' referenced from {} resolves outside {} and was not \
                     copied",
                    config_file.display(),
                    input.display()
                )
            ),
            other => panic!("expected an escalated warning, got {other:?}"),
        }
        assert_eq!(
            fs::read(site.join("index.html")).expect("read the index after the refusal"),
            index_before,
            "a refused build leaves the last good site untouched"
        );
    }

    /// A favicon that becomes a link out of the config file's directory between the plan and the
    /// commit is refused, so the file it leads to is never published at the site root nor linked
    /// from any page (`D-11`, DR-23, `FR-8`).
    ///
    /// The plan half decides the favicon's containment once; the commit asks it again with the
    /// source's handle held, through the one confined copy the crate has. Without that second
    /// answer a favicon swapped for a link would be read, written at the site root under its own
    /// name and linked from every page — a file from outside the tree the user offered the tool.
    #[cfg(unix)]
    #[test]
    fn a_favicon_that_becomes_a_link_out_of_the_config_directory_is_refused() {
        use std::os::unix::fs::symlink;

        /// Whether any file under `dir` holds `needle`, so the case can assert that bytes from
        /// outside the config file's directory were published nowhere in the staging tree.
        fn published_bytes(dir: &Path, needle: &str) -> bool {
            let Ok(entries) = fs::read_dir(dir) else {
                return false;
            };
            entries.flatten().any(|entry| {
                let path = entry.path();
                if path.is_dir() {
                    published_bytes(&path, needle)
                } else {
                    fs::read(&path).is_ok_and(|bytes| {
                        bytes
                            .windows(needle.len())
                            .any(|window| window == needle.as_bytes())
                    })
                }
            })
        }

        let workspace = workspace();
        let input = workspace.path().join("slides");
        let site = workspace.path().join("site");
        fixture(&input);
        write(&input.join("fav.png"), "icon bytes");

        let mut configured = options(&input, &site);
        configured.config.slides.favicon = Some(PathBuf::from("fav.png"));
        configured.config_dir = Some(input.clone());
        // The plan half, driven on its own: it decides containment while the tree still holds the
        // file the config names.
        let (link, planned_copy) = resolve_favicon(&configured, &mut Diagnostics::new(false))
            .expect("the plan resolves the favicon");
        assert_eq!(
            link.as_deref(),
            Some("fav.png"),
            "the plan links the favicon it found"
        );
        let planned = planned_copy.expect("the plan copies the favicon");
        let planned_path = input.join("fav.png");

        // Between the plan and the commit: the planned favicon is replaced by a link out of the
        // directory the plan confined it to.
        let outside = workspace.path().join("secret.png");
        write(&outside, "outside bytes\n");
        fs::remove_file(&planned_path).expect("remove the planned favicon");
        symlink(&outside, &planned_path).expect("plant a link out of the config directory");

        let stage = workspace.path().join("stage");
        fs::create_dir(&stage).expect("create the staging directory");
        let error = copy_favicon(&stage, &site, &planned).expect_err("the escape is refused");

        let text = error.to_string();
        assert!(
            matches!(error, MkslidesError::Other(_)),
            "the refusal is the source-side diagnostic, not D-13: {text}"
        );
        assert!(
            text.contains(&planned_path.display().to_string()),
            "NFR-8: the diagnostic names the favicon the user must put back: {text}"
        );
        assert!(
            text.contains("resolves outside"),
            "the diagnostic names the rule the favicon broke: {text}"
        );
        assert!(
            text.contains(&input.display().to_string()),
            "the diagnostic names the directory the favicon escaped: {text}"
        );
        assert!(
            !text.contains("site dir not writable"),
            "the site dir is not what failed, so it must not be named: {text}"
        );
        assert_eq!(
            fs::read_dir(&stage)
                .expect("read the staging directory")
                .count(),
            0,
            "a refused copy publishes nothing"
        );
        assert!(
            !published_bytes(&stage, "outside bytes"),
            "the bytes from outside the config directory appear in no file under the stage dir"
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

    /// Every file under `dir`, by relative path, with its bytes: the site on disk, as a test can
    /// compare it byte for byte.
    fn files_under(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut files: Vec<(PathBuf, Vec<u8>)> = Vec::new();
        for entry in WalkDir::new(dir).min_depth(1) {
            let entry = entry.expect("walk the fixture directory");
            if entry.file_type().is_file() {
                let relative = entry
                    .path()
                    .strip_prefix(dir)
                    .expect("a path under the directory")
                    .to_path_buf();
                files.push((
                    relative,
                    fs::read(entry.path()).expect("read the fixture file"),
                ));
            }
        }
        files.sort();
        files
    }

    /// The names of the entries directly under `dir`, sorted.
    fn names_under(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("read the fixture directory")
            .map(|entry| {
                entry
                    .expect("a directory entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    /// A commit whose staging fails leaves the last good site byte for byte as it was, and no staging
    /// entry behind (`FR-12`, `PF-2`).
    ///
    /// The asset source does not exist, which is what a file moved away between the plan and the
    /// commit looks like: the plan has already succeeded, so this is a failure only the commit half
    /// meets — the class of failure that used to find the site dir already emptied.
    #[test]
    fn a_commit_that_fails_while_staging_keeps_the_last_good_site() {
        let workspace = workspace();
        let input = workspace.path().join("slides");
        let site = workspace.path().join("site");
        fixture(&input);

        let configured = options(&input, &site);
        build_site(&configured, &mut Diagnostics::new(false)).expect("the first build");
        let before = files_under(&site);
        assert!(!before.is_empty(), "the first build wrote a site");

        let plan = SitePlan {
            // The workspace, so the asset job below is inside the plan's root: this test is about a
            // source that is gone by the time the copy runs, not about one that left the tree.
            root: workspace.path().to_path_buf(),
            pages: vec![PlannedPage {
                dest_rel: PathBuf::from(INDEX_PAGE),
                contents: "<html>the build that never lands</html>".to_string(),
            }],
            assets: vec![CopyJob {
                source: workspace.path().join("img/gone.png"),
                dest_rel: PathBuf::from("img/gone.png"),
            }],
            favicon: None,
            watch_paths: Vec::new(),
            deck_count: 0,
        };

        let error = commit_site(&configured, &site, &plan)
            .expect_err("an asset source that is not there fails the commit");

        assert!(
            matches!(error, MkslidesError::Other(_)),
            "an unreadable source has no AAP 0.4.7 row and is the generic variant: {error:?}"
        );
        assert!(
            error.to_string().contains("gone.png"),
            "NFR-8: the diagnostic names the file the user must fix: {error}"
        );
        // Compared piecewise rather than as one value: a failure has to name the file that changed
        // instead of printing the payload's fonts.
        let after = files_under(&site);
        assert_eq!(
            after
                .iter()
                .map(|(relative, _)| relative)
                .collect::<Vec<&PathBuf>>(),
            before
                .iter()
                .map(|(relative, _)| relative)
                .collect::<Vec<&PathBuf>>(),
            "a commit that failed while staging leaves the last good site's files in place"
        );
        for (relative, contents) in &before {
            let unchanged = after
                .iter()
                .find(|(path, _)| path == relative)
                .is_some_and(|(_, bytes)| bytes == contents);
            assert!(
                unchanged,
                "a commit that failed while staging changed {}",
                relative.display()
            );
        }
        assert!(
            !names_under(&site)
                .iter()
                .any(|name| name.starts_with(STAGING_PREFIX)),
            "the failed commit removed its staging tree: {:?}",
            names_under(&site)
        );
    }

    /// A reader of the site dir sees one complete build or the next, never a missing or truncated
    /// page, while that same dir is being rebuilt (`FR-12`, `PF-2`).
    ///
    /// The reader stands where the preview does: `src/preview/protocol.rs` reads the site tree from
    /// the WebView's thread on every request and answers an IO error with its 404 body, so a commit
    /// that emptied the tree first or wrote a page in place would hand that request the 404 or a
    /// prefix of the new page.
    #[test]
    fn a_rebuild_never_serves_a_missing_or_partial_file() {
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, Mutex};

        let workspace = workspace();
        let input = workspace.path().join("slides");
        let site = workspace.path().join("site");
        write(&input.join("a.md"), "# Deck A\n");

        // Two builds whose listing page differs, so a reader can tell which one it was handed.
        let mut first = options(&input, &site);
        first.config.index.title = "First build".to_string();
        let mut second = options(&input, &site);
        second.config.index.title = "Second build".to_string();

        build_site(&first, &mut Diagnostics::new(false)).expect("the first build");
        let first_page = fs::read(site.join(INDEX_PAGE)).expect("read the first listing page");
        build_site(&second, &mut Diagnostics::new(false)).expect("the second build");
        let second_page = fs::read(site.join(INDEX_PAGE)).expect("read the second listing page");
        assert_ne!(
            first_page, second_page,
            "the two builds differ on the page read"
        );
        let expected = [first_page, second_page];

        let stop = Arc::new(AtomicBool::new(false));
        let failure: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let reader = {
            let site = site.clone();
            let stop = Arc::clone(&stop);
            let failure = Arc::clone(&failure);
            let expected = expected.clone();
            std::thread::spawn(move || {
                let mut seen = [0usize; 2];
                while !stop.load(Ordering::Relaxed) {
                    let body = match fs::read(site.join(INDEX_PAGE)) {
                        Ok(body) => body,
                        Err(error) => {
                            *failure.lock().expect("the failure slot") =
                                Some(format!("the listing page could not be read: {error}"));
                            return seen;
                        }
                    };
                    match expected.iter().position(|page| page == &body) {
                        Some(index) => seen[index] += 1,
                        None => {
                            *failure.lock().expect("the failure slot") = Some(format!(
                                "a reader was handed {} bytes of neither build's listing page",
                                body.len()
                            ));
                            return seen;
                        }
                    }
                }
                seen
            })
        };

        for _ in 0..10 {
            build_site(&first, &mut Diagnostics::new(false)).expect("a rebuild succeeds");
            build_site(&second, &mut Diagnostics::new(false)).expect("a rebuild succeeds");
        }
        stop.store(true, Ordering::Relaxed);

        let seen = reader.join().expect("the reader thread to finish");
        let failure = failure.lock().expect("the failure slot");
        assert!(
            failure.is_none(),
            "a reader saw the site mid-commit: {failure:?}"
        );
        assert!(
            seen.iter().all(|count| *count > 0),
            "the reader read across a rebuild, so it saw both builds' page: {seen:?}"
        );
    }

    /// A rebuild removes every entry the new build does not write, so the site dir holds exactly one
    /// build's output whatever an earlier one left in it (`AAP` 0.4.1, `FR-12`).
    ///
    /// The staging directory is one of those entries: it is planted under the name a killed build
    /// would leave, and the next build's prune has to take it with the rest.
    #[test]
    fn a_rebuild_removes_entries_the_build_does_not_write() {
        let workspace = workspace();
        let input = workspace.path().join("slides");
        let site = workspace.path().join("site");
        fixture(&input);

        let configured = options(&input, &site);
        build_site(&configured, &mut Diagnostics::new(false)).expect("the first build");
        write(&site.join("stale.html"), "# Stale\n");
        write(&site.join("stale-dir/keep.txt"), "an older build's asset");
        write(
            &site.join(format!("{STAGING_PREFIX}dead-0/file")),
            "what a killed build left behind",
        );

        build_site(&configured, &mut Diagnostics::new(false)).expect("the rebuild succeeds");

        for gone in ["stale.html", "stale-dir", "stale-dir/keep.txt"] {
            assert!(!site.join(gone).exists(), "{gone} survived the rebuild");
        }
        assert!(
            !names_under(&site)
                .iter()
                .any(|name| name.starts_with(STAGING_PREFIX)),
            "the killed build's staging tree is pruned: {:?}",
            names_under(&site)
        );
        assert!(
            site.join("index.html").is_file() && site.join("a.html").is_file(),
            "the new build landed in the same directory"
        );
    }

    /// The prune of a rebuild reaches the directory behind a symlinked site dir, so the link's
    /// target still holds exactly one build's output (`AAP` 0.4.1, `FR-12`).
    ///
    /// The deleted deck is the one whose page sits in a directory of its own, so the entries the new
    /// build does not write are a page and the directory that held it, both read through the link.
    #[cfg(unix)]
    #[test]
    fn a_rebuild_through_a_symlinked_site_dir_prunes_what_the_new_build_does_not_write() {
        use std::os::unix::fs::symlink;

        let workspace = workspace();
        let input = workspace.path().join("slides");
        let target = workspace.path().join("published");
        let site = workspace.path().join("alias");
        fixture(&input);
        fs::create_dir(&target).expect("the directory the link names");
        symlink(&target, &site).expect("a symlink to the published directory");

        let configured = options(&input, &site);
        build_site(&configured, &mut Diagnostics::new(false)).expect("the first build");
        assert!(
            target.join("sub/c.html").is_file(),
            "the first build wrote the deck that is about to be deleted"
        );

        fs::remove_file(input.join("sub/c.md")).expect("delete one deck");
        build_site(&configured, &mut Diagnostics::new(false)).expect("the rebuild succeeds");

        assert!(
            !target.join("sub/c.html").exists(),
            "the page of the deleted deck is pruned in the directory the link names"
        );
        assert!(
            !target.join("sub").exists(),
            "the directory the deleted deck's page sat in is pruned with it"
        );
        assert!(
            target.join("index.html").is_file() && target.join("a.html").is_file(),
            "the rebuild landed in the directory the link names"
        );
        let index = fs::read_to_string(target.join("index.html")).expect("read the index");
        assert!(
            !index.contains("sub/c.html"),
            "the index drops the deleted deck: {index}"
        );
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

    #[cfg(unix)]
    #[test]
    fn a_site_dir_that_is_a_symlink_to_the_input_is_refused() {
        use std::os::unix::fs::symlink;

        let workspace = workspace();
        let input = workspace.path().join("slides");
        fixture(&input);
        let site = workspace.path().join("alias");
        symlink(&input, &site).expect("a symlink to the deck directory");

        // The two spellings name one directory, so replacing the site dir's contents would delete the
        // decks the build just discovered: the guard has to see through the link (`D-14`, AAP 0.4.8).
        let refusal = build_site(&options(&input, &site), &mut Diagnostics::new(false))
            .expect_err("a site dir that is the input would be rewritten");
        assert!(
            matches!(refusal, MkslidesError::InputInsideSiteDir { .. }),
            "{refusal}"
        );
        assert_eq!(
            refusal.to_string(),
            format!(
                "input path {} is inside the site dir {}",
                input.display(),
                site.display()
            )
        );
        assert!(
            input.join("a.md").is_file() && input.join("sub/c.md").is_file(),
            "the sources survive the refusal"
        );
    }

    #[test]
    fn a_planned_source_inside_the_site_dir_is_refused_before_the_site_is_replaced() {
        // Both files the plan copies can live inside the site dir, and the commit replaces that dir's
        // contents before it copies either. The plan refuses them while the last good build is still
        // there, naming the source, the file that named it and the site dir (NFR-8, and D-14's reason
        // for refusing rather than deleting, AAP 0.4.8).
        type Setup = fn(&Path) -> (BuildOptions, PathBuf, Option<PathBuf>);
        let cases: [(&str, Setup, &str); 2] = [
            (
                "an asset",
                |workspace| {
                    let input = workspace.join("slides");
                    let site = input.join("site");
                    write(&input.join("a.md"), "# Deck\n");
                    let configured = options(&input, &site);
                    build_site(&configured, &mut Diagnostics::new(false)).expect("the first build");
                    // The user's own file appears inside the site dir, and the deck references it.
                    write(&site.join("logo.png"), "the user's own bytes");
                    write(&input.join("a.md"), "# Deck\n\n![Logo](site/logo.png)\n");
                    (configured, site.join("logo.png"), None)
                },
                "asset '",
            ),
            (
                "a favicon",
                |workspace| {
                    let input = workspace.join("slides");
                    let site = input.join("site");
                    write(&input.join("a.md"), "# Deck\n");
                    build_site(&options(&input, &site), &mut Diagnostics::new(false))
                        .expect("the first build");
                    let config_file = input.join("mkslides.yml");
                    write(&config_file, "slides:\n  favicon: site/fav.png\n");
                    write(&site.join("fav.png"), "an icon of the user's own");
                    let mut configured = options(&input, &site);
                    configured.config.slides.favicon = Some(PathBuf::from("site/fav.png"));
                    configured.config_file = Some(config_file.clone());
                    configured.config_dir = Some(input.clone());
                    (configured, site.join("fav.png"), Some(config_file))
                },
                "favicon ",
            ),
        ];

        for (name, setup, prefix) in cases {
            let workspace = workspace();
            let (configured, source, referrer) = setup(workspace.path());
            let site = configured.site_dir.clone();
            let index_before = fs::read(site.join("index.html")).expect("read the first build");

            let error = build_site(&configured, &mut Diagnostics::new(false))
                .expect_err("a source the replacement would delete cannot be copied");

            assert!(
                matches!(error, MkslidesError::Other(_)),
                "{name}: no AAP 0.4.7 row covers a source inside the site dir: {error:?}"
            );
            let text = error.to_string();
            assert!(text.starts_with(prefix), "{name}: {text}");
            assert!(
                text.contains(&source.display().to_string()),
                "{name}: the source the user must move is named: {text}"
            );
            assert!(
                text.contains(&site.display().to_string()),
                "{name}: the site dir whose contents it would replace is named: {text}"
            );
            assert!(
                text.contains("is inside the site dir") && text.contains("it outside the site dir"),
                "{name}: the message says what the build does and what to do about it: {text}"
            );
            if let Some(referrer) = referrer {
                assert!(
                    text.contains(&referrer.display().to_string()),
                    "{name}: the file that named it is named: {text}"
                );
            }
            assert!(
                source.is_file(),
                "{name}: the refusal happens before anything is deleted"
            );
            assert_eq!(
                fs::read(site.join("index.html")).expect("read the index"),
                index_before,
                "{name}: the last good build is untouched"
            );
        }
    }

    #[test]
    fn an_asset_beside_the_site_dir_is_copied_rather_than_refused() {
        // The containment test compares path components, so a directory whose name merely starts
        // with the site dir's own is beside it, not inside it, and its files are never pruned.
        let workspace = workspace();
        let input = workspace.path().join("slides");
        let site = input.join("site");
        write(&input.join("a.md"), "# Deck\n\n![Logo](site-2/logo.png)\n");
        write(&input.join("site-2/logo.png"), "the user's own bytes");

        build_site(&options(&input, &site), &mut Diagnostics::new(false))
            .expect("a source beside the site dir is an ordinary asset");

        assert_eq!(
            fs::read(site.join("site-2/logo.png")).expect("the copied asset is readable"),
            b"the user's own bytes".as_slice()
        );
        assert!(
            input.join("site-2/logo.png").is_file(),
            "the source is still where the user keeps it"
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
            "the rebuild removes the entries the new build does not write"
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

    /// A site dir that is a symlink to a directory is that directory: the build writes through the
    /// link, so the target holds every page, the copied asset and the payload (`AAP` 0.4.1, 0.4.3).
    ///
    /// The link survives the build as the link the user made, which is what a remove-and-recreate of
    /// the site dir would have replaced with a directory of its own, leaving the published directory
    /// stale.
    #[cfg(unix)]
    #[test]
    fn a_site_dir_that_is_a_symlink_to_a_directory_is_built_into() {
        use std::os::unix::fs::symlink;

        let workspace = workspace();
        let input = workspace.path().join("slides");
        let target = workspace.path().join("published");
        let site = workspace.path().join("alias");
        fixture(&input);
        fs::create_dir(&target).expect("the directory the link names");
        symlink(&target, &site).expect("a symlink to the published directory");

        let outcome = build_site(&options(&input, &site), &mut Diagnostics::new(false))
            .expect("a site dir that is a symlink to a directory is writable");

        assert_eq!(outcome.deck_count, 2);
        for path in [
            "index.html",
            "a.html",
            "sub/c.html",
            "img/pic.png",
            "revealjs/dist/reveal.js",
        ] {
            assert!(
                target.join(path).is_file(),
                "{path} should be written to the directory the link names"
            );
        }
        assert!(
            fs::symlink_metadata(&site)
                .expect("the site dir is still there")
                .file_type()
                .is_symlink(),
            "the site dir is still the link the user made"
        );
        assert!(
            !names_under(&target)
                .iter()
                .any(|name| name.starts_with(STAGING_PREFIX)),
            "the staging tree is cleaned up: {:?}",
            names_under(&target)
        );
    }

    /// The two link spellings of "not a directory" stay `D-13`, naming the site dir as the user
    /// spelled it (`AAP` 0.4.7).
    ///
    /// A link to a regular file is refused like the file it names, and a link with no target is
    /// refused rather than followed by a create that cannot succeed; neither leaves anything behind
    /// in the place the link points at.
    #[cfg(unix)]
    #[test]
    fn a_site_dir_that_is_a_symlink_to_something_that_is_not_a_directory_is_not_writable() {
        use std::os::unix::fs::symlink;

        /// Where the link points, and what the build must leave there: the file's bytes, or nothing
        /// at all for a link with no target.
        type Setup = fn(&Path) -> (PathBuf, Option<&'static str>);
        let cases: [(&str, Setup); 2] = [
            ("a regular file", |workspace| {
                let file = workspace.join("a-file");
                write(&file, "a file, not a directory");
                (file, Some("a file, not a directory"))
            }),
            ("no target at all", |workspace| {
                (workspace.join("gone/site"), None)
            }),
        ];

        for (name, setup) in cases {
            let workspace = workspace();
            let input = workspace.path().join("slides");
            let (target, left_behind) = setup(workspace.path());
            let site = workspace.path().join("alias");
            fixture(&input);
            symlink(&target, &site).expect("a symlink that does not name a directory");

            let error = build_site(&options(&input, &site), &mut Diagnostics::new(false))
                .expect_err("a site dir that cannot be created or emptied is refused");

            assert!(
                matches!(error, MkslidesError::SiteDirNotWritable { .. }),
                "{name}: {error:?}"
            );
            assert_eq!(
                error.to_string(),
                format!("site dir not writable: {}", site.display()),
                "{name}: the site dir is named as the user spelled it"
            );
            match left_behind {
                Some(contents) => assert_eq!(
                    fs::read(&target).expect("read the file the link names"),
                    contents.as_bytes(),
                    "{name}: the file the link names is left as it was"
                ),
                None => assert!(
                    !target.exists(),
                    "{name}: the build creates nothing where the link points"
                ),
            }
        }
    }

    /// The site dir is the caller's directory: `serve` builds into an owner-only temporary tree
    /// that holds the author's own deck sources (`FR-2`), and a `-d` directory may have been
    /// narrowed by its owner too, so a build must hand the mode back rather than leave the default
    /// `create_dir_all` applies.
    #[cfg(unix)]
    #[test]
    fn a_build_keeps_the_site_dirs_own_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let workspace = workspace();
        let input = workspace.path().join("slides");
        let site = workspace.path().join("site");
        fixture(&input);
        fs::create_dir_all(&site).expect("create the site directory");
        fs::set_permissions(&site, fs::Permissions::from_mode(0o700))
            .expect("narrow the site directory to its owner");

        build_site(&options(&input, &site), &mut Diagnostics::new(false))
            .expect("the build succeeds");

        let mode = fs::metadata(&site)
            .expect("the site directory is still there")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700, "the build keeps the mode it was given");
        assert!(
            site.join("index.html").is_file(),
            "the site is still built into that directory"
        );
    }

    #[test]
    fn an_unreadable_asset_source_is_not_reported_as_a_site_dir_failure() {
        let workspace = workspace();
        let site = workspace.path().join("site");
        let root = workspace.path().join("slides");
        let source = root.join("img/gone.png");
        let jobs = [CopyJob {
            source: source.clone(),
            dest_rel: PathBuf::from("img/gone.png"),
        }];

        let error = copy_assets(&root, &site, &site, &jobs)
            .expect_err("a source that is not there cannot be copied");

        assert!(
            matches!(error, MkslidesError::Other(_)),
            "an unreadable source has no AAP 0.4.7 row and is the generic variant: {error:?}"
        );
        let text = error.to_string();
        assert!(
            text.contains(&source.display().to_string()),
            "NFR-8: the diagnostic names the file the user must fix: {text}"
        );
        assert!(
            !text.contains("site dir not writable"),
            "the site dir is not what failed, so it must not be named: {text}"
        );
        // The reader's own detail follows the path exactly once: without it the user learns which
        // file failed but not whether it is gone, a directory, or denied to them, and twice it is a
        // stutter the `anyhow` chain and the context would each be responsible for.
        let description = fs::File::open(&source)
            .expect_err("the source is not there")
            .to_string();
        assert_eq!(
            text,
            format!("cannot read the asset {}: {description}", source.display()),
            "the operating system's description rides in the message once"
        );
    }

    #[test]
    fn a_reserved_name_collides_whatever_its_case_but_two_decks_differing_only_in_case_do_not() {
        // macOS and Windows treat `Index.html` and `index.html` as one file (`NFR-5`), so a path that
        // meets one of the tool's own names is compared case-folded. Two deck *sources* that differ
        // only in case cannot coexist on those filesystems, so their pages stay a byte comparison.
        type Setup = fn(&Path) -> BuildOptions;
        let refusals: [(&str, Setup, [&str; 2]); 3] = [
            (
                "a deck spelled Index.md",
                |workspace| {
                    let input = workspace.join("upper-index-deck");
                    write(&input.join("Index.md"), "# Upper index\n");
                    options(&input, &workspace.join("site"))
                },
                ["deck ", "which is the site's listing page"],
            ),
            (
                "an asset spelled Index.html",
                |workspace| {
                    let input = workspace.join("upper-asset");
                    write(&input.join("a.md"), "# Deck\n\n[page](Index.html)\n");
                    write(&input.join("Index.html"), "a page of the user's own");
                    options(&input, &workspace.join("site"))
                },
                ["asset 'Index.html'", "would replace the page"],
            ),
            (
                "a favicon spelled Index.html",
                |workspace| {
                    let input = workspace.join("upper-favicon");
                    write(&input.join("a.md"), "# Deck\n");
                    write(&input.join("Index.html"), "an icon of the user's own");
                    let mut configured = options(&input, &workspace.join("site"));
                    configured.config.slides.favicon = Some(PathBuf::from("Index.html"));
                    configured.config_dir = Some(input.clone());
                    configured
                },
                ["favicon ", "would replace the page"],
            ),
        ];

        for (name, setup, fragments) in refusals {
            let workspace = workspace();
            let configured = setup(workspace.path());

            let error = build_site(&configured, &mut Diagnostics::new(false))
                .expect_err("a reserved name keeps its meaning in any case");

            assert!(
                matches!(error, MkslidesError::Other(_)),
                "{name}: {error:?}"
            );
            let text = error.to_string();
            for fragment in fragments {
                assert!(text.contains(fragment), "{name}: {text}");
            }
            assert!(
                !workspace.path().join("site").exists(),
                "{name}: nothing is written"
            );
        }

        // The counterpart: two decks whose pages differ only in case are two decks on a
        // case-sensitive filesystem, and both pages are written.
        let workspace = workspace();
        let input = workspace.path().join("two-cases");
        let site = workspace.path().join("site");
        write(&input.join("a.md"), "# lower\n");
        write(&input.join("A.md"), "# upper\n");

        let outcome = build_site(&options(&input, &site), &mut Diagnostics::new(false))
            .expect("two decks that differ in case are two decks");

        assert_eq!(outcome.deck_count, 2);
        assert!(
            site.join("a.html").is_file() && site.join("A.html").is_file(),
            "each deck keeps its own page"
        );
    }

    #[test]
    fn the_live_client_path_is_reserved_only_by_a_live_build() {
        let workspace = workspace();
        let input = workspace.path().join("slides");
        let site = workspace.path().join("site");
        write(
            &input.join("a.md"),
            "# Deck\n\n[client](__mkslides/live.js)\n",
        );
        write(&input.join("__mkslides/live.js"), "the user's own script");

        // `build` emits no client, so at that path the user's own file is an ordinary asset.
        build_site(&options(&input, &site), &mut Diagnostics::new(false)).expect("a static build");
        assert_eq!(
            fs::read(site.join("__mkslides/live.js")).expect("the copied asset is readable"),
            b"the user's own script".as_slice(),
            "a static build has no client to protect"
        );

        // Under `serve` the path carries the live client, so the asset gives way with a warning.
        let mut live = options(&input, &site);
        live.live = true;
        let outcome = build_site(&live, &mut Diagnostics::new(false)).expect("a live build");
        assert_eq!(outcome.warnings_emitted, 1);
        assert_eq!(
            fs::read_to_string(site.join("__mkslides/live.js")).expect("the client is readable"),
            crate::assets::LIVE_JS,
            "the client keeps its own bytes"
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

    /// The listing links the site-level theme too, so a name no deck inherits is still reported once
    /// (`D-8`, `NFR-8`).
    ///
    /// Every deck here overrides the theme in front matter, which is what leaves the deck loop
    /// silent: the index links the built-in default, not the bad name, but it is still the only
    /// page that resolves the site-level name, which is why `D-8` reports a config-only bad theme.
    #[test]
    fn a_site_level_theme_no_deck_inherits_is_still_reported_once() {
        let workspace = workspace();
        let input = workspace.path().join("slides");
        let site = workspace.path().join("site");
        write(
            &input.join("a.md"),
            "---\ntheme: dracula\n---\n\n# Deck A\n",
        );
        let mut config = Config::default();
        config.slides.theme = "nope".to_string();
        let mut configured = options(&input, &site);
        configured.config = config;

        let mut lenient = Diagnostics::new(false);
        let outcome = build_site(&configured, &mut lenient).expect("a lenient run only warns");
        assert_eq!(
            outcome.warnings_emitted, 1,
            "the index is the one page that resolves the site-level name, and D-8 names no deck"
        );

        // The listing links a stylesheet the payload carries, so a site-level name the payload does
        // not hold falls back to the built-in default there while D-8 still names the value the
        // config wrote (AAP 0.4.4, 0.4.7). A dead link would leave the listing unstyled.
        let index = fs::read_to_string(site.join("index.html")).expect("read the index");
        assert!(index.contains("revealjs/dist/theme/black.css"), "{index}");
        assert!(!index.contains("theme/nope.css"), "{index}");

        let strict = build_site(&configured, &mut Diagnostics::new(true))
            .expect_err("--strict escalates the warning");
        match strict {
            MkslidesError::EscalatedWarning(text) => {
                assert!(text.starts_with("theme 'nope' is not bundled"), "{text}");
            }
            other => panic!("expected an escalated warning, got {other:?}"),
        }
    }

    /// The highlight theme the listing links is checked the same way and reported once (`D-9`,
    /// `NFR-8`), with every deck overriding it as before.
    #[test]
    fn a_site_level_highlight_theme_no_deck_inherits_is_still_reported_once() {
        let workspace = workspace();
        let input = workspace.path().join("slides");
        let site = workspace.path().join("site");
        write(
            &input.join("a.md"),
            "---\nhighlight_theme: zenburn\n---\n\n# Deck A\n",
        );
        let mut config = Config::default();
        config.slides.highlight_theme = "nope-hl".to_string();
        let mut configured = options(&input, &site);
        configured.config = config;

        let mut lenient = Diagnostics::new(false);
        let outcome = build_site(&configured, &mut lenient).expect("a lenient run only warns");
        assert_eq!(
            outcome.warnings_emitted, 1,
            "one report for the whole build"
        );

        let index = fs::read_to_string(site.join("index.html")).expect("read the index");
        assert!(
            index.contains("revealjs/plugin/highlight/monokai.css"),
            "{index}"
        );
        assert!(!index.contains("highlight/nope-hl.css"), "{index}");

        let strict = build_site(&configured, &mut Diagnostics::new(true))
            .expect_err("--strict escalates the warning");
        match strict {
            MkslidesError::EscalatedWarning(text) => {
                assert!(
                    text.starts_with("highlight theme 'nope-hl' is not bundled"),
                    "{text}"
                );
            }
            other => panic!("expected an escalated warning, got {other:?}"),
        }
    }

    /// A deck-free input still writes an index that links the site-level theme, so the same bad name
    /// is reported for it: this build emits `D-15` for the missing Markdown and `D-8` for the theme
    /// (`NFR-8`). With a bundled theme the same input emits `D-15` alone, which is what identifies
    /// the second warning as the theme's rather than something else.
    #[test]
    fn a_deck_free_input_reports_the_site_level_theme_as_well() {
        let workspace = workspace();
        let input = workspace.path().join("empty");
        fs::create_dir_all(&input).expect("create the empty input");
        let site = workspace.path().join("site");
        let mut config = Config::default();
        config.slides.theme = "nope".to_string();
        let mut configured = options(&input, &site);
        configured.config = config;

        let mut diagnostics = Diagnostics::new(false);
        let outcome =
            build_site(&configured, &mut diagnostics).expect("no decks is a successful build");
        assert_eq!(outcome.deck_count, 0);
        assert_eq!(
            outcome.warnings_emitted, 2,
            "D-15 for the deck-free input and D-8 for the site-level theme name the index resolves"
        );

        let bundled = build_site(&options(&input, &site), &mut Diagnostics::new(false))
            .expect("no decks is a successful build");
        assert_eq!(
            bundled.warnings_emitted, 1,
            "a bundled theme adds nothing to D-15"
        );

        let strict = build_site(&configured, &mut Diagnostics::new(true))
            .expect_err("--strict escalates the first warning");
        match strict {
            // D-15 is emitted before the index is planned, so strict stops at it (AAP 0.4.7).
            MkslidesError::EscalatedWarning(text) => {
                assert!(text.starts_with("no Markdown files found"), "{text}");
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

    /// Two deck names that differ only in bytes which are not valid UTF-8 are two pages, written
    /// under those bytes and listed in byte order (`NFR-7`, `FR-9`).
    ///
    /// Their lossy renderings are equal, so a plan that compared the rendering would refuse the build
    /// as a collision between two decks that map to two distinct pages, and the sort would then have
    /// no pair left to order.
    #[cfg(unix)]
    #[test]
    fn two_decks_named_with_non_utf8_bytes_are_two_pages_in_byte_order() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let workspace = workspace();
        let input = workspace.path().join("slides");
        let site = workspace.path().join("site");
        fs::create_dir_all(&input).expect("create the fixture directory");
        // Created in the reverse of the expected order, so the order cannot come from the directory.
        for name in [b"deck-\xff.md".to_vec(), b"deck-\xfe.md".to_vec()] {
            fs::write(input.join(OsString::from_vec(name)), "# Deck\n").expect("write the deck");
        }

        let outcome = build_site(&options(&input, &site), &mut Diagnostics::new(false))
            .expect("two decks whose names differ in bytes are two pages");

        assert_eq!(outcome.deck_count, 2);
        for name in [b"deck-\xfe.html".to_vec(), b"deck-\xff.html".to_vec()] {
            assert!(
                site.join(OsString::from_vec(name)).is_file(),
                "each page keeps the bytes of its deck's name"
            );
        }

        let index = fs::read_to_string(site.join("index.html")).expect("read the index");
        let earlier = index
            .find("deck-%FE.html")
            .expect("deck-%FE.html is listed");
        let later = index
            .find("deck-%FF.html")
            .expect("deck-%FF.html is listed");
        assert!(
            earlier < later,
            "byte order puts the 0xfe deck before the 0xff one: {index}"
        );
    }

    /// A deck named with a byte that is not UTF-8 is written and linked under that same name
    /// (`FR-9`). The href is encoded from the `Path` the page was written from, so it
    /// percent-decodes to the file on disk rather than to a `U+FFFD` spelling of it.
    #[cfg(unix)]
    #[test]
    fn a_deck_named_with_a_non_utf8_byte_is_linked_to_the_page_that_was_written() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let workspace = workspace();
        let input = workspace.path().join("slides");
        let site = workspace.path().join("site");
        fs::create_dir_all(&input).expect("create the fixture directory");
        let source = OsString::from_vec(b"bad\xffname.md".to_vec());
        fs::write(input.join(&source), "# Bad bytes\n").expect("write the deck");

        build_site(&options(&input, &site), &mut Diagnostics::new(false)).expect("the build");

        let page = OsString::from_vec(b"bad\xffname.html".to_vec());
        assert!(
            site.join(&page).is_file(),
            "the page keeps the deck name's bytes"
        );

        let index = fs::read_to_string(site.join("index.html")).expect("read the index");
        assert!(
            !index.contains("%EF%BF%BD"),
            "the listing encodes a replacement character: {index}"
        );
        let decoded: Vec<Vec<u8>> = index
            .split("href=\"")
            .skip(1)
            .filter_map(|rest| rest.find('"').map(|end| &rest[..end]))
            .map(|href| percent_encoding::percent_decode_str(href).collect())
            .collect();
        assert!(
            decoded
                .iter()
                .any(|bytes| bytes.as_slice() == b"bad\xffname.html"),
            "no href decodes to the page that was written: {decoded:?}"
        );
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
            vec![discover::lexical_absolute(&deck)],
            "the one deck is the only source"
        );
    }

    #[test]
    fn a_root_index_md_deck_is_refused_and_the_last_good_site_survives() {
        let workspace = workspace();
        let input = workspace.path().join("slides");
        let site = workspace.path().join("site");
        fixture(&input);
        build_site(&options(&input, &site), &mut Diagnostics::new(false)).expect("the first build");
        let index_before = fs::read(site.join("index.html")).expect("read the index");

        let deck = input.join("index.md");
        write(&deck, "# Deck called index\n\nbody index\n");
        let error = build_site(&options(&input, &site), &mut Diagnostics::new(false))
            .expect_err("a deck cannot claim the listing page");

        assert!(
            matches!(error, MkslidesError::Other(_)),
            "no AAP 0.4.7 row covers two producers of one path: {error:?}"
        );
        assert_eq!(
            error.to_string(),
            format!(
                "deck {} would be written to the page 'index.html', which is the site's listing page; \
                 rename the deck",
                deck.display()
            )
        );
        assert_eq!(
            fs::read(site.join("index.html")).expect("read the index"),
            index_before,
            "the refusal is raised in the plan phase, so the last good site is untouched"
        );
        assert!(
            !fs::read_to_string(site.join("index.html"))
                .expect("read the index")
                .contains("Deck called index"),
            "the deck's page was not written over the listing page"
        );
    }

    #[test]
    fn a_single_file_path_named_index_md_is_refused_the_same_way() {
        let workspace = workspace();
        let deck = workspace.path().join("slides/index.md");
        write(&deck, "# Index deck\n");
        let site = workspace.path().join("site");

        let error = build_site(&options(&deck, &site), &mut Diagnostics::new(false))
            .expect_err("a single-file PATH cannot claim the listing page either");

        assert!(matches!(error, MkslidesError::Other(_)), "{error:?}");
        assert_eq!(
            error.to_string(),
            format!(
                "deck {} would be written to the page 'index.html', which is the site's listing page; \
                 rename the deck",
                deck.display()
            )
        );
        assert!(!site.exists(), "a refused plan writes nothing");
    }

    #[test]
    fn two_decks_that_map_to_one_page_are_refused_naming_both() {
        let workspace = workspace();
        let input = workspace.path().join("slides");
        write(&input.join("a.md"), "# Lower case\n");
        write(&input.join("a.MD"), "# Upper case\n");
        let site = workspace.path().join("site");

        let error = build_site(&options(&input, &site), &mut Diagnostics::new(false))
            .expect_err("two decks cannot share one page");

        assert!(matches!(error, MkslidesError::Other(_)), "{error:?}");
        assert_eq!(
            error.to_string(),
            format!(
                "decks {} and {} both map to the page 'a.html'; rename one of them",
                input.join("a.MD").display(),
                input.join("a.md").display()
            ),
            "discovery's byte order names a.MD first, and both sources are named"
        );
        assert!(!site.exists(), "a refused plan writes nothing");
    }

    #[test]
    fn an_asset_on_a_payload_path_warns_and_keeps_the_vendored_file() {
        let workspace = workspace();
        let input = workspace.path().join("slides");
        let site = workspace.path().join("site");
        write(
            &input.join("a.md"),
            "# Deck\n\n[script](revealjs/dist/reveal.js)\n",
        );
        write(
            &input.join("revealjs/dist/reveal.js"),
            "the user's own bytes",
        );

        let mut lenient = Diagnostics::new(false);
        let outcome = build_site(&options(&input, &site), &mut lenient)
            .expect("a lenient run builds the site anyway");

        assert_eq!(
            outcome.warnings_emitted, 1,
            "one skipped asset, one warning"
        );
        assert!(
            !outcome
                .watch_paths
                .contains(&input.join("revealjs/dist/reveal.js")),
            "a skipped asset is not watched: {:?}",
            outcome.watch_paths
        );
        let written =
            fs::read(site.join("revealjs/dist/reveal.js")).expect("the payload file is readable");
        assert_ne!(
            written.as_slice(),
            b"the user's own bytes".as_slice(),
            "the vendored payload keeps its own bytes"
        );

        let strict = build_site(&options(&input, &site), &mut Diagnostics::new(true))
            .expect_err("--strict escalates the collision");
        match strict {
            MkslidesError::EscalatedWarning(text) => assert_eq!(
                text,
                format!(
                    "asset 'revealjs/dist/reveal.js' referenced from {} collides with the payload \
                     file 'revealjs/dist/reveal.js' and was not copied",
                    input.join("a.md").display()
                )
            ),
            other => panic!("expected an escalated warning, got {other:?}"),
        }
    }

    #[test]
    fn a_deck_on_a_payload_file_an_asset_on_a_page_and_a_favicon_collision_are_refused() {
        // Five ways one site-relative path gets a second producer. Each is refused, naming both
        // paths, without writing; a user asset on a payload path is the sixth and only warns, and has
        // its own case above.
        type Setup = fn(&Path) -> BuildOptions;
        let cases: [(&str, Setup, [&str; 3]); 5] = [
            (
                "a deck on a payload file",
                |workspace| {
                    let input = workspace.join("payload-deck");
                    write(
                        &input.join("revealjs/plugin/notes/speaker-view.md"),
                        "# Speaker view\n",
                    );
                    options(&input, &workspace.join("site"))
                },
                [
                    "revealjs/plugin/notes/speaker-view.md",
                    "would be written to the payload file \
                     'revealjs/plugin/notes/speaker-view.html'",
                    "rename the deck",
                ],
            ),
            (
                "an asset on the listing page",
                |workspace| {
                    let input = workspace.join("asset-on-index");
                    write(&input.join("a.md"), "# Deck\n\n[listing](index.html)\n");
                    write(&input.join("index.html"), "a page of the user's own");
                    options(&input, &workspace.join("site"))
                },
                [
                    "asset 'index.html'",
                    "would replace the page 'index.html'",
                    "a.md",
                ],
            ),
            (
                "an asset on a deck page",
                |workspace| {
                    let input = workspace.join("asset-on-page");
                    write(&input.join("a.md"), "# Deck\n\n[page](b.html)\n");
                    write(&input.join("b.md"), "# Deck B\n");
                    write(&input.join("b.html"), "a page of the user's own");
                    options(&input, &workspace.join("site"))
                },
                ["asset 'b.html'", "would replace the page 'b.html'", "a.md"],
            ),
            (
                "a favicon on a page",
                |workspace| {
                    let input = workspace.join("favicon-on-page");
                    write(&input.join("a.md"), "# Deck\n");
                    write(&input.join("a.html"), "a page of the user's own");
                    let mut configured = options(&input, &workspace.join("site"));
                    configured.config.slides.favicon = Some(PathBuf::from("a.html"));
                    configured.config_dir = Some(input.clone());
                    configured
                },
                ["favicon ", "would replace the page 'a.html'", "a.html"],
            ),
            (
                "an asset on the favicon",
                |workspace| {
                    let input = workspace.join("asset-on-favicon");
                    write(&input.join("a.md"), "# Deck\n\n[icon](fav.png)\n");
                    write(&input.join("fav.png"), "an icon of the user's own");
                    let mut configured = options(&input, &workspace.join("site"));
                    configured.config.slides.favicon = Some(PathBuf::from("fav.png"));
                    configured.config_dir = Some(input.clone());
                    configured
                },
                [
                    "asset 'fav.png'",
                    "would replace the favicon 'fav.png'",
                    "a.md",
                ],
            ),
        ];

        for (name, setup, fragments) in cases {
            let workspace = workspace();
            let configured = setup(workspace.path());

            let error = build_site(&configured, &mut Diagnostics::new(false))
                .expect_err("one site-relative path has one producer");

            assert!(
                matches!(error, MkslidesError::Other(_)),
                "{name}: no AAP 0.4.7 row covers it: {error:?}"
            );
            let text = error.to_string();
            for fragment in fragments {
                assert!(text.contains(fragment), "{name}: {text}");
            }
            assert!(
                !configured.site_dir.exists(),
                "{name}: a refused plan writes nothing"
            );
        }
    }
}
