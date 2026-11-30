//! Layer 1 of the acceptance suite: SC-1 and SC-2 through the compiled binary (`AAP` 0.12.1).
//!
//! This is the executable form of the primary criterion. The binary is driven through `assert_cmd`
//! and `predicates`, the Layer-1 harness `AAP` 0.12.3 names for this file, the same way
//! `tests/cli.rs` drives it. This file copies the committed reference fixture
//! (`tests/fixtures/reference/`, fixed by `AAP` 0.12.5) into a [`TempDir`], runs the compiled
//! `mkslides` binary over it, and asserts the site's structure from the outside: one page per deck
//! at the path `AAP` 0.4.6 fixes, the index listing them in discovery order, the front-matter theme
//! reaching its page, the copied image resolving from the page that references it, and the Markdown
//! arriving inside `<textarea data-template>` at column zero. It then breaks one image reference and
//! asserts the `--strict` / lenient split of `SC-2`: a warning with exit `0`, or the escalated error
//! naming the broken reference with exit `1`.
//!
//! Three rules hold throughout, and each is why a helper below exists:
//!
//! * **Nothing is written into the repository.** Every case works inside a [`TempDir`] holding a
//!   binary-safe copy of the fixture, so the committed `img/pic.png` is copied rather than re-encoded
//!   and repeated runs leave `git status` untouched.
//! * **Links are compared drawn from the page as written.** The renderer hands every path it
//!   composed to the template as a safe string, so a generated page carries `{{ s.url }}` and
//!   `{{ plugin.script }}` spelled with plain `/`, exactly as the payload was written at.
//!   [`hrefs_and_srcs`] extracts the raw value and [`unescape_html`] decodes the author text a
//!   value may still carry, so an assertion names the path the site actually uses and never depends
//!   on the platform's path separator.
//! * **Attribute scanning is hand-written.** The dependency list is exhaustive and holds no `regex`
//!   or HTML-parser crate, so [`hrefs_and_srcs`] and [`markdown_targets`] are small byte scanners
//!   over the page text.
//!
//! What this file deliberately does not assert: byte-identical HTML, attribute order, whitespace or
//! line endings. `SC-7` owns Markdown equivalence and `AAP` 0.11.2 keeps rendered output out of
//! scope.

use std::ffi::OsStr;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output};

use assert_cmd::prelude::*;
use mkslides::preview::protocol::{handle, resolve, Resolution};
use predicates::prelude::*;
use tempfile::TempDir;
use walkdir::WalkDir;
use wry::http::{Request, StatusCode};

/// The committed reference fixture every case is built from (`AAP` 0.12.5).
const FIXTURE: &str = "tests/fixtures/reference";

/// The three deck sources of the fixture, in discovery order — byte order of the relative path
/// (`NFR-7`).
const FIXTURE_DECKS: [&str; 3] = ["a.md", "b.md", "sub/c.md"];

/// The pages those decks become, in the same order (`AAP` 0.4.6).
const FIXTURE_PAGES: [&str; 3] = ["a.html", "b.html", "sub/c.html"];

/// The one local asset the fixture references, relative to the input root.
const IMAGE: &str = "img/pic.png";

/// The default site dir `mkslides build` writes, relative to the working directory (`AAP` 0.4.1).
const SITE_DIR: &str = "site";

/// The site-relative directory the embedded reveal.js payload is written to (`FR-7`, `AAP` 0.4.6).
///
/// Pages under it are vendored assets rather than generated documents, which is how
/// [`generated_pages`] tells the two apart.
const PAYLOAD_DIR: &str = "revealjs";

/// The Markdown image reference the fixture's decks carry, as its `SC-1` assertion names it.
const IMAGE_REFERENCE: &str = "pic.png";

/// A copy of the reference fixture, at the root of a [`TempDir`] of its own.
///
/// The copy is binary-safe: `img/pic.png` is a real PNG and the asset-copy step is under test, so a
/// text-only copy would corrupt it and the byte comparison in [`sc1_reference_build`] would pass on
/// garbage.
fn fixture_copy() -> TempDir {
    let workspace = TempDir::new().expect("a temporary directory to hold the fixture copy");
    copy_tree(&fixture_root(), workspace.path());
    workspace
}

