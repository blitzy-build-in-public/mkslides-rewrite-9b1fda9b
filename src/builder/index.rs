//! The generated index page: the deck listing every build writes (`FR-9`).
//!
//! One link per deck, in discovery order, titled by the deck title and pointing at the deck's page
//! — that is the whole document this module produces, and [`render_index`] is its only output.
//! [`SlideshowEntry`] is the per-deck row the template receives, [`IndexContext`] is the template's
//! variable set (AAP 0.9.3), and [`encode_path`] is the URL half of the contract shared with the
//! preview's custom protocol (`FR-11`).
//!
//! Three rules shape everything here:
//!
//! * **Order is inherited, never recomputed.** The page lists the decks in the order the caller
//!   supplies, which is deck discovery's byte order of the `/`-joined relative source path
//!   (`NFR-7`). Nothing here sorts, deduplicates or filters, so the listing is identical on every
//!   run and on every platform.
//! * **A URL is percent-encoded one segment at a time.** A deck page's URL is its
//!   site-root-relative page path with each `/`-separated segment encoded on its own, so the
//!   separators survive while a space, a `%` or a non-ASCII byte reach the browser escaped. The
//!   custom-protocol handler percent-decodes the request path before it maps it to a file
//!   (`FR-11`), so the two halves of that contract must agree: an index that emitted a raw space
//!   would `404` on exactly the decks a user notices. Every URL is site-root-relative with no
//!   leading `/` and is used page-relative, because the index page sits at the site root and every
//!   link a built page carries is relative to the page itself (AAP 0.4.6) — which is what makes the
//!   site work from `file://`, from the custom protocol and from any static host alike.
//! * **The empty state belongs to the template.** A build that finds no decks still writes
//!   `index.html` (`D-15`), because a first run against the wrong directory has to explain itself.
//!   The wording of that message is `templates/index.html.j2`'s: an empty `slideshows` list takes
//!   exactly the same code path as a populated one, and the warning that accompanies it is the
//!   caller's to emit.
//!
//! Nothing here touches the filesystem: the page is a `String` handed back to the caller, which
//! writes it into the site tree. A rendering fault is the template diagnostic `D-12`, produced by
//! [`crate::builder::render`]; naming it there and not here keeps one wording for every template
//! fault in the crate.

use minijinja::{Environment, Value};
use percent_encoding::{utf8_percent_encode, AsciiSet, CONTROLS};

use crate::builder::render::{self, TemplateKind, Templates};
use crate::error::MkslidesError;

/// The characters percent-encoded inside one URL path segment (`FR-9`, `FR-11`).
///
/// The set is deliberately narrow: the C0/C1 controls (`CONTROLS`) plus the bytes that would
/// otherwise be read as URL syntax or as an escape sequence — space, `"`, `#`, `<`, `>`, `?`,
/// `` ` ``, `{`, `}`, `%` and `\`. Everything else is copied as written — `.`, `-`, `_`, `~` and the
/// ASCII alphanumerics included — because escaping those would be invisible in a unit test and wrong
/// in production: the site's own pages are named `a.html` and `sub/c.html`, and the links to them
/// are asserted literally.
///
/// Encoding `%` is what stops a name that already looks encoded from being decoded twice on the way
/// back through the protocol handler. A byte at or above `0x80` is percent-encoded by
/// `percent_encoding` whether or not this set names it, which is how a non-ASCII deck name survives
/// the round trip: `мой.html` becomes `%D0%BC%D0%BE%D0%B9.html`, and the handler decodes it back.
pub const PATH_SEGMENT_ENCODE_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}')
    .add(b'%')
    .add(b'\\');

/// Percent-encodes a `/`-joined relative path one segment at a time (`FR-9`).
///
/// The `/` characters separate the segments and are kept exactly as they are; each remaining
/// segment is encoded with [`PATH_SEGMENT_ENCODE_SET`]. A path with no `/` is one segment, and the
/// empty string stays empty, so a caller can encode a site-root-relative page path directly. No
/// separator is added, dropped or encoded, so the result is usable as a page-relative URL: the index
/// template prefixes it with `base`, which is `""` for the page at the site root.
pub fn encode_path(rel_path: &str) -> String {
    let segments: Vec<String> = rel_path
        .split('/')
        .map(|segment| utf8_percent_encode(segment, PATH_SEGMENT_ENCODE_SET).to_string())
        .collect();
    segments.join("/")
}

