//! Layer 2 of the acceptance suite: the build pipeline called as a library (`AAP` 0.12.3).
//!
//! These cases drive `mkslides::builder::build_site` directly — no window, no display, no compiled
//! binary, no `#[ignore]` — because two properties of the pipeline cannot be reached from any other
//! suite. The first is *plan, then commit*: a rebuild that fails must leave the last good site
//! exactly as it was (`FR-12`, `PF-2`), which `serve` depends on to keep showing a working page
//! under its error overlay. The second is discovery and output-path arithmetic (`FR-5`, `AAP`
//! 0.4.6): which files become decks, which are skipped, what each page is called, and the byte
//! order the index inherits (`NFR-7`).
//!
//! Four cases also touch the payload. [`math_deck_links_katex_before_plugin_bundle`] asserts the
//! plugin support-asset order of `AAP` 0.9.3 and `DR-22`, and the `RevealMath.KaTeX` registration
//! `PF-3` names, because a bare `RevealMath` would hand `Reveal.initialize` the plugin factory
//! instead of a plugin. [`every_deck_page_links_the_league_gothic_face_sheet`] covers the face sheet
//! `DR-25` links beside the theme stylesheet,
//! [`math_deck_spells_the_katex_local_base_plainly_at_each_depth`] covers the page-relative
//! `katex.local` the math plugin resolves its typesetter from, and
//! [`an_author_katex_extensions_list_is_dropped_in_the_page_and_reported`] covers the one author
//! katex option this payload cannot honour.
//!
//! Two cases pin the reserved destinations of `DR-24` end to end:
//! [`a_deck_on_the_listing_page_is_refused_and_the_last_good_site_survives`] and
//! [`two_decks_that_map_to_one_page_are_refused`]. Both start from a real directory of decks rather
//! than from a hand-built [`BuildOptions`], which is what makes them worth repeating here: they
//! check that discovery's own output is what collides.
//!
//! Two conventions hold throughout. Every input deck and every site tree lives inside a
//! [`tempfile::TempDir`], so no case writes into the repository. And every page is compared through
//! [`page`], which reads it exactly as the build wrote it: the renderer emits every path it composed
//! with plain `/` — those values arrive at the template as safe strings — so an assertion names the
//! site-relative link a browser resolves and never depends on the platform's path separator.

use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use walkdir::WalkDir;

use mkslides::builder::{build_site, BuildOptions, BuildOutcome};
use mkslides::config::{self, Config};
use mkslides::error::{Diagnostics, MkslidesError};

/// The committed reference fixture every SC-1, SC-2 and SC-7 case is built from (`AAP` 0.12.5).
const FIXTURE: &str = "tests/fixtures/reference";

/// A line no deck of the fixture contains, so a page holding it can only have come from an edit.
const SENTINEL: &str = "mkslides-builder-sentinel";

/// The three deck sources of the reference fixture, in discovery order.
const FIXTURE_DECKS: [&str; 3] = ["a.md", "b.md", "sub/c.md"];

/// A copy of the reference fixture, in a [`TempDir`] of its own.
///
/// The copy is binary-safe, because `img/pic.png` is a real PNG and the asset-copy step is under
/// test: a text-only copy would turn the image into mojibake and the build would still pass.
fn fixture_copy() -> TempDir {
    let workspace = TempDir::new().expect("a temporary directory for the fixture copy");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE);
    copy_tree(&source, workspace.path());
    workspace
}

/// Copies `from` into `to` recursively, leaving the sources untouched.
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

/// The [`BuildOptions`] a run over `input` into `site_dir` uses.
///
/// `src/cli.rs` resolves the config file against the working directory and passes the pair on; a
/// test has no working directory of its own, so the config file is resolved against `input` — or,
/// for a single-file `PATH`, against the directory that holds it. When no `mkslides.yml` is there
/// the built-in defaults apply, exactly as they do for a run that never wrote one (`AAP` 0.4.3) —
/// built here rather than through `config::load(None)`, which would look for `mkslides.yml` in the
/// process's working directory and so make the case depend on where `cargo test` was started.
fn options_for(input: &Path, site_dir: &Path) -> Result<BuildOptions, MkslidesError> {
    let config_root = if input.is_file() {
        input
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
    } else {
        input.to_path_buf()
    };
    let candidate = config_root.join(config::DEFAULT_CONFIG_FILE);
    let config_file = if candidate.is_file() {
        Some(candidate)
    } else {
        None
    };
    let (config, config_dir) = match &config_file {
        Some(path) => config::load(Some(path.as_path()))?,
        None => (Config::default(), None),
    };
    Ok(BuildOptions {
        input: input.to_path_buf(),
        site_dir: site_dir.to_path_buf(),
        config,
        config_file,
        config_dir,
        live: false,
    })
}

/// Builds `input` into `site_dir`, returning the outcome or the typed diagnostic unchanged.
///
/// The `Result` is handed back rather than unwrapped so a case can assert a *failed* rebuild: a
/// helper that panicked on failure could not tell the last-good-site assertion from a typo in the
/// test itself.
fn build(input: &Path, site_dir: &Path, strict: bool) -> Result<BuildOutcome, MkslidesError> {
    let options = options_for(input, site_dir)?;
    let mut diagnostics = Diagnostics::new(strict);
    build_site(&options, &mut diagnostics)
}