/// The committed fixture's own path in the repository.
fn fixture_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE)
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

/// The command that runs the compiled binary under test.
fn mkslides() -> Command {
    Command::new(env!("CARGO_BIN_EXE_mkslides"))
}

/// The `mkslides build` invocation for `workspace`: the default `PATH`, site dir and config file.
///
/// The arguments are deliberately absent: the defaults are part of the contract (`AAP` 0.4.1), so
/// the reference build proves them rather than sidestepping them. The site therefore lands in
/// `workspace/site`, and the fixture's `mkslides.yml` is picked up from the working directory
/// (`PF-4`), which is what `SC-1`'s `index.title` assertion depends on.
///
/// Returned unrun, so every case spawns it through `assert_cmd` (`AAP` 0.12.3): the assertion owns
/// the run, and a failed one prints the exit status and both streams it saw.
fn build_in(workspace: &Path, extra: &[&str]) -> Command {
    let mut command = mkslides();
    command.current_dir(workspace).arg("build").args(extra);
    command
}

/// Reads a file as UTF-8 text.
fn read(path: &Path) -> String {
    fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()))
}

/// Everything a failing assertion about a run should show at once: its status and both streams.
fn output_summary(output: &Output) -> String {
    format!(
        "status: {}\nstdout: {:?}\nstderr: {:?}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// The values of every `href=` and `src=` attribute in `html`, in document order, still escaped.
///
/// Hand-written because no HTML or `regex` crate is available (`AAP` 0.7.1): the scanner looks for
/// the two attribute names at a word boundary, skips optional whitespace and `=`, and reads the
/// value up to its own quote — double or single, whichever opened it. An attribute whose name
/// merely ends in one of the two (`data-src`, `xlink:href`) is not reported, and a name that is not
/// followed by `=` is skipped rather than treated as a value.
fn hrefs_and_srcs(html: &str) -> Vec<String> {
    let bytes = html.as_bytes();
    let mut values = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let name_len = if attribute_name_at(bytes, index, b"href") {
            4
        } else if attribute_name_at(bytes, index, b"src") {
            3
        } else {
            index += 1;
            continue;
        };

        let mut cursor = index + name_len;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor == bytes.len() || bytes[cursor] != b'=' {
            index += name_len;
            continue;
        }
        cursor += 1;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor == bytes.len() {
            break;
        }
        let quote = bytes[cursor];
        if quote != b'"' && quote != b'\'' {
            index += name_len;
            continue;
        }
        let start = cursor + 1;
        let end = bytes[start..]
            .iter()
            .position(|byte| *byte == quote)
            .map_or(bytes.len(), |offset| start + offset);
        values.push(String::from_utf8_lossy(&bytes[start..end]).into_owned());
        index = end;
    }
    values
}

/// Whether `name` sits at `index` as a whole attribute name, ASCII case-insensitively.
fn attribute_name_at(bytes: &[u8], index: usize, name: &[u8]) -> bool {
    if index + name.len() > bytes.len()
        || !bytes[index..index + name.len()].eq_ignore_ascii_case(name)
    {
        return false;
    }
    match index.checked_sub(1).map(|before| bytes[before]) {
        None => true,
        Some(byte) => {
            !(byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_' || byte == b':')
        }
    }
}

/// Decodes the HTML character references a page may carry inside an attribute value.
///
/// An HTML parser decodes these before the browser follows a URL, so an extracted link must be
/// decoded before it is compared or stat'ed. The named references the renderer emits and numeric
/// references of both bases are handled; anything else is left as written rather than dropped.
fn unescape_html(value: &str) -> String {
    let mut decoded = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(position) = rest.find('&') {
        decoded.push_str(&rest[..position]);
        let candidate = &rest[position..];
        match candidate.find(';') {
            Some(end) if end <= 10 && end > 1 => {
                let entity = &candidate[1..end];
                match character_reference(entity) {
                    Some(character) => {
                        decoded.push(character);
                        rest = &candidate[end + 1..];
                    }
                    None => {
                        decoded.push('&');
                        rest = &candidate[1..];
                    }
                }
            }
            _ => {
                decoded.push('&');
                rest = &candidate[1..];
            }
        }
    }
    decoded.push_str(rest);
    decoded
}

/// The character a named or numeric HTML character reference stands for.
fn character_reference(entity: &str) -> Option<char> {
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "sol" | "frasl" => Some('/'),
        _ => {
            let number = entity.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hexadecimal) => u32::from_str_radix(hexadecimal, 16).ok()?,
                None => number.parse::<u32>().ok()?,
            };
            char::from_u32(code)
        }
    }
}