/// One deck as the index page sees it (AAP 0.9.2, `DR-16`).
///
/// The three fields are exactly the per-deck variables the index template reads: the title it
/// shows, the URL it links to and the source path it can display. Build one with [`entry`] rather
/// than by hand, so the URL is always encoded the same way.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SlideshowEntry {
    /// The deck title: front matter `title`, else the text of the first `# ` line, else the file
    /// stem (AAP 0.4.5, `FR-6`). Resolved before it reaches this module; it is escaped by the
    /// template, never here.
    pub title: String,

    /// The deck page's URL: its path relative to the site root, percent-encoded per segment and
    /// used page-relative from the index page.
    pub url: String,

    /// The deck's source path relative to the input root, `/`-joined and *not* encoded
    /// (`a/b/deck.md`), because it names a file on disk rather than a URL. Informational.
    pub path: String,
}

/// Builds one index entry from a deck's title and its two relative paths (`FR-9`).
///
/// `rel_source` is the deck's source path relative to the input root and `output_rel` its page path
/// relative to the site root, both `/`-joined. The URL is [`encode_path`] of `output_rel`; `path`
/// keeps `rel_source` untouched, so a reader sees the file the deck came from and not a URL
/// spelling of it (AAP 0.9.2).
pub fn entry(title: &str, rel_source: &str, output_rel: &str) -> SlideshowEntry {
    SlideshowEntry {
        title: title.to_owned(),
        url: encode_path(output_rel),
        path: rel_source.to_owned(),
    }
}

/// The index template's variable set (AAP 0.9.3), and nothing that belongs to a deck page.
///
/// `title`, `favicon`, `base` and `slideshows` are the four variables the interface contract defines
/// for the index page. `live` is one addition to that set, and it earns its place: the preview
/// window opens on this page, so a rebuild that fails while the index is displayed has to be able to
/// draw its error overlay here and not only on a deck page, and the reload after a successful
/// rebuild has to reach it too — without the live client this page raises a `ReferenceError`
/// instead, and the overlay can never appear on the page the window opened on. The shipped
/// `templates/index.html.j2` reads `live` unconditionally under strict-undefined rendering, so
/// supplying it is also what keeps the page rendering at all. This departs from the index variable
/// set the technical specification lists, which names only the four; the specification's rule that
/// the live-reload overlay works wherever the failed page is displayed requires the fifth.
///
/// No deck-only variable — `theme`, `highlight_theme`, `plugins`, `revealjs_config`, `markdown`, the
/// three separators — appears here, so a template that asks for one fails with `D-12` instead of
/// mistaking a site-wide default for a deck's own setting.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct IndexContext {
    /// `index.title`, the page's `<title>`; `Slides` unless the config sets another.
    pub title: String,

    /// The site-root-relative, percent-encoded favicon path, or `None` for no `<link rel="icon">`.
    pub favicon: Option<String>,

    /// Always the empty string: the index page sits at the site root, and the key is kept so one
    /// template shape serves both page roles (AAP 0.9.3).
    pub base: String,

    /// One entry per deck, in discovery order — never sorted, deduplicated or filtered here.
    pub slideshows: Vec<SlideshowEntry>,

    /// Whether the live-reload client is on the page: true only under `serve` without
    /// `--no-reload` (`FR-10`, `FR-12`).
    pub live: bool,
}

/// Builds the index context from the site's title, its favicon and the ordered deck entries
/// (`FR-9`).
///
/// The entries are taken exactly as given: the caller appends them deck by deck as it walks the
/// discovery order, and re-ordering them here would break the determinism the listing promises
/// (`NFR-7`). An empty `slideshows` is passed straight through, so a build that found no decks
/// renders the template's empty state on the same code path as any other build (`D-15`).
pub fn index_context(
    title: &str,
    favicon: Option<String>,
    slideshows: Vec<SlideshowEntry>,
    live: bool,
) -> IndexContext {
    IndexContext {
        title: title.to_owned(),
        favicon,
        base: String::new(),
        slideshows,
        live,
    }
}

