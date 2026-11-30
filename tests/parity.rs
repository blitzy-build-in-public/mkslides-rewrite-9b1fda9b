//! Layer 3 of the acceptance suite: SC-7 and FR-14's second clause — parity with upstream.
//!
//! This is the executable form of the deviation ledger's other half. `COMPATIBILITY.md` states every
//! deliberate difference from upstream `mkslides`; this test builds the same reference fixture with
//! both tools and proves that the differences the ledger does *not* list are absent. It runs
//! `tests/parity/generate_upstream.sh`, which installs into `target/parity/venv` the wheel whose sha256
//! `tests/parity/UPSTREAM_SHA256` records for the version pinned in `tests/parity/UPSTREAM_VERSION`,
//! builds upstream into `target/parity/upstream`, builds `tests/fixtures/reference/` with this binary
//! into a temporary directory, and compares exactly the three things AAP 0.5.5 says must match:
//!
//! 1. the set of deck `.html` paths each build produced;
//! 2. per deck, the Markdown embedded in `<textarea data-template>`, compared after normalising
//!    line endings and trailing whitespace, with the blank lines each page wraps it in removed at
//!    extraction rather than by the comparison (`AAP` 0.5.5);
//! 3. per deck, the theme and highlight-theme names, compared as file stems.
//!
//! Everything else is explicitly **not** compared, because it belongs to a recorded deviation or to
//! the browser rather than to the generator: the HTML is not compared byte for byte (the two
//! templates are different documents), the index page's contents and link set are not compared
//! (DR-14, DR-16), the asset directory names are not compared (`revealjs/` here against
//! `mkslides-assets/` upstream — DR-13), and neither is anything reveal.js renders, because the
//! Markdown is parsed in the browser by design (A3). Widening these comparisons would make the test
//! fail on differences the ledger already declares intentional; narrowing them would let a real
//! regression through.
//!
//! # Why it is ignored, and why it never skips
//!
//! The suite needs things `cargo test --all` must not depend on: CPython 3.13 or newer (upstream
//! 2.0.24's own `requires-python`), network access for the wheel download and the install, and a
//! build of the Python tool. Left out of a default `cargo test` run for that reason, and run
//! explicitly:
//!
//! ```text
//! PARITY_PYTHON="$(command -v python3)" xvfb-run -a cargo test --test parity -- --ignored
//! ```
//!
//! It fails — loudly, naming what is missing — rather than passing quietly when any of that is
//! absent. A pinned release `tests/parity/UPSTREAM_SHA256` records no digest for is one of those
//! failures: its wheel cannot be verified, so it is not installed at all, and the run stops there
//! instead of comparing against a wheel nothing in the repository vouches for. A parity suite that
//! skips itself reports agreement it never checked.
//!
//! The run writes only under `target/parity/` (through the harness) and into a
//! [`tempfile::TempDir`], so a checkout's tracked files are untouched by it.

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;
use walkdir::WalkDir;

/// The committed reference fixture both builds are made from (`AAP` 0.12.5).
const FIXTURE: &str = "tests/fixtures/reference";

/// The harness that installs and builds upstream (`AAP` 0.5.5, 0.12.7).
const HARNESS: &str = "tests/parity/generate_upstream.sh";

/// The single source of truth for the upstream version (`AAP` 0.5.1).
const VERSION_PIN: &str = "tests/parity/UPSTREAM_VERSION";

/// The directory the harness owns, relative to the repository root.
const PARITY_DIR: &str = "target/parity";

/// The interpreter `PARITY_PYTHON` names when it is set, and `python3` from `PATH` otherwise.
const DEFAULT_INTERPRETER: &str = "python3";

/// Major version upstream 2.0.24 requires.
const REQUIRED_MAJOR: u32 = 3;

/// Minor version upstream 2.0.24 requires.
const REQUIRED_MINOR: u32 = 13;

/// The longest character reference [`decode_entities`] will look past a `&` for (`&#x10FFFF;`).
const MAX_ENTITY_LEN: usize = 10;