/// The targets of every Markdown link and image in `markdown`, in document order.
///
/// The deck body reaches the page as text inside `<textarea data-template>`, so a reference an
/// author wrote as `![alt](img/pic.png)` or `[text](../img/pic.png)` is only visible to a reader of
/// that text. This scanner finds each `](` and reads to its balanced `)`, so a target may itself
/// contain parentheses.
fn markdown_targets(markdown: &str) -> Vec<String> {
    let bytes = markdown.as_bytes();
    let mut targets = Vec::new();
    let mut index = 0;
    while index + 1 < bytes.len() {
        if bytes[index] != b']' || bytes[index + 1] != b'(' {
            index += 1;
            continue;
        }
        let start = index + 2;
        let mut cursor = start;
        let mut depth = 1_usize;
        while cursor < bytes.len() {
            match bytes[cursor] {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            cursor += 1;
        }
        let raw = String::from_utf8_lossy(&bytes[start..cursor]).into_owned();
        if let Some(target) = clean_target(&raw) {
            targets.push(target);
        }
        index = cursor + 1;
    }
    targets
}

/// Trims a Markdown target: surrounding `<>` and a trailing `"title"` or `'title'` removed.
fn clean_target(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let target = match trimmed.strip_prefix('<') {
        Some(bracketed) => bracketed.split('>').next().unwrap_or(bracketed),
        None => trimmed.split_whitespace().next().unwrap_or(trimmed),
    };
    if target.is_empty() {
        None
    } else {
        Some(target.to_owned())
    }
}

/// The text of the page's `<title>` element, decoded.
fn title_of(html: &str) -> Option<String> {
    let lowered = html.to_ascii_lowercase();
    let open = lowered.find("<title>")? + "<title>".len();
    let close = lowered[open..].find("</title>")? + open;
    Some(unescape_html(&html[open..close]).trim().to_owned())
}

/// The Markdown a page embeds, between its `<textarea …>` open tag and `</textarea>`.
///
/// The element's own attributes are skipped rather than assumed, so the helper works whatever
/// attribute the template puts beside `data-template`.
fn textarea_body(html: &str) -> Option<&str> {
    let open = html.find("<textarea")?;
    let body_start = html[open..].find('>')? + open + 1;
    let body_end = html[body_start..].find("</textarea>")? + body_start;
    Some(&html[body_start..body_end])
}

/// `html` with the contents of every `<textarea>` element removed.
///
/// The attributes a page generates are the template's; the Markdown an author wrote sits inside the
/// textarea and is theirs, so an assertion about generated links reads the document without it. The
/// tags themselves stay, so the shape of the page is unchanged for the scanner.
fn without_textareas(html: &str) -> String {
    let mut kept = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(open) = rest.find("<textarea") {
        let Some(offset) = rest[open..].find('>') else {
            break;
        };
        let after_open = open + offset + 1;
        kept.push_str(&rest[..after_open]);
        match rest[after_open..].find("</textarea>") {
            Some(close) => rest = &rest[after_open + close..],
            None => {
                rest = "";
                break;
            }
        }
    }
    kept.push_str(rest);
    kept
}

/// A deck's Markdown with its front matter block removed, as `AAP` 0.4.4 delimits it.
///
/// Used only to know which line a page's embedded body must start with; the fixture's decks use LF
/// line endings, and a deck's own body is otherwise compared byte for byte only by `SC-7`.
fn markdown_body(text: &str) -> &str {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(first_line_end) = text.find('\n') else {
        return text;
    };
    if text[..first_line_end].trim_end() != "---" {
        return text;
    }
    let mut cursor = first_line_end + 1;
    while let Some(offset) = text[cursor..].find('\n') {
        let line_end = cursor + offset;
        if text[cursor..line_end].trim_end() == "---" {
            return &text[line_end + 1..];
        }
        cursor = line_end + 1;
    }
    text
}

/// The first non-blank line of `markdown`.
fn first_body_line(markdown: &str) -> &str {
    markdown
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
}

/// Every HTML page the build generated, sorted, with the vendored payload excluded.
///
/// The payload is mirrored under [`PAYLOAD_DIR`], so a page below it is a vendored asset rather than
/// a document this tool produced; the distinction keeps an assertion about generated pages from
/// depending on the contents of upstream's `speaker-view.html`.
fn generated_pages(site: &Path) -> Vec<PathBuf> {
    let mut pages: Vec<PathBuf> = WalkDir::new(site)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .map(walkdir::DirEntry::into_path)
        .filter(|path| path.extension() == Some(OsStr::new("html")))
        .filter(|path| {
            let relative = path.strip_prefix(site).unwrap_or(path);
            relative.components().next().map(Component::as_os_str) != Some(OsStr::new(PAYLOAD_DIR))
        })
        .collect();
    pages.sort();
    pages
}

/// `path` relative to `site`, `/`-joined, for a diagnostic that names the page inspected.
fn site_relative(site: &Path, path: &Path) -> String {
    path.strip_prefix(site)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// `path` with its `.` components dropped and its `..` components folded lexically.
///
/// Not `fs::canonicalize`: the point is to compare the path a page's link resolves to with the path
/// the build wrote, and canonicalising would need both to exist and would resolve symlinks a temp
/// directory may carry. Folding puts both sides in one shape without touching the filesystem.
fn fold(path: &Path) -> PathBuf {
    let mut folded = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !folded.pop() {
                    folded.push(component);
                }
            }
            other => folded.push(other),
        }
    }
    folded
}