/// Reads `path` as UTF-8 text, naming the file when it cannot be read.
fn read(path: &Path) -> String {
    fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()))
}

/// Reads a page a build wrote.
///
/// The renderer emits every path it composed as a safe string, so the file carries each
/// site-relative link spelled with plain `/` and no entity reference is decoded here: a case that
/// asserts on a link is asserting the bytes the build wrote and a browser resolves (`AAP` 0.1.1).
fn page(path: &Path) -> String {
    read(path)
}

/// Whether `path` exists.
fn exists(path: &Path) -> bool {
    path.exists()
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

/// The byte offset of each needle in `haystack`, in the order the needles are given.
///
/// A missing needle is a failure that names it, because "not found" and "found later than the
/// other one" are different faults and only the second is about ordering.
fn positions(haystack: &str, needles: &[&str]) -> Vec<usize> {
    needles
        .iter()
        .map(|needle| {
            haystack
                .find(needle)
                .unwrap_or_else(|| panic!("{needle} is absent from the page"))
        })
        .collect()
}

/// Asserts `needles` all appear in `haystack` and in exactly that order.
fn assert_in_order(haystack: &str, needles: &[&str]) {
    let found = positions(haystack, needles);
    assert!(
        found.windows(2).all(|pair| pair[0] < pair[1]),
        "{needles:?} must appear in this order, found at {found:?}"
    );
}

/// Every page under `site` except the index and the embedded payload, `/`-joined and byte-sorted.
///
/// The result is the deck set a build produced, derived from the tree rather than from directory
/// iteration order, so a page written where nothing should be is visible (NFR-7).
fn built_pages(site: &Path) -> Vec<String> {
    let mut pages: Vec<String> = WalkDir::new(site)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| {
            let relative = entry
                .path()
                .strip_prefix(site)
                .unwrap_or_else(|_| panic!("{} is inside the site", entry.path().display()));
            relative
                .components()
                .map(|component| component.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<String>>()
                .join("/")
        })
        .filter(|relative| relative.ends_with(".html"))
        .filter(|relative| relative != "index.html" && !relative.starts_with("revealjs/"))
        .collect();
    pages.sort_by(|left, right| left.as_bytes().cmp(right.as_bytes()));
    pages
}

#[test]
fn rebuild_after_edit_updates_the_page() {
    let fixture = fixture_copy();
    let input = fixture.path().to_path_buf();
    let workspace = TempDir::new().expect("a temporary directory for the site");
    let site = workspace.path().join("site");

    let outcome = build(&input, &site, false).expect("the first build succeeds");
    assert_eq!(
        outcome.deck_count,
        FIXTURE_DECKS.len(),
        "the fixture holds a.md, b.md and sub/c.md"
    );
    let before = page(&site.join("a.html"));
    assert!(
        !before.contains(SENTINEL),
        "the sentinel cannot be in the page before the edit: {before}"
    );

    // The watcher's contract, and the contract `serve` arms itself from (`AAP` 0.9.2): the decks,
    // the config file and the referenced asset are all paths a rebuild must notice.
    for expected in [
        input.join("a.md"),
        input.join("b.md"),
        input.join("sub/c.md"),
        input.join("mkslides.yml"),
        input.join("img/pic.png"),
    ] {
        assert!(
            outcome.watch_paths.contains(&expected),
            "{} must be watched: {:?}",
            expected.display(),
            outcome.watch_paths
        );
    }
    assert!(
        !outcome
            .watch_paths
            .iter()
            .any(|path| path.starts_with(&site)),
        "the site dir is never watched, or a rebuild loops: {:?}",
        outcome.watch_paths
    );

    let edited = format!(
        "{}\n\n---\n\n## Sentinel slide\n\n{SENTINEL}\n",
        read(&input.join("a.md"))
    );
    write(&input.join("a.md"), &edited);

    // The second build into the same site dir is the model `serve` uses for every rebuild, so an
    // existing site dir — and the payload inside it — must not be an obstacle (`FR-12`).
    let outcome = build(&input, &site, false).expect("a rebuild into the same site dir succeeds");
    assert_eq!(outcome.deck_count, FIXTURE_DECKS.len());

    let after = page(&site.join("a.html"));
    assert!(
        after.contains(SENTINEL),
        "the rebuilt page carries the edit: {after}"
    );
    assert!(
        page(&site.join("index.html")).contains("href=\"sub/c.html\""),
        "the index still lists every deck after a rebuild"
    );
}

#[test]
fn rebuild_after_delete_removes_page_and_index_entry() {
    let fixture = fixture_copy();
    let input = fixture.path().to_path_buf();
    let workspace = TempDir::new().expect("a temporary directory for the site");
    let site = workspace.path().join("site");

    build(&input, &site, false).expect("the first build succeeds");
    assert!(exists(&site.join("sub/c.html")), "the nested page exists");
    assert!(
        page(&site.join("index.html")).contains("href=\"sub/c.html\""),
        "the index links the nested deck"
    );

    fs::remove_file(input.join("sub/c.md")).expect("delete the nested deck");

    let outcome = build(&input, &site, false).expect("the rebuild after a delete succeeds");
    assert_eq!(
        outcome.deck_count,
        FIXTURE_DECKS.len() - 1,
        "the deleted deck is no longer discovered"
    );
    assert!(
        !exists(&site.join("sub/c.html")),
        "the page of a deleted deck is not left behind"
    );
    let index = page(&site.join("index.html"));
    assert!(
        !index.contains("sub/c.html"),
        "the index drops the deleted deck: {index}"
    );
    assert!(index.contains("href=\"a.html\""), "{index}");
    assert!(index.contains("href=\"b.html\""), "{index}");
    assert_eq!(
        built_pages(&site),
        ["a.html".to_string(), "b.html".to_string()],
        "the site holds exactly the two surviving pages"
    );
}

#[test]
fn invalid_rebuild_keeps_last_good_site_then_converges() {
    let fixture = fixture_copy();
    let input = fixture.path().to_path_buf();
    let workspace = TempDir::new().expect("a temporary directory for the site");
    let site = workspace.path().join("site");

    build(&input, &site, false).expect("the first build succeeds");
    let page_before = fs::read(site.join("b.html")).expect("read the last good page");
    let index_before = fs::read(site.join("index.html")).expect("read the last good index");

    // An unterminated quoted scalar: the block is present, so it must parse, and it cannot (D-4).
    let b_deck = input.join("b.md");
    write(
        &b_deck,
        "---\ntheme: \"unterminated\n---\n\n# Reference Deck B\n\nbroken\n",
    );

    let error = build(&input, &site, false).expect_err("invalid front matter fails the rebuild");
    let text = error.to_string();
    assert!(
        matches!(error, MkslidesError::InvalidFrontMatterYaml { .. }),
        "the deck's front matter is the fault: {text}"
    );
    assert!(
        text.starts_with("invalid YAML in "),
        "D-4 names the file it could not parse: {text}"
    );
    assert!(
        text.contains(&format!("{} at line 2", b_deck.display())),
        "D-4 names the deck and the line of the fault: {text}"
    );

    // The whole point of planning in memory before touching disk: the site a reader is looking at
    // is still the site the last successful build produced.
    assert_eq!(
        fs::read(site.join("b.html")).expect("read the page after the failed rebuild"),
        page_before,
        "a failed rebuild must not touch the last good deck page"
    );
    assert_eq!(
        fs::read(site.join("index.html")).expect("read the index after the failed rebuild"),
        index_before,
        "a failed rebuild must not touch the last good index page"
    );
    assert!(
        site.join("revealjs/dist/reveal.js").is_file(),
        "the payload a failed rebuild never got to write is still in place"
    );

    // The repair converges: the same site dir, the same options, a valid deck again.
    write(
        &b_deck,
        "---\ntheme: dracula\n---\n\n# Reference Deck B\n\nmk-sentinel-repaired\n\n\
         ![Picture](img/pic.png)\n",
    );
    let outcome = build(&input, &site, false).expect("the repaired build succeeds");
    assert_eq!(outcome.deck_count, FIXTURE_DECKS.len());
    let repaired = page(&site.join("b.html"));
    assert!(
        repaired.contains("mk-sentinel-repaired"),
        "the repaired page reflects the source: {repaired}"
    );
    assert!(
        repaired.contains("revealjs/dist/theme/dracula.css"),
        "the front matter theme is applied again: {repaired}"
    );

    // A warning is not an error: the build still commits (`--strict` is what escalates it, and the
    // escalation is asserted below rather than assumed here).
    write(
        &input.join("a.md"),
        "---\nheadline: a key this contract does not define\n---\n\n# Reference Deck A\n\n\
         mk-sentinel-warned\n",
    );
    let outcome = build(&input, &site, false).expect("a warning does not block the build");
    assert_eq!(
        outcome.warnings_emitted, 1,
        "the unknown front matter key is the build's one warning"
    );
    let warned = page(&site.join("a.html"));
    assert!(
        warned.contains("mk-sentinel-warned"),
        "the page was committed despite the warning: {warned}"
    );

    // The same input under `--strict` stops at that warning and commits nothing, so the site keeps
    // the pages the lenient build wrote (AAP 0.4.8).
    let escalated = build(&input, &site, true).expect_err("--strict escalates the warning");
    let text = escalated.to_string();
    assert!(
        matches!(escalated, MkslidesError::EscalatedWarning(_)),
        "the escalation keeps the warning's text: {text}"
    );
    assert!(
        text.contains("unknown front matter key 'headline'"),
        "the escalated warning names the offending key: {text}"
    );
    assert!(
        page(&site.join("a.html")).contains("mk-sentinel-warned"),
        "a strict run that stops at a warning leaves the last good page in place"
    );
}

#[test]
fn discovery_skips_hidden_entries_and_the_site_dir() {
    let workspace = TempDir::new().expect("a temporary directory for the tree");
    let input = workspace.path().join("docs");
    // The site dir lives inside the input, which is the documented layout: discovery must prune it,
    // and the commit step empties it, so an earlier build's pages can never become decks.
    let site = input.join("site");

    for deck in ["visible.md", "sub/also-visible.md", "third.md"] {
        write(&input.join(deck), "# A deck\n");
    }
    write(&input.join(".hidden/deck.md"), "# Hidden deck\n");
    write(&input.join("sub/.draft.md"), "# Draft deck\n");
    write(&site.join("ghost.md"), "# Ghost deck\n");

    let outcome = build(&input, &site, false).expect("the build succeeds");
    assert_eq!(
        outcome.deck_count, 3,
        "only the three visible decks are discovered"
    );

    for absent in [
        "site/ghost.html",
        ".hidden/deck.html",
        "sub/.draft.html",
        "ghost.html",
        "deck.html",
        "draft.html",
    ] {
        assert!(
            !exists(&site.join(absent)),
            "{absent} must not be built from a hidden entry or from the site dir"
        );
    }
    let index = page(&site.join("index.html"));
    for absent in [
        "ghost",
        "Ghost deck",
        "Hidden deck",
        "Draft deck",
        ".hidden",
        "draft",
    ] {
        assert!(
            !index.contains(absent),
            "the index lists nothing from a skipped entry: {index}"
        );
    }
    for present in [
        "href=\"visible.html\"",
        "href=\"third.html\"",
        "href=\"sub/also-visible.html\"",
    ] {
        assert!(index.contains(present), "{present} is listed: {index}");
    }

    // The reverse guard: an input that *is* the site dir, or lies inside it, would be deleted by
    // the emptying step, so it is refused with D-14. `src/builder/mod.rs` owns this check and
    // `src/cli.rs` repeats it for the command line; the pipeline is the one under test here.
    let same = build(&site, &site, false).expect_err("an input that is the site dir is refused");
    assert!(
        matches!(same, MkslidesError::InputInsideSiteDir { .. }),
        "{same}"
    );
    assert_eq!(
        same.to_string(),
        format!(
            "input path {} is inside the site dir {}",
            site.display(),
            site.display()
        )
    );
    let nested = build(&site.join("nested"), &site, false)
        .expect_err("an input inside the site dir is refused");
    assert!(
        matches!(nested, MkslidesError::InputInsideSiteDir { .. }),
        "{nested}"
    );
    assert!(
        input.join("visible.md").is_file(),
        "the sources survive every refusal"
    );
}

#[test]
fn discovery_sorts_by_bytes_of_the_relative_path() {
    let workspace = TempDir::new().expect("a temporary directory for the tree");
    let input = workspace.path().join("decks");
    let site = workspace.path().join("site");

    // The mixed case is the point: byte order puts every ASCII upper-case name before every
    // lower-case one, which a case-insensitive or locale-aware sort would get wrong (NFR-7).
    for deck in ["b.md", "a.md", "B.md", "Z.md", "c/d.md", "c/a.md"] {
        write(&input.join(deck), &format!("# Deck {deck}\n"));
    }

    let outcome = build(&input, &site, false).expect("the build succeeds");
    assert_eq!(outcome.deck_count, 6);

    let index = page(&site.join("index.html"));
    assert_in_order(
        &index,
        &[
            "href=\"B.html\"",
            "href=\"Z.html\"",
            "href=\"a.html\"",
            "href=\"b.html\"",
            "href=\"c/a.html\"",
            "href=\"c/d.html\"",
        ],
    );

    // The deck set itself, from the tree rather than from directory iteration order.
    let expected: Vec<String> = [
        "B.html", "Z.html", "a.html", "b.html", "c/a.html", "c/d.html",
    ]
    .iter()
    .map(ToString::to_string)
    .collect();
    assert_eq!(built_pages(&site), expected);
}

#[test]
fn single_file_path_maps_to_name_html() {
    let fixture = fixture_copy();
    let deck = fixture.path().join("a.md");
    let workspace = TempDir::new().expect("a temporary directory for the site");
    let site = workspace.path().join("site");

    let outcome = build(&deck, &site, false).expect("a single-file build succeeds");
    assert_eq!(outcome.deck_count, 1, "the file is the only deck");

    // DR-8: the page is named after the file, and the index page is still an index — a single-file
    // build no longer overwrites it.
    assert!(
        exists(&site.join("a.html")),
        "a file PATH maps to <name>.html at the site root"
    );
    assert_eq!(
        built_pages(&site),
        ["a.html".to_string()],
        "one deck, one page, and no nested page anywhere"
    );

    let index = page(&site.join("index.html"));
    assert!(
        index.contains("href=\"a.html\""),
        "the index links the one deck: {index}"
    );
    assert_eq!(
        index.matches("<li>").count(),
        1,
        "the index lists exactly one deck: {index}"
    );
    assert!(
        index.contains("<title>Reference</title>"),
        "the index page kept its own title from the fixture config: {index}"
    );
    assert!(
        !index.contains("data-markdown") && !index.contains("revealjs/dist/reveal.js"),
        "the index page is the listing, not the deck page: {index}"
    );
}

#[test]
fn blank_titles_fall_back_to_the_file_stem_on_the_index_and_the_deck_page() {
    let workspace = TempDir::new().expect("a temporary directory for the tree");
    let input = workspace.path().join("decks");
    let site = workspace.path().join("site");

    // The three ways a title can resolve to nothing (FR-6, AAP 0.4.5): a `# ` line with nothing
    // after it, `title: ""` and `title: "   "`. A step that yields nothing after trimming is not a
    // title, so each of these decks takes the chain's last step, its file stem.
    write(
        &input.join("empty-heading.md"),
        "# \n\nA deck whose only heading line is the bare marker.\n",
    );
    write(
        &input.join("empty-fm.md"),
        "---\ntitle: \"\"\n---\n\nA deck whose front matter title is empty.\n",
    );
    write(
        &input.join("ws-fm.md"),
        "---\ntitle: \"   \"\n---\n\nA deck whose front matter title is only spaces.\n",
    );

    let outcome = build(&input, &site, false).expect("the three blank-title decks build");
    assert_eq!(outcome.deck_count, 3, "each deck is discovered");

    // The user-visible outcome on the index: a label a reader can see and click, on an href that
    // opens the deck. A blank title would leave an anchor with no text, no accessible name and no
    // clickable pixel (FR-9).
    let index = page(&site.join("index.html"));
    for stem in ["empty-heading", "empty-fm", "ws-fm"] {
        let anchor = format!("<a href=\"{stem}.html\">{stem}</a>");
        assert!(
            index.contains(&anchor),
            "the index labels and links a blank-titled deck by its file stem: {anchor} absent from {index}"
        );
    }

    // And the same title reaches the deck page's own `<title>` (AAP 0.9.3), so the document a
    // browser shows is not nameless either.
    for stem in ["empty-heading", "empty-fm", "ws-fm"] {
        let deck = page(&site.join(format!("{stem}.html")));
        assert!(
            deck.contains(&format!("<title>{stem}</title>")),
            "the deck page carries the file stem as its document title: {deck}"
        );
    }
}

#[test]
fn a_deck_on_the_listing_page_is_refused_and_the_last_good_site_survives() {
    // `index.md` is an ordinary deck name, and the listing page is reserved (FR-9, DR-8, DR-24). The
    // build therefore has to refuse the deck, naming it, instead of writing it and then overwriting
    // it with the index — and the refusal belongs to the plan phase, so the site the previous build
    // produced is still there afterwards (PF-2).
    let fixture = fixture_copy();
    let workspace = TempDir::new().expect("a temporary directory for the site");
    let site = workspace.path().join("site");
    build(fixture.path(), &site, false).expect("the first build succeeds");
    let index_before = read(&site.join("index.html"));

    let deck = fixture.path().join("index.md");
    write(&deck, "# Deck called index\n\nbody index\n");
    let error = build(fixture.path(), &site, false).expect_err("the listing page is reserved");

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
        read(&site.join("index.html")),
        index_before,
        "the last good site is untouched"
    );
    assert!(
        !page(&site.join("index.html")).contains("Deck called index"),
        "the deck was not written over the listing page"
    );
}