/// SC-7 / FR-14: this product's build of the reference fixture agrees with upstream `mkslides`.
///
/// One test rather than several, because the three comparisons describe one property — "the two
/// tools render the same decks" — and a partial pass would be reported as agreement while one of the
/// three assertions never ran. Each assertion names the deck it concerns, and the upstream version
/// appears in every failure message, so a divergence is attributable to a build rather than to a
/// machine.
#[test]
// Layer 3 of `AAP` 0.12.3: needs CPython 3.13+, network access for `pip install`, and a build of the
// Python tool. `cargo test --all` must never depend on any of that, so the case is opt-in — and it
// fails rather than skips when the environment is missing, so an unrun comparison is never mistaken
// for a passing one.
#[ignore]
fn sc7_parity_reference_fixture() {
    let version = pinned_upstream_version();
    let interpreter = parity_interpreter();
    let reported = require_cpython(&interpreter);
    eprintln!(
        "parity: comparing this build against upstream mkslides {version} (CPython {reported})"
    );

    let upstream_site = build_upstream(&interpreter, &version);
    let (_workspace, rust_site) = build_rust_site(&version);

    // 1. The same decks, at the same site-relative paths. Upstream ships reveal.js's own
    //    `demo.html` and `index.html` inside its asset directory, so a page counts as a deck only
    //    when it embeds Markdown (`deck_pages`); the site-root index page is not a deck either.
    let upstream_decks = deck_pages(&upstream_site);
    let rust_decks = deck_pages(&rust_site);
    assert!(
        !rust_decks.is_empty(),
        "this build produced no deck pages from {FIXTURE}; the comparison would be vacuous"
    );
    assert_eq!(
        rust_decks,
        upstream_decks,
        "the deck page sets differ from upstream mkslides {version}: only in this build: {:?}; \
         only upstream: {:?}",
        rust_decks.difference(&upstream_decks).collect::<Vec<_>>(),
        upstream_decks.difference(&rust_decks).collect::<Vec<_>>()
    );

    // 2 and 3. Per deck: the embedded Markdown, then the two stylesheet names.
    for deck in &rust_decks {
        let ours = read_text(&page_path(&rust_site, deck));
        let theirs = read_text(&page_path(&upstream_site, deck));

        assert_eq!(
            embedded_markdown(&ours, deck, Frame::ThisBuild),
            embedded_markdown(&theirs, deck, Frame::Upstream),
            "the Markdown embedded in deck '{deck}' differs from upstream mkslides {version}"
        );
        assert_eq!(
            theme_stem(deck, &ours),
            theme_stem(deck, &theirs),
            "deck '{deck}' links a different reveal.js theme than upstream mkslides {version}"
        );
        assert_eq!(
            highlight_stem(deck, &ours),
            highlight_stem(deck, &theirs),
            "deck '{deck}' links a different highlight theme than upstream mkslides {version}"
        );
    }

    eprintln!(
        "parity: {} deck(s) agree with upstream mkslides {version}: {:?}",
        rust_decks.len(),
        rust_decks.iter().collect::<Vec<_>>()
    );
}

/// The upstream version the comparison is made against, from `tests/parity/UPSTREAM_VERSION`.
///
/// The pin is read from the file rather than repeated here so the harness and this test cannot
/// disagree about which release is being compared (`AAP` 0.5.1). Only the first whitespace-delimited
/// token is used, which tolerates a trailing newline or a CRLF checkout.
fn pinned_upstream_version() -> String {
    let path = repo_root().join(VERSION_PIN);
    let raw = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    let version = raw.split_whitespace().next().unwrap_or_default().to_owned();
    assert!(!version.is_empty(), "{} holds no version", path.display());
    version
}