/// `SC-1`: `mkslides build` on the reference fixture writes the site `AAP` 0.12.5 enumerates.
///
/// The numbered assertions are the artefacts of `AAP` 0.4.6 and `AAP` 0.12.5 that this test
/// inspects, numbered so a failure names which part of the output broke rather than only that
/// something did. Two of 0.12.5's bullets are carried by sibling cases in this file: the
/// relative-URL one by `sc1_pages_use_only_relative_urls`, the two `SC-2` cases by
/// `sc2_lenient_missing_asset_warns` and `sc2_strict_missing_asset`.
#[test]
fn sc1_reference_build() {
    let workspace = fixture_copy();
    let site = workspace.path().join(SITE_DIR);

    // 1. Exit 0 with an empty stdout (AAP 0.4.2), and no diagnostic at all on this clean input:
    //    `assert_cmd` prints the whole run — status and both streams — if any of the three fails.
    let assert = build_in(workspace.path(), &[])
        .assert()
        .code(0)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::is_empty());
    let output = assert.get_output();

    // 2. Every artefact AAP 0.4.6 places in the site tree is there, and so are the three files of
    //    the offline math payload PF-3 names: the payload is written whole whether or not a deck
    //    selects `math`, so both KaTeX files and the plugin bundle exist in every build
    //    (AAP 0.6.4, 0.11.3).
    for artefact in [
        "index.html",
        FIXTURE_PAGES[0],
        FIXTURE_PAGES[1],
        FIXTURE_PAGES[2],
        IMAGE,
        "revealjs/dist/reveal.js",
        "revealjs/katex/katex.min.css",
        "revealjs/katex/katex.min.js",
        "revealjs/plugin/math/math.js",
    ] {
        let path = site.join(artefact);
        assert!(
            path.is_file(),
            "the build must write {artefact} (AAP 0.4.6, 0.11.3), but {} is missing or is not a file:\n{}",
            path.display(),
            output_summary(output)
        );
    }

    // 3. index.html lists the three decks in discovery order (FR-9, NFR-7).
    let index = read(&site.join("index.html"));
    let links: Vec<String> = hrefs_and_srcs(&index)
        .iter()
        .map(|value| unescape_html(value))
        .filter(|value| value.ends_with(".html"))
        .collect();
    let expected_links: Vec<String> = FIXTURE_PAGES
        .iter()
        .map(|page| (*page).to_owned())
        .collect();
    assert_eq!(
        links, expected_links,
        "index.html must list the decks in the byte order of their relative path (NFR-7, AAP 0.4.6); it links {links:?}:\n{index}"
    );

    // 4. The index title comes from the config file's `index.title` (FR-3, AAP 0.4.4).
    assert_eq!(
        title_of(&index).as_deref(),
        Some("Reference"),
        "index.html's <title> must be the fixture's `index.title: Reference` (AAP 0.4.4):\n{index}"
    );

    // 5. b.md's `theme: dracula` front matter overrides the config for that deck (FR-4, AAP 0.4.5).
    let b_page = read(&site.join(FIXTURE_PAGES[1]));
    let b_links: Vec<String> = hrefs_and_srcs(&b_page)
        .iter()
        .map(|value| unescape_html(value))
        .collect();
    assert!(
        b_links
            .iter()
            .any(|link| link == "revealjs/dist/theme/dracula.css"),
        "b.md's front matter sets `theme: dracula`, so b.html must link that stylesheet (FR-4, DR-13); it links {b_links:?}"
    );

    // 6. Each image reference resolves, from its own page, to the copied asset (AAP 0.4.6, 0.9.3).
    //    Both decks that carry the reference are checked, so the one-level `../` prefix sub/c.html
    //    needs is exercised beside the root-relative spelling b.html uses.
    let committed_image = fs::read(fixture_root().join(IMAGE))
        .unwrap_or_else(|error| panic!("cannot read the fixture's {IMAGE}: {error}"));
    let expected_image = fold(&site.join(IMAGE));
    for page in [FIXTURE_PAGES[1], FIXTURE_PAGES[2]] {
        let path = site.join(page);
        let html = read(&path);
        let body = textarea_body(&html).unwrap_or_else(|| {
            panic!(
                "{page} must embed its Markdown in a `<textarea data-template>` (FR-6, AAP 0.9.3)"
            )
        });
        let target = markdown_targets(body)
            .into_iter()
            .find(|target| target.ends_with(IMAGE_REFERENCE))
            .unwrap_or_else(|| {
                panic!(
                    "{page} must reference {IMAGE} exactly as its deck does; its embedded Markdown is:\n{body}"
                )
            });
        let resolved = fold(&path.parent().unwrap_or(site.as_path()).join(&target));
        assert_eq!(
            resolved, expected_image,
            "{page} must reach the copied asset through a path relative to itself (AAP 0.4.6); it references {target:?}"
        );
        assert_eq!(
            fs::read(&resolved)
                .unwrap_or_else(|error| panic!("cannot read {}: {error}", resolved.display())),
            committed_image,
            "{page}'s image reference must reach a byte-identical copy of {IMAGE}"
        );
    }

    // 7. The Markdown arrives inside `section[data-markdown] > textarea[data-template]` at column
    //    zero: indentation inside the textarea would become part of the document (AAP 0.9.3).
    for (page, deck) in FIXTURE_PAGES.iter().zip(FIXTURE_DECKS) {
        let html = read(&site.join(page));
        assert!(
            html.contains("<section data-markdown"),
            "{page} must carry its Markdown in `<section data-markdown>` (FR-6, AAP 0.9.3):\n{html}"
        );
        let body = textarea_body(&html).unwrap_or_else(|| {
            panic!(
                "{page} must embed its Markdown in a `<textarea data-template>` (FR-6, AAP 0.9.3)"
            )
        });
        let embedded = first_body_line(body);
        assert_eq!(
            embedded,
            embedded.trim_start(),
            "{page}: the Markdown inside `<textarea data-template>` must start at column zero, or the indentation becomes part of the document (AAP 0.9.3)"
        );
        let source = read(&workspace.path().join(deck));
        assert_eq!(
            embedded,
            first_body_line(markdown_body(&source)),
            "{page}'s embedded Markdown must open with {deck}'s own first body line, with its front matter removed (FR-4)"
        );
    }
}

