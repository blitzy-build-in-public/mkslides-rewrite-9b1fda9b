//! The generated index page: the deck listing every build writes (`FR-9`).
//!
//! One link per deck, in discovery order, titled by the deck title and pointing at the deck's page
//! — that is the whole document this module produces, and [`render_index`] is its only output.
//! [`SlideshowEntry`] is the per-deck row the template receives, [`IndexContext`] is the template's
//! variable set (AAP 0.9.3), and [`encode_page_path`] is the URL half of the contract shared with the
//! preview's custom protocol (`FR-11`).
//!
//! Four rules shape everything here:
//!
//! * **Order is inherited, never recomputed.** The page lists the decks in the order the caller
//!   supplies, which is deck discovery's byte order of the `/`-joined relative source path
//!   (`NFR-7`). Nothing here sorts, deduplicates or filters, so the listing is identical on every
//!   run and on every platform.
//! * **A URL is percent-encoded one segment at a time.** A deck page's URL is its
//!   site-root-relative page path with each `/`-separated segment encoded on its own, so the
//!   separators survive while a space, a `%`, a `:` or a non-ASCII byte reach the browser escaped.
//!   The custom-protocol handler percent-decodes the request path before it maps it to a file
//!   (`FR-11`), so the two halves of that contract must agree: an index that emitted a raw space
//!   would `404` on exactly the decks a user notices. A colon is encoded for the scheme case: a
//!   first segment carrying one (`javascript:x.html`, `data:y.html`) is read by the browser as an
//!   absolute URL of that scheme instead of the page-relative link every entry has to be
//!   (AAP 0.4.6), which leaves the deck unclickable from the listing. Every URL is
//!   site-root-relative with no leading `/` and is used page-relative, because the index page
//!   sits at the site root and every link a built page carries is relative to the page itself
//!   (AAP 0.4.6) — which is what makes the site work from `file://`, from the custom protocol and
//!   from any static host alike.
//! * **The URL is derived from the path the page is written from.** [`encode_page_path`] encodes the
//!   `Path` itself rather than a rendered string, so a name holding a byte that is not UTF-8 is
//!   linked as that byte and resolves to the page the writer produced; a lossy rendering would
//!   substitute `U+FFFD` and link a file that does not exist.
//! * **The empty state belongs to the template.** A build that finds no decks still writes
//!   `index.html` (`D-15`), because a first run against the wrong directory has to explain itself.
//!   The wording of that message is `templates/index.html.j2`'s: an empty `slideshows` list takes
//!   exactly the same code path as a populated one, and the warning that accompanies it is the
//!   caller's to emit.
//!
//! # The stylesheets, and where the structure stops
//!
//! The page links `reset.css`, `reveal.css`, the theme and the highlight theme, in that order and
//! page-relative — the sequence AAP 0.9.3's default template structure sets out, with
//! [`IndexContext`] arguing both why the two theme links are additions to the index variable set
//! and why the rest of that structure stops short of the listing. A deck page carries that same
//! sequence plus the face sheet DR-25 adds; the listing links no sheet the sequence does not name,
//! because it has no heading for that face to paint.
//!
//! The presentation root those stylesheets need is another matter, and the template supplies it:
//! `body` carries `reveal-viewport` and the listing sits inside one `div class="reveal"`, which is
//! what makes the theme's typography, background, list indentation and link states apply here
//! instead of reset.css's zero padding alone. No `reveal.js`, plugin bundle or `Reveal.initialize`
//! reaches this page: the index variable table defines no `plugins` or `revealjs_config`, so the
//! bundle stays on deck pages.
//!
//! Nothing here touches the filesystem: the page is a `String` handed back to the caller, which
//! writes it into the site tree. A rendering fault is the template diagnostic `D-12`, produced by
//! [`crate::builder::render`]; naming it there and not here keeps one wording for every template
//! fault in the crate.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Component, Path};

use minijinja::{Environment, Value};
use percent_encoding::{utf8_percent_encode, AsciiSet, CONTROLS};

use crate::builder::render::{self, TemplateKind, Templates};
use crate::error::MkslidesError;