#[test]
fn two_decks_that_map_to_one_page_are_refused() {
    // `a.md` and `a.MD` are both decks — FR-5 compares the extension case-insensitively — and both
    // become `a.html`, so one of them would be lost and the index would list one URL twice.
    let workspace = TempDir::new().expect("a temporary directory for the decks");
    let site = workspace.path().join("site");
    write(&workspace.path().join("a.md"), "# Lower case\n");
    write(&workspace.path().join("a.MD"), "# Upper case\n");

    let error = build(workspace.path(), &site, false).expect_err("one page, two producers");

    let text = error.to_string();
    assert!(text.contains("both map to the page 'a.html'"), "{text}");
    assert!(
        text.contains("a.MD") && text.contains("a.md"),
        "both sources are named: {text}"
    );
    assert!(!exists(&site), "a refused plan writes nothing");
}

#[test]
fn a_scheme_shaped_deck_name_is_listed_page_relative() {
    // A deck named `javascript:x.md` is written to `javascript:x.html`, and a browser reads an href
    // whose first segment carries a `:` as an absolute URL of that scheme rather than as the link to
    // the page the build wrote — so AAP 0.4.6's "every link is relative to the page itself" is only
    // kept if the listing percent-encodes the colon (FR-9). The deck stays reachable by clicking its
    // entry, and the encoded href still decodes to the file that is on disk.
    let workspace = TempDir::new().expect("a temporary directory for the decks");
    let input = workspace.path().join("decks");
    let site = workspace.path().join("site");
    write(
        &input.join("javascript:x.md"),
        "# JavaScript scheme\n\nA deck whose name begins with a scheme.\n",
    );
    write(
        &input.join("data:y.md"),
        "# Data scheme\n\nA deck whose name begins with another scheme.\n",
    );
    write(&input.join("plain.md"), "# Plain\n\nAn ordinary deck.\n");

    let outcome = build(&input, &site, false).expect("the three decks build");
    assert_eq!(outcome.deck_count, 3, "each deck is discovered");

    // Every deck keeps its own page name; only the URL spelling of it is encoded (AAP 0.4.6).
    assert_eq!(
        built_pages(&site),
        [
            "data:y.html".to_string(),
            "javascript:x.html".to_string(),
            "plain.html".to_string(),
        ],
        "each deck is written under its own name"
    );

    let index = page(&site.join("index.html"));
    for href in ["javascript%3Ax.html", "data%3Ay.html", "plain.html"] {
        assert!(
            index.contains(&format!("href=\"{href}\"")),
            "the index links {href}: {index}"
        );
    }

    for href in index
        .split("href=\"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
    {
        let first_segment = href.split('/').next().unwrap_or_default();
        assert!(
            !first_segment.contains(':'),
            "the first segment of {href:?} carries a colon, so a browser reads the whole href as an \
             absolute URL of a scheme and the deck is unreachable from the listing: {index}"
        );
    }

    assert_eq!(
        percent_encoding::percent_decode_str("javascript%3Ax.html")
            .decode_utf8()
            .expect("the encoding is ASCII"),
        "javascript:x.html",
        "the href does not decode to the page that was written"
    );
}

#[test]
fn math_deck_links_katex_before_plugin_bundle() {
    // `plugins` is a site-wide config key with no front matter counterpart (AAP 0.4.4, 0.4.5), so
    // the math selection goes in the config file. A deck that carried it in its front matter would
    // produce D-6 instead of a math deck.
    let fixture = fixture_copy();
    write(
        &fixture.path().join(config::DEFAULT_CONFIG_FILE),
        "index:\n  title: Reference\nplugins:\n  - markdown\n  - highlight\n  - notes\n  - math\n",
    );
    let workspace = TempDir::new().expect("a temporary directory for the site");
    let site = workspace.path().join("site");

    let outcome = build(fixture.path(), &site, false).expect("a math build succeeds");
    assert_eq!(outcome.deck_count, FIXTURE_DECKS.len());

    let deck = page(&site.join("a.html"));

    // 1. The typesetter is loaded before the plugin that delegates to it (AAP 0.9.3, DR-22).
    assert_in_order(
        &deck,
        &[
            "revealjs/katex/katex.min.css",
            "revealjs/katex/katex.min.js",
            "revealjs/plugin/math/math.js",
        ],
    );

    // 2. The plugin array registers the KaTeX typesetter, never the bare `RevealMath` factory — so
    //    every occurrence of the global in the page is the `.KaTeX` one (PF-3).
    let mut remainder = deck.as_str();
    let mut occurrences = 0_usize;
    while let Some(offset) = remainder.find("RevealMath") {
        let after = &remainder[offset + "RevealMath".len()..];
        assert!(
            after.starts_with(".KaTeX"),
            "every RevealMath in the page must be RevealMath.KaTeX: {deck}"
        );
        occurrences += 1;
        remainder = after;
    }
    assert!(occurrences > 0, "the math plugin is registered: {deck}");
    assert!(
        deck.contains("plugins: [RevealMarkdown, RevealHighlight, RevealNotes, RevealMath.KaTeX]"),
        "the initialize call names every configured plugin's global, in config order: {deck}"
    );

    // 3. The offline payload the page links actually exists under the site dir (PF-3): a link to a
    //    file the build never wrote would leave the typesetter to fetch from a CDN.
    for path in [
        "revealjs/katex/katex.min.css",
        "revealjs/katex/katex.min.js",
        "revealjs/plugin/math/math.js",
    ] {
        assert!(
            site.join(path).is_file(),
            "{path} must be written into the site"
        );
    }

    // 4. A build of the untouched fixture — default plugins, no math — links none of the three.
    let plain = fixture_copy();
    let plain_workspace = TempDir::new().expect("a temporary directory for the plain site");
    let plain_site = plain_workspace.path().join("site");
    build(plain.path(), &plain_site, false).expect("the default build succeeds");
    let plain_deck = page(&plain_site.join("a.html"));
    for absent in [
        "revealjs/katex/katex.min.css",
        "revealjs/katex/katex.min.js",
        "revealjs/plugin/math/math.js",
    ] {
        assert!(
            !plain_deck.contains(absent),
            "a deck whose plugins exclude math links no {absent}: {plain_deck}"
        );
    }
    assert!(
        !plain_deck.contains("RevealMath"),
        "the math global is absent when the plugin is not configured: {plain_deck}"
    );
}

/// The listing page is a reveal.js presentation root, so the theme and stylesheets it links can style it.
///
/// Without `class="reveal-viewport"` on `<body>` and a `div class="reveal"` around the listing,
/// every rule of `reveal.css` and of the theme stylesheet is scoped away and reset.css's zero
/// padding is the whole appearance: list markers laid out off-screen and clipped, text flush to the
/// viewport corner, and no rule styles or hovers a listing link, so hover changes nothing but the
/// cursor. The two hooks are therefore all this page contributes to its own appearance: AAP 0.8
/// leaves this crate exactly one styling exception — the error overlay in live.js — and the
/// template authors no rule of its own.
///
/// The hooks are asserted in both states because the two are separate template branches, and the
/// listing contract of AAP 0.9.4 — every deck link inside the wrapper, the empty-state message in
/// place of the list — is only meaningful inside the root. The theme itself supplies the
/// typography, colour, background, list indentation, paragraph spacing and link hover state
/// (AAP 0.8), and the four stylesheet links stay the sequence AAP 0.9.3 fixes. The absence of a
/// `<style` element is asserted for the same reason: a rule authored here would be a styling
/// surface the plan enumerates no exception for.
#[test]
fn index_page_emits_the_reveal_presentation_root_in_both_states() {
    let workspace = TempDir::new().expect("a temporary directory for both states");
    let site = workspace.path().join("site");

    let input = workspace.path().join("decks");
    for deck in ["a.md", "b.md", "sub/c.md"] {
        write(&input.join(deck), &format!("# Deck {deck}\n"));
    }
    build(&input, &site, false).expect("the populated build succeeds");
    let populated = page(&site.join("index.html"));

    let hooks = ["<body class=\"reveal-viewport\">", "<div class=\"reveal\">"];
    for hook in hooks {
        assert!(
            populated.contains(hook),
            "the listing must carry {hook}: {populated}"
        );
    }

    let root = populated
        .find("<div class=\"reveal\">")
        .expect("the presentation root is present");
    let close = populated
        .find("</div>")
        .unwrap_or_else(|| panic!("the presentation root is not closed: {populated}"));
    for href in ["href=\"a.html\"", "href=\"b.html\"", "href=\"sub/c.html\""] {
        let found = populated
            .find(href)
            .unwrap_or_else(|| panic!("{href} is absent from the listing: {populated}"));
        assert!(
            root < found && found < close,
            "{href} must sit inside the presentation root, found at {found} between {root} and {close}: {populated}"
        );
    }

    // The empty state is the other branch of the same template: it carries the same root, and the
    // message D-15 fixes takes the list's place inside it (AAP 0.9.4).
    let empty_input = workspace.path().join("empty");
    fs::create_dir_all(&empty_input).expect("an input directory with no decks");
    let empty_site = workspace.path().join("empty-site");
    build(&empty_input, &empty_site, false).expect("the empty build succeeds");
    let empty = page(&empty_site.join("index.html"));

    for hook in hooks {
        assert!(
            empty.contains(hook),
            "the empty listing must carry {hook}: {empty}"
        );
    }
    let root = empty
        .find("<div class=\"reveal\">")
        .expect("the presentation root is present");
    let close = empty
        .find("</div>")
        .unwrap_or_else(|| panic!("the presentation root is not closed: {empty}"));
    let message = "No slideshows found. Add a Markdown file to the source directory and rebuild.";
    let found = empty
        .find(message)
        .unwrap_or_else(|| panic!("the empty-state message is absent: {empty}"));
    assert!(
        root < found && found < close,
        "the empty-state message must sit inside the presentation root: {empty}"
    );
    assert!(
        !empty.contains("<li>"),
        "the empty state shows the message instead of a list: {empty}"
    );

    // Neither branch may author a rule of its own: AAP 0.8 enumerates one styling surface, and it is
    // live.js's overlay.
    for rendered in [populated.as_str(), empty.as_str()] {
        assert!(
            !rendered.contains("<style"),
            "the index page must author no style element of its own: {rendered}"
        );
    }
}

#[test]
fn every_deck_page_links_the_league_gothic_face_sheet() {
    // The vendored `dracula` theme — `b.md`'s front-matter theme — declares
    // `--r-heading-font: League Gothic, Impact, sans-serif` and imports no face for it, where beige,
    // league, moon and solarized import the sheet this build ships. Without a link the headings
    // render in a system fallback although the payload carries the face, so the page links it
    // itself (DR-25), page-relatively like every other payload file (`AAP` 0.1.1, 0.4.6).
    const FACE_SHEET: &str = "revealjs/dist/theme/fonts/league-gothic/league-gothic.css";
    let fixture = fixture_copy();
    let workspace = TempDir::new().expect("a temporary directory for the site");
    let site = workspace.path().join("site");

    build(fixture.path(), &site, false).expect("the build succeeds");

    // A root deck reaches the sheet at the site-relative path and a nested one at the same path
    // behind its own `../`, which is the only difference the page's depth may make.
    for (page_name, href) in [
        ("a.html", FACE_SHEET),
        ("b.html", FACE_SHEET),
        (
            "sub/c.html",
            "../revealjs/dist/theme/fonts/league-gothic/league-gothic.css",
        ),
    ] {
        let html = page(&site.join(page_name));
        assert!(
            html.contains(&format!("<link rel=\"stylesheet\" href=\"{href}\">")),
            "{page_name} must link the face sheet at {href}: {html}"
        );
        assert!(
            !html.contains("&#x2f;"),
            "{page_name} spells every composed path with plain `/` ({html})"
        );
    }

    // The link sits immediately after the theme stylesheet, so the reset, reveal and theme sequence
    // of `AAP` 0.9.3 is unchanged and the face sheet follows the theme that names the family.
    let root = page(&site.join("a.html"));
    assert_in_order(
        &root,
        &[
            "revealjs/dist/reset.css",
            "revealjs/dist/reveal.css",
            "revealjs/dist/theme/black.css",
            FACE_SHEET,
            "revealjs/plugin/highlight/monokai.css",
        ],
    );

    // The link resolves offline: the sheet is mirrored into the site, with every face it names.
    for artefact in [
        FACE_SHEET,
        "revealjs/dist/theme/fonts/league-gothic/league-gothic.woff",
        "revealjs/dist/theme/fonts/league-gothic/league-gothic.ttf",
        "revealjs/dist/theme/fonts/league-gothic/league-gothic.eot",
    ] {
        assert!(
            site.join(artefact).is_file(),
            "{artefact} must be in the built site, or the page's link is dead"
        );
    }
}

#[test]
fn math_deck_spells_the_katex_local_base_plainly_at_each_depth() {
    // The math plugin appends `/dist/katex.min.css`, `/dist/katex.min.js` and
    // `/dist/contrib/auto-render.min.js` to `katex.local` and asks the browser to load them, so the
    // value has to be the page-relative payload path spelled with plain `/`: an entity-encoded
    // separator would be a literal `&#x2f;` in the path the browser resolves, and a root-absolute
    // one would leave the site.
    let fixture = fixture_copy();
    write(
        &fixture.path().join(config::DEFAULT_CONFIG_FILE),
        "index:\n  title: Reference\nplugins:\n  - markdown\n  - highlight\n  - notes\n  - math\n",
    );
    let workspace = TempDir::new().expect("a temporary directory for the site");
    let site = workspace.path().join("site");

    build(fixture.path(), &site, false).expect("a math build succeeds");

    for (page_name, literal) in [
        ("a.html", "\"revealjs/katex\""),
        ("b.html", "\"revealjs/katex\""),
        ("sub/c.html", "\"../revealjs/katex\""),
    ] {
        let html = page(&site.join(page_name));
        assert!(
            html.contains(&format!("var mkslidesKatexLocal = {literal};")),
            "{page_name} must spell the payload path {literal} plainly: {html}"
        );
        assert!(
            !html.contains("&#x2f;"),
            "{page_name} carries no entity-encoded separator anywhere: {html}"
        );
        assert!(
            !html.contains("{%") && !html.contains("%}"),
            "{page_name} carries no template directive that failed to render: {html}"
        );
    }

    // The three requests the plugin derives from that base are files the build wrote, for both the
    // root deck and the one whose `../` has to resolve back to the same payload.
    for artefact in [
        "revealjs/katex/dist/katex.min.css",
        "revealjs/katex/dist/katex.min.js",
        "revealjs/katex/dist/contrib/auto-render.min.js",
    ] {
        assert!(
            site.join(artefact).is_file(),
            "{artefact} is what the page's katex.local resolves the plugin to"
        );
    }
}

#[test]
fn an_author_katex_extensions_list_is_dropped_in_the_page_and_reported() {
    // The payload carries no KaTeX extension module, and reveal.js 5.2.1's math plugin turns
    // `extensions: ["mhchem"]` into a request for `<local>/dist/contrib/mhchem.min.js` that the site
    // cannot serve; the plugin awaits that queue with no `.catch`, so the deck would render with no
    // math at all and say nothing. The page therefore drops the property from the merged options
    // before the plugin reads them, and reports it once.
    let fixture = fixture_copy();
    write(
        &fixture.path().join(config::DEFAULT_CONFIG_FILE),
        r#"index:
  title: Reference
plugins:
  - markdown
  - highlight
  - notes
  - math
revealjs:
  katex:
    extensions:
      - mhchem
    delimiters:
      - left: "$$"
        right: "$$"
        display: true
"#,
    );
    let workspace = TempDir::new().expect("a temporary directory for the site");
    let site = workspace.path().join("site");

    let outcome = build(fixture.path(), &site, false).expect("the build still succeeds");
    assert_eq!(outcome.deck_count, FIXTURE_DECKS.len());

    let deck = page(&site.join("a.html"));

    // 1. The author's map reaches the page as the config merge wrote it, `extensions` and all: the
    //    drop happens in the page's own script, not in the build.
    assert!(
        deck.contains("\"extensions\":[\"mhchem\"]"),
        "the author's katex map must reach the page: {deck}"
    );
    assert!(
        deck.contains("\"delimiters\""),
        "the rest of the author's katex options must reach the page too: {deck}"
    );

    // 2. Between the merge and the initialize call the page drops the property and warns once, so
    //    the plugin never queues the module this payload lacks.
    assert_in_order(
        &deck,
        &[
            "Object.assign({ local: mkslidesKatexLocal }, mkslidesAuthorKatex)",
            "hasOwnProperty.call(mkslidesKatex, \"extensions\")",
            "delete mkslidesKatex.extensions",
            "console.warn(",
            "Reveal.initialize(",
        ],
    );
    assert!(
        deck.contains("katex.extensions"),
        "the warning names the option it dropped: {deck}"
    );
    assert!(
        deck.contains("typeof console !== \"undefined\""),
        "the warning is guarded for an environment without a console: {deck}"
    );
    assert!(
        !deck.contains("mhchem.min.js"),
        "the page never names the extension module the payload does not carry: {deck}"
    );
}