/// `SC-1`'s `file://` half: every generated page resolves its own resources page-relative.
///
/// A page opened from `file://` has no network, so a root-absolute link, a `file:` URL or an
/// absolute `http:`/`https:` URL to a local resource would break the site the primary criterion
/// describes (NFR-3). The assertion covers the attributes the templates generate — the Markdown an
/// author wrote inside the textarea is that author's content and is left alone — and goes one step
/// past the shape of each link: every reference must resolve to a file the build wrote, so a link
/// that is relative but dead fails here rather than in a browser.
#[test]
fn sc1_pages_use_only_relative_urls() {
    let workspace = fixture_copy();
    let site = workspace.path().join(SITE_DIR);
    build_in(workspace.path(), &[])
        .assert()
        .code(0)
        .stdout(predicate::str::is_empty());

    let pages = generated_pages(&site);
    let names: Vec<String> = pages
        .iter()
        .map(|page| site_relative(&site, page))
        .collect();
    assert_eq!(
        names,
        ["a.html", "b.html", "index.html", "sub/c.html"],
        "the build must generate exactly the index page and one page per deck, and no vendored page below {PAYLOAD_DIR}/ may count as generated (AAP 0.4.6): {names:?}"
    );

    for page in &pages {
        let name = site_relative(&site, page);
        let values: Vec<String> = hrefs_and_srcs(&without_textareas(&read(page)))
            .iter()
            .map(|value| unescape_html(value))
            .collect();
        assert!(
            !values.is_empty(),
            "{name} must link the resources its template emits (FR-7, AAP 0.9.3)"
        );
        for value in &values {
            if value.is_empty() || value.starts_with('#') {
                continue;
            }
            assert!(
                !value.starts_with('/'),
                "{name} links {value:?}, which is root-absolute; every generated page must resolve its resources relative to itself so the site works from file:// (SC-1, AAP 0.4.6)"
            );
            assert!(
                !value.to_ascii_lowercase().starts_with("file:"),
                "{name} links {value:?} through the file: scheme, which would name an absolute path on the machine that built the site (SC-1)"
            );
            assert!(
                !value.contains("://"),
                "{name} links {value:?}, an absolute URL; a generated page must fetch nothing, so the site renders with no network (SC-1, NFR-3)"
            );
            let resolved = fold(&page.parent().unwrap_or(site.as_path()).join(value));
            assert!(
                resolved.starts_with(&site),
                "{name} links {value:?}, which resolves to {} outside the site dir (AAP 0.4.6)",
                resolved.display()
            );
            assert!(
                resolved.is_file(),
                "{name} links {value:?}, but {} does not exist in the built site (SC-1)",
                resolved.display()
            );
        }
    }
}