/// The characters percent-encoded inside one URL path segment (`FR-9`, `FR-11`).
///
/// The set is deliberately narrow: the C0/C1 controls (`CONTROLS`) plus the bytes that would
/// otherwise be read as URL syntax or as an escape sequence — space, `"`, `#`, `:`, `<`, `>`, `?`,
/// `` ` ``, `{`, `}`, `%` and `\`. Everything else is copied as written — `.`, `-`, `_`, `~` and the
/// ASCII alphanumerics included — because escaping those would be invisible in a unit test and wrong
/// in production: the site's own pages are named `a.html` and `sub/c.html`, and the links to them
/// are asserted literally.
///
/// A segment has to stay inert in *both* contexts this crate puts it in, so the set covers a second
/// context as well: an unescaped HTML attribute value. The index page hands each entry's `url` to
/// the template as a safe string, so the value is written into `href="…"` exactly as it leaves this
/// encoder and the template's auto-escaping never sees it — and a user template may quote that
/// attribute with `'`. `&` starts a character reference there, so an attribute carrying one does not
/// name the file that was written, and `'` closes a single-quoted attribute outright. Both are
/// therefore encoded here rather than left to a template's escaping: `a&b.html` becomes
/// `a%26b.html` and `a'b.html` becomes `a%27b.html`, and percent-decoding still yields the file
/// name on disk, which is what the custom protocol handler does (AAP 0.9.3).
///
/// Encoding `%` is what stops a name that already looks encoded from being decoded twice on the way
/// back through the protocol handler. A byte at or above `0x80` is percent-encoded by
/// `percent_encoding` whether or not this set names it, which is how a non-ASCII deck name survives
/// the round trip: `мой.html` becomes `%D0%BC%D0%BE%D0%B9.html`, and the handler decodes it back.
///
/// Encoding `:` is what keeps every link this crate emits page-relative (AAP 0.4.6). A colon in the
/// *first* segment of an href makes a browser read the whole value as an absolute URL of that scheme
/// — a deck named `javascript:x.md` is written to `javascript:x.html` and would otherwise be listed
/// as `href="javascript:x.html"`, which names no page — and the configured favicon reaches an href
/// through this same encoder, so `vbscript:icon.png` has the same shape. A colon is legal
/// percent-encoded inside a path segment and decodes back to the same character, so `a:b.html`
/// becomes `a%3Ab.html` and still names the file written on disk.
pub const PATH_SEGMENT_ENCODE_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b':')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}')
    .add(b'%')
    .add(b'\\')
    .add(b'&')
    .add(b'\'');

/// Percent-encodes a `/`-joined relative path one segment at a time (`FR-9`).
///
/// The `/` characters separate the segments and are kept exactly as they are; each remaining
/// segment is encoded with [`PATH_SEGMENT_ENCODE_SET`]. A path with no `/` is one segment, and the
/// empty string stays empty, so a caller that already holds the text of a site-root-relative path
/// can encode it directly. No separator is added, dropped or encoded, so the result is usable as a
/// page-relative URL: a template prefixes it with `base`, which is `""` for a page at the site root.
///
/// Its callers are the configured favicon, whose site-root-relative name is exactly one segment of
/// this shape (AAP 0.9.3), and the preview's reload page list, which spells every page the rebuilt
/// site holds for comparison against `location.pathname` (`FR-12`). A deck's page path is encoded
/// by [`encode_page_path`] instead, because that one must come from the [`Path`] the page was
/// written from.
pub fn encode_path(rel_path: &str) -> String {
    let segments: Vec<String> = rel_path
        .split('/')
        .map(|segment| utf8_percent_encode(segment, PATH_SEGMENT_ENCODE_SET).to_string())
        .collect();
    segments.join("/")
}

/// Percent-encodes a page path taken from the filesystem, one segment at a time (`FR-9`).
///
/// The page is written from a [`Path`] and the listing links it from that same path, so the URL is
/// built from the bytes the filesystem holds rather than from a rendered spelling of them: a deck
/// named with a byte that is not UTF-8 is written under that byte and linked under its percent
/// encoding, which resolves from `file://` and from any static host. Rendering the path first would
/// replace the byte with `U+FFFD` and link a name no file has.
///
/// The component policy is [`crate::builder::discover::to_slash`]'s, because a site-relative path is
/// built with `Path` and converted to a URL only at the last moment (AAP 0.16.1): a `Normal`
/// component contributes its encoded segment, `ParentDir` contributes `..`, `CurDir`, `RootDir` and
/// a Windows prefix contribute nothing, and the segments are joined with `/`.
///
/// On Unix the segment is encoded from the raw bytes an [`OsStr`] holds, which is what makes the
/// round trip exact. Elsewhere an `OsStr` has no byte view, so its lossy text is encoded instead.
/// One consequence is worth stating where the choice is made: a name whose percent-decoding is not
/// valid UTF-8 stays unreachable through the `mkslides` custom protocol, whose contract answers
/// `404` for such a path (AAP 0.9.3), while the link a browser follows from `file://` or from a
/// static host now resolves to the page that was written.
pub fn encode_page_path(rel_path: &Path) -> String {
    let segments: Vec<String> = rel_path
        .components()
        .filter_map(|component| match component {
            Component::Normal(segment) => Some(encode_segment(segment)),
            Component::ParentDir => Some("..".to_string()),
            Component::CurDir | Component::RootDir | Component::Prefix(_) => None,
        })
        .collect();
    segments.join("/")
}