/// Renders the index page from the configured index template (`FR-9`).
///
/// The context is serialised into a `minijinja` value and rendered through
/// [`render::render`](crate::builder::render::render) with the template `templates` resolved — the
/// embedded `templates/index.html.j2` unless `index.template` names another file — so a parse,
/// render or undefined-variable fault is the `D-12` diagnostic `render` already produces, naming the
/// template and its line. The rendered page is returned rather than written: the caller owns the
/// site dir.
///
/// # Errors
///
/// Returns [`MkslidesError::TemplateError`] when the template cannot be rendered, which is `D-12`
/// and exits 1.
pub fn render_index(
    env: &Environment<'_>,
    templates: &Templates,
    ctx: &IndexContext,
) -> Result<String, MkslidesError> {
    let value = Value::from_serialize(ctx);
    render::render(env, templates.name(TemplateKind::Index), &value)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::builder::render::environment;
    use crate::config::schema::Config;

    /// Renders the index page the way a build does: the embedded template, and a context built from
    /// the arguments.
    fn render_page(
        title: &str,
        favicon: Option<String>,
        slideshows: Vec<SlideshowEntry>,
        live: bool,
    ) -> String {
        let config = Config::default();
        let templates = Templates::resolve(&config, None).expect("the embedded templates resolve");
        let env = environment(&templates).expect("the embedded templates parse");
        let ctx = index_context(title, favicon, slideshows, live);

        render_index(&env, &templates, &ctx).expect("the index page renders")
    }

    /// A page as a browser reads it: the template's auto-escaping renders `/` as `&#x2f;` inside an
    /// expression, and the HTML parser decodes that reference before the URL is resolved, so the
    /// hrefs a reader ends up with are asserted against this form.
    fn as_parsed(page: &str) -> String {
        page.replace("&#x2f;", "/")
    }

    /// The three decks of the reference fixture, in the order discovery reports them.
    fn reference_entries() -> Vec<SlideshowEntry> {
        vec![
            entry("Deck A", "a.md", "a.html"),
            entry("Deck B", "b.md", "b.html"),
            entry("Deck C", "sub/c.md", "sub/c.html"),
        ]
    }

    #[test]
    fn a_page_path_without_reserved_characters_is_unchanged() {
        for path in [
            "a.html",
            "sub/c.html",
            "a/b/c.html",
            "deck-1_v2.0~x.html",
            "DECK.MD.html",
        ] {
            assert_eq!(encode_path(path), path, "{path} was rewritten");
        }
        assert_eq!(encode_path(""), "");
    }

    #[test]
    fn reserved_characters_are_encoded_one_segment_at_a_time() {
        for (raw, encoded) in [
            ("a b.html", "a%20b.html"),
            ("sub/a b.html", "sub/a%20b.html"),
            ("a%20b.html", "a%2520b.html"),
            ("a?b#c.html", "a%3Fb%23c.html"),
            ("a<b>\"c\".html", "a%3Cb%3E%22c%22.html"),
            ("a\\b.html", "a%5Cb.html"),
            ("a`b{c}.html", "a%60b%7Bc%7D.html"),
        ] {
            assert_eq!(encode_path(raw), encoded, "{raw} encoded wrongly");
        }
    }

    #[test]
    fn a_non_ascii_name_is_encoded_with_uppercase_hex() {
        assert_eq!(encode_path("мой.html"), "%D0%BC%D0%BE%D0%B9.html");
        assert_eq!(encode_path("sub/мой.html"), "sub/%D0%BC%D0%BE%D0%B9.html");
    }

    #[test]
    fn an_entry_encodes_the_page_path_and_leaves_the_source_path_as_written() {
        let built = entry("Deck", "sub/a b.md", "sub/a b.html");

        assert_eq!(built.title, "Deck");
        assert_eq!(built.url, "sub/a%20b.html");
        assert_eq!(built.path, "sub/a b.md");
    }

    #[test]
    fn the_context_carries_the_keys_the_index_template_reads() {
        let ctx = index_context(
            "Reference",
            Some("logo.png".to_string()),
            reference_entries(),
            true,
        );
        let serialised = serde_json::to_value(&ctx).expect("the context serialises");
        let object = serialised
            .as_object()
            .expect("the context serialises as an object");
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();

        assert_eq!(keys, ["base", "favicon", "live", "slideshows", "title"]);
        assert_eq!(object["base"], serde_json::json!(""));
        assert_eq!(object["favicon"], serde_json::json!("logo.png"));
        assert_eq!(object["slideshows"].as_array().map(Vec::len), Some(3));
    }

    #[test]
    fn an_absent_favicon_serialises_as_null_rather_than_an_empty_string() {
        let serialised =
            serde_json::to_value(index_context("Slides", None, Vec::new(), false)).expect("serial");
        assert_eq!(serialised["favicon"], serde_json::Value::Null);
    }

    #[test]
    fn the_page_lists_the_decks_in_the_order_it_is_given() {
        let page = as_parsed(&render_page("Slides", None, reference_entries(), false));

        let first = page.find("href=\"a.html\"").expect("a.html is linked");
        let second = page.find("href=\"b.html\"").expect("b.html is linked");
        let third = page
            .find("href=\"sub/c.html\"")
            .expect("sub/c.html is linked");

        assert!(
            first < second && second < third,
            "the supplied order was not preserved: {page}"
        );
        assert!(page.contains(">Deck A</a>"), "{page}");
        assert!(page.contains(">Deck C</a>"), "{page}");
    }

    #[test]
    fn every_href_is_page_relative_and_carries_no_scheme() {
        let page = as_parsed(&render_page("Slides", None, reference_entries(), false));

        for href in page.split("href=\"").skip(1).filter_map(|rest| {
            let end = rest.find('"')?;
            Some(&rest[..end])
        }) {
            assert!(!href.starts_with('/'), "root-absolute href {href:?}");
            assert!(!href.contains("://"), "scheme-carrying href {href:?}");
            assert!(!href.starts_with("file:"), "file href {href:?}");
        }
        assert!(page.contains("href=\"sub/c.html\""), "{page}");
    }

    #[test]
    fn a_page_with_no_decks_still_renders_the_whole_document() {
        let page = as_parsed(&render_page("Slides", None, Vec::new(), false));

        assert!(page.starts_with("<!DOCTYPE html>"), "{page}");
        assert!(page.trim_end().ends_with("</html>"), "{page}");
        assert!(page.contains("<title>Slides</title>"), "{page}");
        assert!(page.contains("revealjs/dist/reveal.css"), "{page}");
        assert!(
            !page.contains("<a "),
            "the empty page carries a link: {page}"
        );
    }

    #[test]
    fn the_page_title_and_the_deck_titles_are_html_escaped() {
        let page = render_page(
            "R&D <decks>",
            None,
            vec![entry("A & B <c>", "a.md", "a.html")],
            false,
        );

        assert!(
            page.contains("<title>R&amp;D &lt;decks&gt;</title>"),
            "{page}"
        );
        assert!(page.contains("A &amp; B &lt;c&gt;"), "{page}");
        assert!(!page.contains("<decks>"), "{page}");
        assert!(!page.contains("A & B"), "{page}");
    }

    #[test]
    fn the_live_client_is_linked_only_when_it_is_asked_for() {
        let quiet = as_parsed(&render_page("Slides", None, reference_entries(), false));
        assert!(!quiet.contains("__mkslides/live.js"), "{quiet}");

        let live = as_parsed(&render_page("Slides", None, reference_entries(), true));
        assert!(
            live.contains("src=\"__mkslides/live.js\""),
            "the live client was not linked: {live}"
        );
    }

    #[test]
    fn a_favicon_is_linked_only_when_the_config_supplies_one() {
        let without = as_parsed(&render_page("Slides", None, Vec::new(), false));
        assert!(!without.contains("rel=\"icon\""), "{without}");

        let with = as_parsed(&render_page(
            "Slides",
            Some("logo.png".to_string()),
            Vec::new(),
            false,
        ));
        assert!(with.contains("href=\"logo.png\""), "{with}");
    }

    #[test]
    fn a_template_reading_a_variable_the_context_lacks_fails_with_the_template_diagnostic() {
        let dir = tempfile::tempdir().expect("a temp dir is created");
        let template_file = dir.path().join("index.html.j2");
        fs::write(&template_file, "<title>{{ theme }}</title>").expect("the template is written");

        let mut config = Config::default();
        config.index.template = Some(template_file.clone());
        let templates = Templates::resolve(&config, None).expect("the user template resolves");
        let env = environment(&templates).expect("the user template parses");
        let ctx = index_context("Slides", None, Vec::new(), false);

        match render_index(&env, &templates, &ctx) {
            Err(MkslidesError::TemplateError { template, line, .. }) => {
                // The user template replaces the embedded one, and it is named by the path it was
                // resolved to, so the diagnostic points at a file a reader can open.
                assert_eq!(template, template_file.display().to_string());
                assert_eq!(line, 1);
            }
            other => panic!("expected the template diagnostic, got {other:?}"),
        }
    }
}