/// The interpreter the preflight and the harness use: `PARITY_PYTHON`, else `python3`.
///
/// An empty `PARITY_PYTHON` means "unset", matching the harness's own `${PARITY_PYTHON:-python3}`,
/// so a CI job that exports the variable empty still gets the default rather than a nameless
/// command.
fn parity_interpreter() -> String {
    match env::var("PARITY_PYTHON") {
        Ok(value) if !value.trim().is_empty() => value,
        _ => DEFAULT_INTERPRETER.to_owned(),
    }
}

/// Fails the test unless `interpreter` is CPython 3.13 or newer, and returns the version it reported.
///
/// The gate is upstream 2.0.24's declared `requires-python`, so there is no fallback and no skip: a
/// missing interpreter and an old one are both failures, with the same message family (AAP 0.5.5,
/// 0.12.3). The reported version is the interpreter's own, so a mismatch is attributable to the
/// machine rather than to the pin.
fn require_cpython(interpreter: &str) -> String {
    let version = Command::new(interpreter)
        .arg("-c")
        .arg("import sys;print('%d.%d' % sys.version_info[:2])")
        .output()
        .map_err(|error| format!("no interpreter at '{interpreter}' ({error})"))
        .and_then(|output| {
            if output.status.success() {
                Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
            } else {
                Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
            }
        })
        .unwrap_or_else(|detail| {
            panic!("parity requires CPython 3.13 or newer; found {detail}");
        });

    assert!(
        at_least_required(&version),
        "parity requires CPython 3.13 or newer; found {version}"
    );
    version
}

/// Whether a `major.minor` string names CPython 3.13 or newer.
///
/// A string that does not parse is not that version: an interpreter which answers oddly must not be
/// mistaken for a new enough one.
fn at_least_required(version: &str) -> bool {
    let mut parts = version.split('.');
    let major = parts.next().and_then(|part| part.trim().parse().ok());
    let minor = parts.next().and_then(|part| part.trim().parse().ok());
    match (major, minor) {
        (Some(major), Some(minor)) => (major, minor) >= (REQUIRED_MAJOR, REQUIRED_MINOR),
        _ => false,
    }
}