/// Percent-encodes one path segment from the bytes the filesystem holds (`FR-9`).
///
/// A Unix `OsStr` is a byte string, so the segment is encoded exactly as it is named on disk.
#[cfg(unix)]
fn encode_segment(segment: &OsStr) -> String {
    use std::os::unix::ffi::OsStrExt;

    percent_encoding::percent_encode(segment.as_bytes(), PATH_SEGMENT_ENCODE_SET).to_string()
}

/// Percent-encodes one path segment from its lossy text (`FR-9`).
///
/// Outside Unix an `OsStr` exposes no byte view to encode, so the segment is encoded from the text
/// its own rendering yields.
#[cfg(not(unix))]
fn encode_segment(segment: &OsStr) -> String {
    utf8_percent_encode(&segment.to_string_lossy(), PATH_SEGMENT_ENCODE_SET).to_string()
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
/// `rel_source` is the deck's source path relative to the input root, `/`-joined and *not* encoded
/// (`a/b/deck.md`). `output_rel` is the page path the writer uses, taken as a [`Path`] so the URL is
/// [`encode_page_path`] of exactly the path that names the written file; `path` keeps `rel_source`
/// untouched, so a reader sees the file the deck came from and not a URL spelling of it (AAP 0.9.2).
pub fn entry(title: &str, rel_source: &str, output_rel: &Path) -> SlideshowEntry {
    SlideshowEntry {
        title: title.to_owned(),
        url: encode_page_path(output_rel),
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
/// `theme` and `highlight_theme` are the second and third additions to that set. AAP 0.9.3's
/// "Default template structure" gives both templates the same stylesheet sequence — `reset.css`,
/// `reveal.css`, the theme, then the highlight theme — so the listing emits it as well. They are the
/// *site-level* `slides.theme` and `slides.highlight_theme` (AAP 0.4.4), never a deck's override:
/// front matter belongs to one deck, and this page lists decks whose themes may each differ
/// (AAP 0.4.5). The rest of that structure stops here, because the index variable table defines no
/// `plugins` or `revealjs_config`, so no `reveal.js`, no plugin bundle and no `Reveal.initialize` is
/// emitted on it. Read literally, the "both templates" sentence would give the listing all of that;
/// this is the reading that settles it, and the header of `templates/index.html.j2` states it in the
/// template too. The presentation root is a separate matter from the bundle: the template gives the
/// page `body class="reveal-viewport"` and a `div class="reveal"` wrapper so the theme it links
/// styles the listing, which needs no `reveal.js` at all.
///
/// No deck-only markup input — `plugins`, `revealjs_config`, `markdown`, the three separators —
/// appears here, so a template that asks for one fails with `D-12` instead of mistaking a site-wide
/// default for a deck's own setting.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct IndexContext {
    /// `index.title`, the page's `<title>`; `Slides` unless the config sets another.
    pub title: String,

    /// The site-root-relative, percent-encoded favicon path, or `None` for no `<link rel="icon">`.
    pub favicon: Option<String>,

    /// Always the empty string: the index page sits at the site root, and the key is kept so one
    /// template shape serves both page roles (AAP 0.9.3).
    pub base: String,

    /// The site-level reveal.js theme name, without `.css` (`slides.theme`, AAP 0.4.4), linked in
    /// the page's stylesheet sequence. Front matter overrides are per deck, so this is never one.
    pub theme: String,

    /// The site-level highlight.js theme name, without `.css` (`slides.highlight_theme`,
    /// AAP 0.4.4), linked after the theme; never a deck's front matter override, for the same
    /// reason as [`Self::theme`].
    pub highlight_theme: String,

    /// One entry per deck, in discovery order — never sorted, deduplicated or filtered here.
    pub slideshows: Vec<SlideshowEntry>,

    /// Whether the live-reload client is on the page: true only under `serve` without
    /// `--no-reload` (`FR-10`, `FR-12`).
    pub live: bool,
}

/// Builds the index context from the site's title, its favicon, its two theme names, the `live`
/// switch and the ordered deck entries (`FR-9`, `FR-10`).
///
/// `favicon` arrives **already percent-encoded**, as the caller resolved it from the copied file: the
/// copy writes the file under its own name and every page links an encoded one, so the encoding is
/// done once, where the name is produced (AAP 0.9.3).
///
/// `theme` and `highlight_theme` are the config's site-level names, because neither has a front
/// matter override (AAP 0.4.5).
///
/// `live` is `FR-10`'s switch — `true` only under `serve` without `--no-reload` — and it is passed
/// straight through to the field of the same name; [`IndexContext::live`] gives the reason the
/// page needs the client at all.
///
/// The entries are taken exactly as given: the caller appends them deck by deck as it walks the
/// discovery order, and re-ordering them here would break the determinism the listing promises
/// (`NFR-7`). An empty `slideshows` is passed straight through, so a build that found no decks
/// renders the template's empty state on the same code path as any other build (`D-15`).
pub fn index_context(
    title: &str,
    favicon: Option<String>,
    theme: &str,
    highlight_theme: &str,
    slideshows: Vec<SlideshowEntry>,
    live: bool,
) -> IndexContext {
    IndexContext {
        title: title.to_owned(),
        favicon,
        base: String::new(),
        theme: theme.to_owned(),
        highlight_theme: highlight_theme.to_owned(),
        slideshows,
        live,
    }
}

/// Renders the index page from the configured index template (`FR-9`).
///
/// The context is turned into a `minijinja` value by `template_value` and rendered through
/// [`render::render`] with the template `templates` resolved — the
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
    let value = template_value(ctx);
    render::render(env, templates.name(TemplateKind::Index), &value)
}

/// Builds the template's value from the context, marking the crate-composed paths safe (`FR-9`).
///
/// The map is written out here rather than serialised from [`IndexContext`] so each value keeps the
/// escaping the producer of it deserves. `base` and each entry's `url` are this crate's own
/// site-relative paths, so they are safe strings: escaped, every `/` in them would be written as
/// `&#x2f;`, and the page would no longer carry the spelled path the site was written at. `title`,
/// `favicon`, `theme`, `highlight_theme`, each entry's `title` and `path`, and `live` carry author
/// text — the two theme names are attribute values the author chose — so they stay ordinary values
/// and the environment's auto-escaping still applies to them.
fn template_value(ctx: &IndexContext) -> Value {
    let mut context: BTreeMap<&'static str, Value> = BTreeMap::new();
    context.insert("title", Value::from(ctx.title.clone()));
    // `()` is the template's `none`: falsy for `{% if favicon %}` under strict undefined, which an
    // absent key would not be.
    context.insert(
        "favicon",
        ctx.favicon
            .clone()
            .map_or_else(|| Value::from(()), Value::from),
    );
    context.insert("base", Value::from_safe_string(ctx.base.clone()));
    context.insert("theme", Value::from(ctx.theme.clone()));
    context.insert("highlight_theme", Value::from(ctx.highlight_theme.clone()));
    let slideshows: Vec<Value> = ctx.slideshows.iter().map(entry_value).collect();
    context.insert("slideshows", Value::from_serialize(slideshows));
    context.insert("live", Value::from(ctx.live));

    Value::from_serialize(&context)
}

/// Builds one entry of the template's `slideshows` list, its `url` safe and its text ordinary
/// (`FR-9`).
fn entry_value(entry: &SlideshowEntry) -> Value {
    let mut row: BTreeMap<&'static str, Value> = BTreeMap::new();
    row.insert("title", Value::from(entry.title.clone()));
    row.insert("url", Value::from_safe_string(entry.url.clone()));
    row.insert("path", Value::from(entry.path.clone()));

    Value::from_serialize(&row)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::*;
    use crate::builder::render::environment;
    use crate::config::schema::Config;

    /// Renders the index page the way a build does: the embedded template, and a context built from
    /// the arguments with the built-in `slides.theme` and `slides.highlight_theme`.
    fn render_page(
        title: &str,
        favicon: Option<String>,
        slideshows: Vec<SlideshowEntry>,
        live: bool,
    ) -> String {
        render_page_with_config(&Config::default(), title, favicon, slideshows, live)
    }

    /// Renders the index page with `config`'s site-level theme names, the way a build does.
    fn render_page_with_config(
        config: &Config,
        title: &str,
        favicon: Option<String>,
        slideshows: Vec<SlideshowEntry>,
        live: bool,
    ) -> String {
        let templates = Templates::resolve(config, None).expect("the embedded templates resolve");
        let env = environment(&templates).expect("the embedded templates parse");
        let ctx = index_context(
            title,
            favicon,
            &config.slides.theme,
            &config.slides.highlight_theme,
            slideshows,
            live,
        );

        render_index(&env, &templates, &ctx).expect("the index page renders")
    }

    /// The three decks of the reference fixture, in the order discovery reports them.
    fn reference_entries() -> Vec<SlideshowEntry> {
        vec![
            entry("Deck A", "a.md", Path::new("a.html")),
            entry("Deck B", "b.md", Path::new("b.html")),
            entry("Deck C", "sub/c.md", Path::new("sub/c.html")),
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
            // A colon is encoded because a name whose first segment carries one would otherwise be
            // linked as an absolute URL of that scheme instead of the page that was written
            // (AAP 0.4.6), and the two forms below are the schemes a deck name can begin with.
            ("a:b.html", "a%3Ab.html"),
            ("javascript:x.html", "javascript%3Ax.html"),
            ("a<b>\"c\".html", "a%3Cb%3E%22c%22.html"),
            ("a\\b.html", "a%5Cb.html"),
            ("a`b{c}.html", "a%60b%7Bc%7D.html"),
            // `&` and `'` are encodable because the value is written into an attribute unescaped,
            // not only because a URL would read them as syntax.
            ("a&b.html", "a%26b.html"),
            ("a'b.html", "a%27b.html"),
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
    fn a_page_path_is_encoded_one_component_at_a_time() {
        for (path, encoded) in [
            ("a.html", "a.html"),
            ("sub/a b.html", "sub/a%20b.html"),
            ("a#b.html", "a%23b.html"),
            ("./a.html", "a.html"),
            ("../a.html", "../a.html"),
            ("", ""),
        ] {
            assert_eq!(
                encode_page_path(Path::new(path)),
                encoded,
                "{path:?} encoded wrongly"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_page_name_with_a_byte_that_is_not_utf8_is_encoded_from_its_bytes() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let encoded = encode_page_path(Path::new(OsStr::from_bytes(b"bad\xffname.html")));

        assert_eq!(encoded, "bad%FFname.html");
        assert_eq!(
            percent_encoding::percent_decode_str(&encoded).collect::<Vec<u8>>(),
            b"bad\xffname.html".to_vec(),
            "the href no longer round-trips to the name on disk"
        );
    }

    #[test]
    fn an_entry_encodes_the_page_path_and_leaves_the_source_path_as_written() {
        let built = entry("Deck", "sub/a b.md", Path::new("sub/a b.html"));

        assert_eq!(built.title, "Deck");
        assert_eq!(built.url, "sub/a%20b.html");
        assert_eq!(built.path, "sub/a b.md");
    }

    #[test]
    fn the_context_carries_the_keys_the_index_template_reads() {
        let ctx = index_context(
            "Reference",
            Some("logo.png".to_string()),
            "black",
            "monokai",
            reference_entries(),
            true,
        );
        let serialised = serde_json::to_value(&ctx).expect("the context serialises");
        let object = serialised
            .as_object()
            .expect("the context serialises as an object");
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();

        assert_eq!(
            keys,
            [
                "base",
                "favicon",
                "highlight_theme",
                "live",
                "slideshows",
                "theme",
                "title",
            ]
        );
        assert_eq!(object["base"], serde_json::json!(""));
        assert_eq!(object["favicon"], serde_json::json!("logo.png"));
        assert_eq!(object["theme"], serde_json::json!("black"));
        assert_eq!(object["highlight_theme"], serde_json::json!("monokai"));
        assert_eq!(object["slideshows"].as_array().map(Vec::len), Some(3));
    }

    #[test]
    fn an_absent_favicon_serialises_as_null_rather_than_an_empty_string() {
        let serialised = serde_json::to_value(index_context(
            "Slides",
            None,
            "black",
            "monokai",
            Vec::new(),
            false,
        ))
        .expect("serial");
        assert_eq!(serialised["favicon"], serde_json::Value::Null);
    }

    #[test]
    fn the_page_lists_the_decks_in_the_order_it_is_given() {
        let page = render_page("Slides", None, reference_entries(), false);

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

    /// Every href the listing emits is a page-relative URL — the rule AAP 0.4.6 states for both
    /// generated documents (`FR-9`).
    ///
    /// A browser reads an href whose *first* `/`-segment carries a colon as an absolute URL of that
    /// scheme — `javascript:`, `data:`, `vbscript:` and every other scheme with no `//` included —
    /// so the segment test is what rejects them all, while the root-absolute and `file:` checks
    /// beside it keep the cases the contract rows name explicitly. The page therefore carries
    /// scheme-shaped values on purpose: a deck whose name begins with a scheme, and a favicon that
    /// begins with one, both handed over in the pre-encoded form the build produces.
    #[test]
    fn every_href_is_page_relative_and_carries_no_scheme() {
        let mut slideshows = reference_entries();
        slideshows.push(entry(
            "Scheme deck",
            "javascript:x.md",
            Path::new("javascript:x.html"),
        ));

        let page = render_page(
            "Slides",
            Some(encode_path("vbscript:icon.png")),
            slideshows,
            false,
        );

        let hrefs: Vec<&str> = page
            .split("href=\"")
            .skip(1)
            .filter_map(|rest| {
                let end = rest.find('"')?;
                Some(&rest[..end])
            })
            .collect();

        for href in hrefs {
            assert!(!href.starts_with('/'), "root-absolute href {href:?}");
            assert!(!href.contains("://"), "scheme-carrying href {href:?}");
            assert!(!href.starts_with("file:"), "file href {href:?}");

            let first_segment = href.split('/').next().unwrap_or_default();
            assert!(
                !first_segment.contains(':'),
                "the first segment of {href:?} carries a colon, so a browser reads the whole href \
                 as an absolute URL of a scheme instead of the page the build wrote"
            );
        }

        assert!(page.contains("href=\"sub/c.html\""), "{page}");
        assert!(page.contains("href=\"javascript%3Ax.html\""), "{page}");
        assert!(page.contains("href=\"vbscript%3Aicon.png\""), "{page}");
        assert_eq!(
            percent_encoding::percent_decode_str("javascript%3Ax.html")
                .decode_utf8()
                .expect("the encoding is ASCII"),
            "javascript:x.html",
            "the href does not decode to the page that was written"
        );
    }

    /// A page name carrying `&` is linked percent-encoded, so the bytes the listing emits name the
    /// file that was written rather than a spelling an HTML parser rewrites (`FR-9`).
    ///
    /// `&` is the case that matters here: the entry's `url` reaches the template as a safe string and
    /// is written into the attribute verbatim, so a raw one would start a character reference inside
    /// the href the way it does in any other attribute value.
    #[test]
    fn a_page_name_carrying_an_ampersand_is_linked_so_the_href_decodes_to_it() {
        let page = render_page(
            "Slides",
            None,
            vec![entry("A & B", "a&b.md", Path::new("a&b.html"))],
            false,
        );

        let href = page
            .split("href=\"")
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .find(|href| !href.starts_with("revealjs/"))
            .expect("the only remaining href is the deck's");

        assert_eq!(href, "a%26b.html", "{page}");
        assert_eq!(
            percent_encoding::percent_decode_str(href)
                .decode_utf8()
                .expect("the encoding is ASCII"),
            "a&b.html",
            "the href does not decode to the page that was written"
        );
    }

    /// The same encoded value is inert in a single-quoted attribute, which is the other context a
    /// user template may put it in (`FR-9`).
    ///
    /// `'` closes such an attribute, and the entry's `url` arrives as a safe string, so neither the
    /// embedded template nor a user template escapes it: the character has to be inert by the time
    /// the encoder hands the value over, or a name carrying one ends the href early.
    #[test]
    fn a_page_name_is_inert_inside_a_single_quoted_attribute() {
        let dir = tempfile::tempdir().expect("a temp dir is created");
        let template_file = dir.path().join("index.html.j2");
        fs::write(
            &template_file,
            "<ul>{% for s in slideshows %}<li><a href='{{ base }}{{ s.url }}'>{{ s.title }}</a></li>{% endfor %}</ul>",
        )
        .expect("the template is written");

        let mut config = Config::default();
        config.index.template = Some(template_file);
        // The template lives in `dir`, the directory the configuration names it in.
        let templates =
            Templates::resolve(&config, Some(dir.path())).expect("the user template resolves");
        let env = environment(&templates).expect("the user template parses");
        let ctx = index_context(
            "Slides",
            None,
            "black",
            "monokai",
            vec![entry("A 'quoted' deck", "a'b.md", Path::new("a'b.html"))],
            false,
        );

        let page = render_index(&env, &templates, &ctx).expect("the index page renders");

        // Reading up to the next `'` is what proves the attribute was not closed early: a raw one
        // would end the href at `a` and spill the rest of the name into the page as markup.
        let start = page.find("href='").expect("the attribute is emitted") + "href='".len();
        let end = start + page[start..].find('\'').expect("the attribute is closed");
        let href = &page[start..end];

        assert_eq!(href, "a%27b.html", "{page}");
        assert_eq!(
            percent_encoding::percent_decode_str(href)
                .decode_utf8()
                .expect("the encoding is ASCII"),
            "a'b.html",
            "the href does not decode to the page that was written"
        );
    }

    #[test]
    fn a_page_with_no_decks_still_renders_the_whole_document() {
        let page = render_page("Slides", None, Vec::new(), false);

        assert!(page.starts_with("<!DOCTYPE html>"), "{page}");
        assert!(page.contains(r#"<html lang="en">"#), "{page}");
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
            vec![entry("A & B <c>", "a.md", Path::new("a.html"))],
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
        let quiet = render_page("Slides", None, reference_entries(), false);
        assert!(!quiet.contains("__mkslides/live.js"), "{quiet}");

        let live = render_page("Slides", None, reference_entries(), true);
        assert!(
            live.contains("src=\"__mkslides/live.js\""),
            "the live client was not linked: {live}"
        );
    }

    #[test]
    fn a_favicon_is_linked_only_when_the_config_supplies_one() {
        let without = render_page("Slides", None, Vec::new(), false);
        assert!(!without.contains("rel=\"icon\""), "{without}");

        let with = render_page("Slides", Some("logo.png".to_string()), Vec::new(), false);
        assert!(with.contains("href=\"logo.png\""), "{with}");
    }

    /// The listing links `reset.css`, `reveal.css`, the theme and the highlight theme, in that order
    /// and page-relative, with the names the config supplies; `IndexContext` argues why the two
    /// theme names are additions and why the rest of AAP 0.9.3's default template structure —
    /// `reveal.js` and the plugin bundles included — stops short of this page.
    #[test]
    fn the_stylesheets_follow_the_default_template_structure() {
        let mut config = Config::default();
        config.slides.theme = "dracula".to_owned();
        config.slides.highlight_theme = "zenburn".to_owned();

        let page = render_page_with_config(&config, "Slides", None, reference_entries(), false);

        let mut previous = 0;
        for stylesheet in [
            "revealjs/dist/reset.css",
            "revealjs/dist/reveal.css",
            "revealjs/dist/theme/dracula.css",
            "revealjs/plugin/highlight/zenburn.css",
        ] {
            let found = page
                .find(&format!("href=\"{stylesheet}\""))
                .unwrap_or_else(|| panic!("{stylesheet} is not linked page-relatively: {page}"));
            assert!(
                previous < found,
                "{stylesheet} is out of the contract's order: {page}"
            );
            previous = found;
        }
        assert!(
            !page.contains("revealjs/dist/reveal.js"),
            "the listing loads no reveal.js bundle, whose plugins its variable set does not define: {page}"
        );
    }

    #[test]
    fn a_template_reading_a_variable_the_context_lacks_fails_with_the_template_diagnostic() {
        let dir = tempfile::tempdir().expect("a temp dir is created");
        let template_file = dir.path().join("index.html.j2");
        // `plugins` is a deck page's variable: the listing carries the two theme names but none of
        // the markup inputs a deck page needs, so a template asking for one must fail.
        fs::write(&template_file, "<title>{{ plugins }}</title>").expect("the template is written");

        let mut config = Config::default();
        config.index.template = Some(template_file.clone());
        // The template lives in `dir`, the directory the configuration names it in.
        let templates =
            Templates::resolve(&config, Some(dir.path())).expect("the user template resolves");
        let env = environment(&templates).expect("the user template parses");
        let ctx = index_context("Slides", None, "black", "monokai", Vec::new(), false);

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