/// `SC-1`'s two-sided half: a deck name carrying a space and non-ASCII characters keeps its
/// identity from the index href back through the protocol handler.
///
/// Each half of that round trip is proved alone: the encoder by the unit tests in
/// `src/builder/index.rs`, the decoder by `tests/protocol.rs`, whose input href that file builds
/// with a helper of its own. A divergence between the two would pass both, so this case is the
/// two-sided proof `AAP` 0.1.1's "spaces and non-ASCII names need two-sided handling" asks for. It
/// builds a deck named `spaced name/naïve café.md`, takes the href the index wrote for it (`FR-9`),
/// and follows it back through `resolve` and `handle` (`FR-11`, `AAP` 0.9.3) to the very file the
/// build wrote — whose place in the listing is byte order of its relative path (`NFR-7`).
#[test]
fn sc1_space_and_non_ascii_deck_name_round_trips_through_the_protocol() {
    let workspace = fixture_copy();
    let site = workspace.path().join(SITE_DIR);

    // 1. The fixture copy gains one deck whose name carries a space and non-ASCII characters, and
    //    the build runs on the default `PATH`, site dir and config file (AAP 0.4.1, 0.12.5).
    let deck = workspace.path().join("spaced name").join("naïve café.md");
    let directory = deck.parent().expect("the deck has a parent directory");
    fs::create_dir_all(directory)
        .unwrap_or_else(|error| panic!("cannot create {}: {error}", directory.display()));
    fs::write(&deck, "# Deck in a spaced, non-ASCII name\n\nBody text.\n")
        .unwrap_or_else(|error| panic!("cannot write {}: {error}", deck.display()));
    build_in(workspace.path(), &[])
        .assert()
        .code(0)
        .stdout(predicate::str::is_empty());

    // 2. The index lists it under its percent-encoded page path, still in byte order of the
    //    relative path, so the href's spelling and the deck's position are both pinned (FR-9,
    //    NFR-7).
    let index = read(&site.join("index.html"));
    let links: Vec<String> = hrefs_and_srcs(&index)
        .iter()
        .map(|value| unescape_html(value))
        .filter(|value| value.ends_with(".html"))
        .collect();
    assert_eq!(
        links,
        [
            "a.html",
            "b.html",
            "spaced%20name/na%C3%AFve%20caf%C3%A9.html",
            "sub/c.html",
        ],
        "index.html must list the four decks under their percent-encoded page paths, in the byte order of their relative path (FR-9, NFR-7, AAP 0.4.6); it links {links:?}:\n{index}"
    );

    // 3. The href the index wrote — the exact spelling assertion 2 pinned as the encoder's output —
    //    maps back to the page the build wrote, so the decoder is checked against what the encoder
    //    really produces rather than against a spelling invented here (FR-11, AAP 0.9.3).
    let page = site.join("spaced name").join("naïve café.html");
    let expected = Resolution::File {
        path: page.clone(),
        mime: "text/html",
    };
    assert_eq!(
        resolve(&site, "/spaced%20name/na%C3%AFve%20caf%C3%A9.html"),
        expected,
        "the href index.html wrote for `spaced name/naïve café.md` must percent-decode to that deck's page, {} (FR-11, AAP 0.9.3):\n{index}",
        page.display()
    );

    // 4. That file is the deck's own page, not merely some other `.html` the handler happened to
    //    name: it embeds the deck's first body line inside `<textarea data-template>` (FR-6,
    //    AAP 0.9.3).
    assert!(
        page.is_file(),
        "the build must write the deck at {}, the file its index href decodes to (FR-9, AAP 0.4.6)",
        page.display()
    );
    let html = read(&page);
    let body = textarea_body(&html).unwrap_or_else(|| {
        panic!(
            "{} must embed its Markdown in a `<textarea data-template>` (FR-6, AAP 0.9.3)",
            page.display()
        )
    });
    assert_eq!(
        first_body_line(body),
        "# Deck in a spaced, non-ASCII name",
        "{}'s embedded Markdown must open with the deck's own first body line, with its front matter removed (FR-4)",
        page.display()
    );

    // 5. The served response is that page: the same request the index href causes reaches the file
    //    read above, byte for byte (FR-11, AAP 0.9.3).
    let request = Request::builder()
        .uri("/spaced%20name/na%C3%AFve%20caf%C3%A9.html")
        .body(Vec::new())
        .expect("the request path is a valid URI");
    let response = handle(&site, request);
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "the preview must serve the deck's page for the href index.html wrote (FR-11, AAP 0.9.3):\n{index}"
    );
    let written =
        fs::read(&page).unwrap_or_else(|error| panic!("cannot read {}: {error}", page.display()));
    assert_eq!(
        response.body().as_ref(),
        written.as_slice(),
        "the response body must be the bytes of {}, the page the build wrote (FR-11, AAP 0.9.3)",
        page.display()
    );
}