/// Runs the harness and returns the upstream site directory it built.
///
/// The harness is invoked by absolute path with the repository root as its working directory and the
/// interpreter passed through `PARITY_PYTHON`, which is the one variable it reads. A non-zero exit is
/// a test failure quoting the harness's own `stderr`, and a missing output directory is a harness
/// failure too — never a skipped case, because a comparison that silently has nothing to compare
/// reports agreement it never checked.
fn build_upstream(interpreter: &str, version: &str) -> PathBuf {
    let root = repo_root();
    let harness = root.join(HARNESS);
    assert!(
        harness.is_file(),
        "the parity harness is missing at {}",
        harness.display()
    );

    let output = Command::new(&harness)
        .current_dir(&root)
        .env("PARITY_PYTHON", interpreter)
        .output()
        .unwrap_or_else(|error| {
            panic!(
                "cannot run the parity harness {}: {error}",
                harness.display()
            )
        });
    assert!(
        output.status.success(),
        "the parity harness failed (exit {:?}) while building upstream mkslides {version}:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );

    let parity_dir = root.join(PARITY_DIR);
    let upstream = parity_dir.join("upstream");
    let input = parity_dir.join("input");
    assert!(
        upstream.is_dir(),
        "the harness reported success but {} does not exist",
        upstream.display()
    );
    assert!(
        input.is_dir(),
        "the harness reported success but {} does not exist",
        input.display()
    );
    upstream
}

/// Builds the reference fixture with this binary and returns the temporary workspace with the site.
///
/// The input is copied out of the repository, so nothing is written into the checkout, and the site
/// dir is created beside the copy rather than inside it, so discovery has nothing of the build's own
/// to skip. The input comes from `tests/fixtures/reference/` and never from the harness's
/// `target/parity/input`, which holds upstream's translated schema (DR-7): this product's contract
/// is the flat front matter.
///
/// The binary is run through `assert_cmd`, which `AAP` 0.7.2 names the harness for the compiled
/// binary in this suite, with the upstream version attached to the assertion so a failing build is
/// attributable to the comparison it was made for. The harness script and the interpreter stay on
/// `std::process::Command` ([`build_upstream`], [`require_cpython`]): neither is the binary under
/// test, so there is no invocation of it to assert on.
fn build_rust_site(version: &str) -> (TempDir, PathBuf) {
    let workspace = TempDir::new().expect("a temporary workspace for the reference build");
    let input = workspace.path().join("input");
    copy_tree(&repo_root().join(FIXTURE), &input);
    let site = workspace.path().join("site");

    assert_cmd::Command::new(env!("CARGO_BIN_EXE_mkslides"))
        .current_dir(&input)
        .arg("build")
        .arg("--site-dir")
        .arg(&site)
        .assert()
        .append_context("upstream", format!("mkslides {version}"))
        .success();
    assert!(
        site.is_dir(),
        "the reference build reported success but {} does not exist",
        site.display()
    );
    (workspace, site)
}

/// The site-relative paths of every deck page under `root`, in byte order.
///
/// A page is a deck when it embeds Markdown the way FR-6 requires — a `<textarea data-template>`
/// inside a `<section data-markdown>` — which is the only rule that holds on both sides. Neither
/// directory shape can be used instead: upstream ships reveal.js's own `demo.html` and `index.html`
/// inside its asset directory (and those contain no deck), while this build's asset tree holds no
/// HTML at all. The site-root `index.html` is the listing page, not a deck, and is excluded before
/// the marker is looked for.
fn deck_pages(root: &Path) -> BTreeSet<String> {
    let mut pages = BTreeSet::new();
    for entry in WalkDir::new(root).follow_links(false) {
        let entry = entry.unwrap_or_else(|error| panic!("cannot walk {}: {error}", root.display()));
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        if !has_extension(path, "html") {
            continue;
        }
        let relative = site_relative(root, path);
        if relative == "index.html" {
            continue;
        }
        if embeds_markdown(&read_text(path)) {
            pages.insert(relative);
        }
    }
    pages
}

/// Whether `html` carries the deck marker of FR-6, compared case-insensitively.
fn embeds_markdown(html: &str) -> bool {
    find(&html.to_ascii_lowercase(), "<textarea data-template", 0).is_some()
}

/// How a deck page wraps the Markdown it embeds, and therefore what extraction has to remove.
///
/// The comparison `AAP` 0.5.5 fixes is of the deck's Markdown, normalised for line endings and
/// trailing whitespace. Neither page holds that Markdown untouched, so taking off the boundary
/// whitespace each page adds is the extraction's job, and what that whitespace is depends on which
/// tool wrote the page:
///
/// * [`Frame::ThisBuild`] — `templates/slide.html.j2` writes
///   `<textarea data-template>{{ markdown }}</textarea>` with `markdown` passed as a safe string
///   (FR-6), so the template contributes nothing around the body. What the body does carry besides
///   the deck's Markdown is the deck file's own framing: the blank line that may follow the closing
///   front-matter delimiter, and the line break that terminates the file.
/// * [`Frame::Upstream`] — the packaged `slideshow.html.jinja` writes a line break after the opening
///   tag and an indented `</textarea>` line after the body, around a body its own front-matter
///   parser has already stripped at both ends, so its extracted text holds exactly one blank first
///   line and one whitespace-only last line that are the page's.
///
/// Exactly one line goes at each end, never more, and only when it is blank once trailing
/// whitespace is removed. A blank line the deck keeps beyond the one a page accounts for therefore
/// still compares unequal, which is what keeps the comparison within `AAP` 0.5.5.
#[derive(Clone, Copy)]
enum Frame {
    /// A deck page this build wrote, from `templates/slide.html.j2`.
    ThisBuild,
    /// A deck page upstream `mkslides` wrote, from its packaged `slideshow.html.jinja`.
    Upstream,
}

/// Extracts the Markdown a deck page embeds in its `<textarea data-template>`, unframed and
/// normalised for comparison.
///
/// The scan is hand-written because the dependency list excludes both an HTML parser and a `regex`
/// crate: it locates `<section data-markdown`, then the `<textarea data-template>` that follows it,
/// then the tag's closing `>`, and takes everything up to the next `</textarea`, all matching
/// case-insensitively. Searching is done on an ASCII-lowercased copy of the page, which is the same
/// length as the original because it only folds `A`–`Z`, so an index found there is valid in the
/// original.
///
/// The extracted text then passes through [`unframe`], which takes off the boundary blank lines
/// `frame` attributes to the page, then [`decode_entities`], then [`normalise`] — nothing wider
/// than the normalisation `AAP` 0.5.5 states.
///
/// An empty body is a failure rather than an equality: a scanner that matched nothing would
/// otherwise compare two empty strings and report agreement.
fn embedded_markdown(html: &str, page: &str, frame: Frame) -> String {
    let lowered = html.to_ascii_lowercase();
    let section = find(&lowered, "<section data-markdown", 0).unwrap_or_else(|| {
        panic!("deck '{page}' has no <section data-markdown> to take Markdown from")
    });
    let textarea = find(&lowered, "<textarea data-template", section).unwrap_or_else(|| {
        panic!("deck '{page}' has no <textarea data-template> inside its Markdown section")
    });
    let body_start = find(&lowered, ">", textarea)
        .map(|end_of_tag| end_of_tag + 1)
        .unwrap_or_else(|| panic!("the <textarea data-template> of deck '{page}' is never closed"));
    let body_end = find(&lowered, "</textarea", body_start).unwrap_or_else(|| {
        panic!("the <textarea data-template> of deck '{page}' has no closing </textarea>")
    });

    let unframed = unframe(&html[body_start..body_end], page, frame);
    let body = normalise(&decode_entities(&unframed));
    assert!(
        !body.is_empty(),
        "deck '{page}' embeds an empty Markdown body, so nothing was compared"
    );
    body
}

/// Takes off the boundary blank lines `frame` attributes to the page or to the deck file.
///
/// One line goes at each end, and only when it is blank — empty once trailing whitespace is
/// removed — so nothing the author wrote inside the Markdown is touched. Under
/// [`Frame::Upstream`] both of them must be there: if either is missing, upstream's template no
/// longer writes the framing this rule assumes, and the test fails naming the deck instead of
/// comparing two bodies extracted under a stale assumption.
fn unframe(body: &str, page: &str, frame: Frame) -> String {
    let lines: Vec<&str> = body.split('\n').collect();
    let leading = lines.len() > 1 && lines.first().is_some_and(|line| line.trim_end().is_empty());
    let start = usize::from(leading);
    let trailing =
        lines.len() - start > 1 && lines.last().is_some_and(|line| line.trim_end().is_empty());
    let end = lines.len() - usize::from(trailing);

    if matches!(frame, Frame::Upstream) {
        assert!(
            leading && trailing,
            "deck '{page}' was written by upstream mkslides, whose template is expected to put a \
             blank first line and a whitespace-only last line around the Markdown; it no longer \
             does, so the framing this comparison removes has changed and the two bodies cannot be \
             compared"
        );
    }
    lines[start..end].join("\n")
}

/// Normalises an extracted body for comparison: line endings and trailing whitespace, nothing else.
///
/// Trailing whitespace is stripped from every line, which is also what turns a CRLF line ending
/// into LF: the `\r` is the line's trailing whitespace. Upstream may be checked out on Windows, so
/// the comparison must never see a line-ending difference (`AAP` 0.5.5). Nothing is added or
/// dropped at either end here — the blank lines the two pages wrap the Markdown in were removed by
/// [`unframe`] at extraction — so a deck that gained or lost a blank line inside its Markdown, or a
/// second one at either end, still compares unequal.
fn normalise(body: &str) -> String {
    body.split('\n')
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Restores the character references a page may carry, so the comparison sees the author's text.
///
/// This exists for one reason: this product neutralises a `</textarea>` sequence in the body by
/// rewriting its `<` as `&lt;` (`escape_textarea`, FR-6), while upstream emits the sequence
/// unescaped. Without decoding, the same Markdown would compare unequal on that one sequence. The
/// two quote references are decoded for the same kind of reason: a template that HTML-escapes a
/// value emits `&quot;` or `&#39;` where the author typed a quote.
///
/// The scan is a single left-to-right pass, so an escaped reference such as `&amp;lt;` — an author
/// who typed `&lt;` literally — decodes to `&lt;` and is not decoded a second time into `<`. That is
/// why the pass cannot be a sequence of string replacements, where the order of `&amp;` against the
/// others would change the result.
fn decode_entities(text: &str) -> String {
    let mut decoded = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(ampersand) = rest.find('&') {
        decoded.push_str(&rest[..ampersand]);
        let candidate = &rest[ampersand..];
        match entity_at(candidate) {
            Some((replacement, consumed)) => {
                decoded.push(replacement);
                rest = &candidate[consumed..];
            }
            None => {
                decoded.push('&');
                rest = &candidate[1..];
            }
        }
    }
    decoded.push_str(rest);
    decoded
}

/// The character reference at the start of `text` (which begins with `&`), and its byte length.
///
/// Only the named references the two templates can emit are recognised — `lt`, `gt`, `amp`, `quot`,
/// `apos` — plus a numeric reference in decimal or hexadecimal form. Anything else is left as the
/// author typed it, which is what keeps a stray `&` in a deck from being rewritten.
fn entity_at(text: &str) -> Option<(char, usize)> {
    let terminator = text.find(';')?;
    if terminator > MAX_ENTITY_LEN {
        return None;
    }
    let name = &text[1..terminator];
    let replacement = match name {
        "lt" => Some('<'),
        "gt" => Some('>'),
        "amp" => Some('&'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => numeric_reference(name),
    }?;
    Some((replacement, terminator + 1))
}

/// The character a numeric reference such as `#39` or `#x27` names.
fn numeric_reference(name: &str) -> Option<char> {
    let digits = name.strip_prefix('#')?;
    let code = match digits
        .strip_prefix('x')
        .or_else(|| digits.strip_prefix('X'))
    {
        Some(hexadecimal) => u32::from_str_radix(hexadecimal, 16).ok()?,
        None => digits.parse::<u32>().ok()?,
    };
    char::from_u32(code)
}

/// The reveal.js theme name a deck page links, as a file stem.
///
/// The path is not compared, only the name: this build writes `revealjs/dist/theme/<name>.css` and
/// upstream writes `mkslides-assets/reveal-js/dist/theme/<name>.css`, which is DR-13's difference.
/// Exactly one such stylesheet must be linked, so a page that lost its theme link fails here rather
/// than comparing absent against absent. A sheet under `theme/fonts/` is not a theme: this build
/// links the vendored League Gothic face declaration beside the theme (DR-25), and counting it as a
/// second theme would fail the comparison on a page that carries exactly one.
fn theme_stem(page: &str, html: &str) -> String {
    let found: Vec<String> = hrefs(html)
        .into_iter()
        .filter(|href| {
            let lowered = href.to_ascii_lowercase();
            is_stylesheet(href) && lowered.contains("/theme/") && !lowered.contains("/theme/fonts/")
        })
        .map(|href| stem(&href))
        .collect();
    exactly_one(page, "reveal.js theme", found)
}

/// The highlight.js theme name a deck page links, as a file stem.
///
/// Upstream's highlight themes live in a flat `highlight-js-themes/` directory while this build keeps
/// them at `plugin/highlight/` (DR-13), so the filter matches on the word rather than on either
/// layout, and only the basename is compared.
fn highlight_stem(page: &str, html: &str) -> String {
    let found: Vec<String> = hrefs(html)
        .into_iter()
        .filter(|href| {
            let lowered = href.to_ascii_lowercase();
            is_stylesheet(href) && lowered.contains("highlight") && !lowered.contains("/theme/")
        })
        .map(|href| stem(&href))
        .collect();
    exactly_one(page, "highlight theme", found)
}

/// The single stem a filter selected, or a failure naming the page and the stylesheet kind.
fn exactly_one(page: &str, kind: &str, mut found: Vec<String>) -> String {
    assert_eq!(
        found.len(),
        1,
        "deck '{page}' must link exactly one {kind} stylesheet, found {found:?}"
    );
    found.pop().unwrap_or_default()
}

/// The `href` values a page carries, in document order.
///
/// Single and double quotes are both accepted, because the two templates make different choices
/// about quoting; an `href` that is not quoted at all is not something either emits, so it is
/// skipped rather than guessed at.
fn hrefs(html: &str) -> Vec<String> {
    let lowered = html.to_ascii_lowercase();
    let mut values = Vec::new();
    let mut from = 0;
    while let Some(attribute) = find(&lowered, "href=", from) {
        let mut value_start = attribute + "href=".len();
        while lowered
            .as_bytes()
            .get(value_start)
            .is_some_and(u8::is_ascii_whitespace)
        {
            value_start += 1;
        }
        let quote = match lowered.as_bytes().get(value_start) {
            Some(b'"') => "\"",
            Some(b'\'') => "'",
            _ => {
                from = value_start;
                continue;
            }
        };
        let content_start = value_start + quote.len();
        match find(&lowered, quote, content_start) {
            Some(content_end) => {
                values.push(html[content_start..content_end].to_owned());
                from = content_end + quote.len();
            }
            None => from = content_start,
        }
    }
    values
}

/// Whether an href names a stylesheet, judged by its extension alone.
fn is_stylesheet(href: &str) -> bool {
    href.to_ascii_lowercase().ends_with(".css")
}

/// The file stem of an href — its last path segment, without the `.css` suffix.
fn stem(href: &str) -> String {
    let file = href.rsplit('/').next().unwrap_or(href);
    match file.strip_suffix(".css") {
        Some(stem) => stem.to_owned(),
        None => file.to_owned(),
    }
}

/// The first byte offset of `needle` in `haystack` at or after `from`.
fn find(haystack: &str, needle: &str, from: usize) -> Option<usize> {
    if from >= haystack.len() {
        return None;
    }
    haystack[from..].find(needle).map(|offset| offset + from)
}

/// The site-root-relative, slash-separated path of `path` under `root`.
fn site_relative(root: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or_else(|error| {
        panic!(
            "{} is not inside the site root {}: {error}",
            path.display(),
            root.display()
        )
    });
    relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// The filesystem path of a site-relative, slash-separated page path.
///
/// Rebuilt segment by segment rather than by a string join, so the path is right on a platform whose
/// separator is not `/`.
fn page_path(root: &Path, page: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    for segment in page.split('/') {
        path.push(segment);
    }
    path
}

/// Whether the file name of `path` ends in `extension`, compared case-insensitively.
fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension()
        .is_some_and(|actual| actual.to_string_lossy().eq_ignore_ascii_case(extension))
}

/// A file's contents as text, with any invalid sequence replaced rather than fatal.
fn read_text(path: &Path) -> String {
    let bytes =
        fs::read(path).unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The repository root the fixture, the harness and the pin are resolved against.
fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Copies `from` into `to` recursively, binary files included.
///
/// `img/pic.png` is a real PNG and the asset copy is under test on both sides, so a text-only copy
/// would quietly change the input both builds are compared on.
fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to)
        .unwrap_or_else(|error| panic!("cannot create {}: {error}", to.display()));
    let entries = fs::read_dir(from)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", from.display()));
    for entry in entries {
        let entry = entry.unwrap_or_else(|error| panic!("cannot read {}: {error}", from.display()));
        let source = entry.path();
        let destination = to.join(entry.file_name());
        let file_type = entry
            .file_type()
            .unwrap_or_else(|error| panic!("cannot stat {}: {error}", source.display()));
        if file_type.is_dir() {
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