/// `SC-2`, lenient half: a broken image reference warns, names the deck, and the build still runs.
///
/// D-10 is a warning without `--strict` (AAP 0.4.7), so the run exits `0`, keeps `stdout` empty and
/// writes the whole site; the asset that could not be found is simply not copied (FR-8).
#[test]
fn sc2_lenient_missing_asset_warns() {
    let workspace = fixture_copy();
    let image = workspace.path().join(IMAGE);
    fs::remove_file(&image).unwrap_or_else(|error| {
        panic!(
            "cannot delete the fixture copy's {}: {error}",
            image.display()
        )
    });
    let site = workspace.path().join(SITE_DIR);
    let assert = build_in(workspace.path(), &[])
        .assert()
        .code(0)
        .stdout(predicate::str::is_empty());
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).into_owned();
    let warning = missing_asset_line(&stderr, "warning: ").unwrap_or_else(|| {
        panic!("the build must warn that the deck's image reference is missing (D-10):\n{stderr}")
    });
    assert!(
        warning.ends_with("b.md"),
        "the warning must name the deck that references the missing asset (D-10, NFR-8): {warning:?}"
    );

    for artefact in [
        "index.html",
        FIXTURE_PAGES[0],
        FIXTURE_PAGES[1],
        FIXTURE_PAGES[2],
    ] {
        let path = site.join(artefact);
        assert!(
            path.is_file(),
            "a missing asset must not stop the build, but {} is missing (SC-2, D-10)",
            path.display()
        );
    }
    assert!(
        !site.join(IMAGE).exists(),
        "nothing can be copied for a reference that names no file, so {} must not exist in the site (FR-8)",
        site.join(IMAGE).display()
    );
}

/// `SC-2`, strict half: the same broken reference becomes the run's failure and is named.
///
/// `--strict` changes exactly one thing about a warning — its prefix becomes `error: `, the run
/// stops at it and the exit code becomes `1` (AAP 0.4.8, FR-13) — so the line names both the broken
/// reference and the deck, and it is the only line, because the run stops there.
#[test]
fn sc2_strict_missing_asset() {
    let workspace = fixture_copy();
    let image = workspace.path().join(IMAGE);
    fs::remove_file(&image).unwrap_or_else(|error| {
        panic!(
            "cannot delete the fixture copy's {}: {error}",
            image.display()
        )
    });
    let assert = build_in(workspace.path(), &["--strict"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty());
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).into_owned();
    let escalated = missing_asset_line(&stderr, "error: ").unwrap_or_else(|| {
        panic!(
            "`--strict` must report the missing image reference as the run's error, naming the broken reference and its deck (SC-2, D-10):\n{stderr}"
        )
    });
    assert!(
        escalated.ends_with("b.md"),
        "the escalated diagnostic must name the deck that references the missing asset (D-10, NFR-8): {escalated:?}"
    );
    assert_eq!(
        stderr.lines().count(),
        1,
        "`--strict` stops at the first warning it escalates, so stderr holds exactly that one line (AAP 0.4.8):\n{stderr}"
    );
}

/// The stderr line reporting the missing image reference, with the given `warning: `/`error: ` prefix.
///
/// Matching the wording of D-10 rather than a substring keeps the case sensitive to the diagnostic
/// text the interface contract fixes, and the returned line lets the caller assert what it names.
fn missing_asset_line(stderr: &str, prefix: &str) -> Option<String> {
    let expected = format!("{prefix}missing asset '{IMAGE}' referenced from ");
    stderr
        .lines()
        .find(|line| line.starts_with(&expected))
        .map(|line| line.trim_end().to_owned())
}
