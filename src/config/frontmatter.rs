//! Per-deck YAML front matter and the per-deck precedence merge (FR-4, FR-6, AAP 0.4.4, 0.4.5).
//!
//! A deck may open with a YAML block delimited by a first line `---` and the next line `---`.
//! [`split_front_matter`] detects that block, parses it into [`FrontMatter`] and returns the body
//! with the block and both delimiters removed byte for byte, so a CRLF deck keeps every `\r\n` and
//! the embedded-Markdown comparison of SC-7 never sees a normalised line ending (AAP 0.1.1).
//! [`effective_settings`] resolves the view a single deck takes of the configuration — front matter
//! over config file over built-in default (AAP 0.4.5) — and [`deck_title`] applies the title chain
//! of FR-6.
//!
//! Everything here is text-in/values-out. No file is read, nothing is printed and no diagnostic
//! sentence is composed: the wording of every row of AAP 0.4.7 lives in `crate::error`, so this
//! module reports *what* was wrong (a line number and the parser's description) and lets the caller
//! put the deck's name around it. Two things a deck page needs are deliberately absent because they
//! depend on where the page is written rather than on the deck: the `</textarea>` escape and the
//! `base` prefix, both owned by `crate::builder::render`. The deck's own source and output paths are
//! absent for the same reason — `crate::builder::discover` records them once, in its `Deck`.
//!
//! # Why there are two splitters
//!
//! D-4 requires its message to name the deck and the line absolute in the deck file
//! (`invalid YAML in <deck> at line <n>: <detail>`), while the signature AAP 0.9.1 fixes for the
//! splitter takes only the text. [`split_front_matter`] therefore reports the position it found and
//! leaves the naming to its caller; [`split_front_matter_in`] takes the deck path and returns the
//! ready-made [`MkslidesError::InvalidFrontMatterYaml`]. Production code — `crate::builder::render`
//! — calls the `_in` form; unit tests use the plain form.

use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_yaml_ng::Value;

use crate::config::schema::{
    self, merge_revealjs, spell_value, strict_map, strict_optional_string, Config, RevealjsMap,
};
use crate::error::MkslidesError;

/// The line that opens and closes a front matter block (AAP 0.4.4).
const DELIMITER: &str = "---";

/// The byte order mark a UTF-8 deck may open with (AAP 0.4.4).
///
/// It is stripped before the opening delimiter is looked for, and never comes back in the body, so
/// a deck saved by an editor that writes a BOM is not silently treated as one without front matter.
const BOM: char = '\u{feff}';

/// The seven front matter fields of AAP 0.4.4, in the order that table lists them.
///
/// [`FrontMatter`] carries these and no others, and a block key outside this set is D-6. Keys inside
/// `revealjs` are not listed because that map is deliberately open — every reveal.js option passes
/// through to `Reveal.initialize` untouched (AAP 0.9.2).
pub const FRONT_MATTER_KEYS: [&str; 7] = [
    "title",
    "theme",
    "highlight_theme",
    "revealjs",
    "separator",
    "separator_vertical",
    "separator_notes",
];

/// The YAML block a deck may carry above its Markdown (AAP 0.4.4, FR-4).
///
/// Every field is optional, and `None` — or an empty `revealjs` map — means "inherit the config"
/// (AAP 0.4.5). A value that is present is the value used, with one exception: a blank `title`
/// counts as absent, so the title chain of [`deck_title`] continues to the first `# ` heading and
/// then to the file stem, while a non-blank `title` is the title exactly as written, padding
/// included. A blank `theme` is not that exception: the block wrote a value, so this module
/// resolves it as the blank name and the config's theme does not apply. Both theme fields leave
/// here exactly as resolved, blank included, and are decided at the page:
/// [`DeckSettings::with_bundled_themes`] replaces a name the vendored payload does not carry —
/// a blank one among them — with the built-in default, because the page turns that name into a
/// stylesheet link the payload has to carry; D-8 and D-9 have already reported the value the
/// author wrote (AAP 0.4.4, 0.4.6, 0.4.7).
///
/// A field the block writes with a value of another type is D-4 rather than a coerced value: the
/// six string fields go through `schema::strict_optional_string`, so `theme: 5` names the field and
/// the line in the deck instead of reaching the page as the theme `5` (AAP 0.4.4, 0.4.7). One of
/// those six fields written with no value at all is `None`, which inherits; the `map` field is the
/// exception its own doc comment states.
///
/// Unknown keys are not rejected — the struct denies no unknown field, unlike upstream, which
/// refuses them outright (AAP 0.3.1, DR-17). They are collected into [`FrontMatter::unknown_keys`]
/// so that `crate::builder::render` can report each as the D-6 warning rather than dropping it.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FrontMatter {
    /// The deck's title, used by the index and the page `<title>`. Absent means the title chain of
    /// [`deck_title`] applies.
    #[serde(default, deserialize_with = "strict_optional_string")]
    pub title: Option<String>,

    /// reveal.js theme for this deck, overriding `slides.theme` (AAP 0.4.5).
    #[serde(default, deserialize_with = "strict_optional_string")]
    pub theme: Option<String>,

    /// highlight.js theme for this deck, overriding `slides.highlight_theme` (AAP 0.4.5).
    #[serde(default, deserialize_with = "strict_optional_string")]
    pub highlight_theme: Option<String>,

    /// reveal.js options merged over the config's map for this deck, deepest value winning
    /// (AAP 0.4.5).
    ///
    /// AAP 0.9.2 types the field a `map`, so a value that is not a mapping is D-4 naming the field
    /// and the line in the deck rather than an absent field that inherits. That covers both null
    /// spellings — `revealjs: null` and a `revealjs:` left with no value at all — which
    /// `schema::strict_map` refuses; the config file's `revealjs` key refuses the same nulls the same
    /// way, as D-3 (AAP 0.4.4, 0.4.7).
    #[serde(default, deserialize_with = "strict_map")]
    pub revealjs: RevealjsMap,

    /// Horizontal slide separator, overriding `slides.separator`.
    #[serde(default, deserialize_with = "strict_optional_string")]
    pub separator: Option<String>,

    /// Vertical slide separator, overriding `slides.separator_vertical`.
    #[serde(default, deserialize_with = "strict_optional_string")]
    pub separator_vertical: Option<String>,

    /// Speaker-notes separator, overriding `slides.separator_notes`.
    #[serde(default, deserialize_with = "strict_optional_string")]
    pub separator_notes: Option<String>,

    /// The block's keys that are not among [`FRONT_MATTER_KEYS`], in document order.
    ///
    /// Serde never fills this and [`FrontMatter::default`] leaves it empty, because producing it
    /// needs the untyped document as well as the typed one: [`split_front_matter`] parses the block
    /// twice and records what the typed parse had to ignore, and `crate::builder::render` turns each
    /// entry into the D-6 warning (`unknown front matter key '<key>' in <deck file>`).
    #[serde(skip)]
    pub unknown_keys: Vec<String>,
}

/// A front matter block that is not the YAML [`FrontMatter`] describes (AAP 0.4.7, D-4).
///
/// It carries the two facts D-4 states — the line, already absolute in the deck file, and the
/// parser's own description of the problem — and leaves the deck's name to the caller, because
/// [`split_front_matter`] is not told it. [`split_front_matter_in`] is the form that has the path
/// and returns the finished diagnostic; the [`fmt::Display`] implementation below is only what a
/// caller that lost the type sees, so it names the fault without naming a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontMatterError {
    /// 1-based line of the fault, absolute in the deck file.
    pub line: usize,

    /// The parser's description of the fault, without the trailing ` at line N column M` that the
    /// line above already states.
    pub detail: String,
}

impl fmt::Display for FrontMatterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "invalid YAML in front matter at line {}: {}",
            self.line, self.detail
        )
    }
}

impl std::error::Error for FrontMatterError {}

/// Splits a deck into its optional front matter and the Markdown body that follows it (FR-4).
///
/// A leading UTF-8 byte order mark is stripped first. The block opens when the deck's first line is
/// exactly `---` once trailing whitespace — a `\r` included — is ignored, and closes at the next
/// subsequent line that is exactly `---` the same way. A deck whose first line is not a delimiter,
/// or whose delimiter never closes, has no front matter and comes back unchanged apart from that
/// byte order mark, which is not an error: the tool has no diagnostic for a stray `---` and D-4 is
/// reserved for a block that is present but does not parse.
///
/// When a block is found, the body is everything after the closing delimiter's line ending, byte for
/// byte. Nothing in it is normalised, so a `\r\n` deck stays a `\r\n` deck and a deck that mixes the
/// two keeps the mixture (SC-7).
///
/// The returned front matter records, in [`FrontMatter::unknown_keys`], every block key outside
/// [`FRONT_MATTER_KEYS`]; the caller reports them as D-6, which is a warning rather than the failure
/// this function returns.
///
/// # Errors
///
/// Returns an [`anyhow::Error`] whose source is a [`FrontMatterError`] when the block is present and
/// is not valid YAML, or holds a field of the wrong type. Callers that have the deck's path should
/// call [`split_front_matter_in`] instead, which turns the same fault into D-4 naming the deck.
pub fn split_front_matter(text: &str) -> anyhow::Result<(Option<FrontMatter>, String)> {
    let text = text.strip_prefix(BOM).unwrap_or(text);

    let Some((opening, opening_next)) = line_at(text, 0) else {
        return Ok((None, String::new()));
    };
    if !is_delimiter(opening) {
        return Ok((None, text.to_owned()));
    }
    // An opening `---` with nothing after it has no closing delimiter to find, so this deck has no
    // front matter rather than an empty one.
    let Some(mut cursor) = opening_next else {
        return Ok((None, text.to_owned()));
    };

    let block_start = cursor;
    while let Some((line, line_next)) = line_at(text, cursor) {
        if is_delimiter(line) {
            let block = trim_line_ending(&text[block_start..cursor]);
            let front_matter = parse_block(block)?;
            let body = line_next.map_or_else(String::new, |start| text[start..].to_owned());
            return Ok((Some(front_matter), body));
        }
        match line_next {
            Some(start) => cursor = start,
            None => break,
        }
    }

    Ok((None, text.to_owned()))
}

/// Splits a deck as [`split_front_matter`] does, reporting a fault as D-4 naming the deck (FR-4).
///
/// This is the form `crate::builder::render` calls: the deck's path is what D-4's message opens
/// with (`invalid YAML in <deck> at line <n>: <detail>`), and the line it reports is absolute in the
/// deck file rather than in the block, so a reader can open the file at that line. The plain
/// [`split_front_matter`] is for callers that have no path — the unit tests here, chiefly.
///
/// # Errors
///
/// Returns [`MkslidesError::InvalidFrontMatterYaml`] for a block that does not parse or holds a
/// field of the wrong type, and wraps any other fault [`split_front_matter`] reports.
pub fn split_front_matter_in(
    deck: &Path,
    text: &str,
) -> Result<(Option<FrontMatter>, String), MkslidesError> {
    match split_front_matter(text) {
        Ok(split) => Ok(split),
        Err(error) => {
            let located = error
                .downcast_ref::<FrontMatterError>()
                .map(|front_matter| (front_matter.line, front_matter.detail.clone()));
            match located {
                Some((line, detail)) => Err(MkslidesError::InvalidFrontMatterYaml {
                    deck: deck.to_path_buf(),
                    line,
                    detail,
                }),
                // The splitter reports nothing else today; carrying an unexpected fault through
                // unchanged keeps this wrapper from inventing a row of AAP 0.4.7 for it.
                None => Err(MkslidesError::Other(error)),
            }
        }
    }
}

/// Returns the deck's title: front matter, then first heading, then file stem (FR-6, AAP 0.4.5).
///
/// The chain is exactly the one AAP 0.4.5 states, and it ends in the file stem so that every deck
/// has a title. A `title` in the front matter wins whenever the key is present and not blank, used
/// as written: it is not trimmed. Otherwise the first line of `body` that starts with `# ` supplies
/// the title, its text after the marker trimmed, and a later heading is never considered — the one
/// `# ` line is what the contract designates. Otherwise the deck's file name without its extension
/// (`sub/deck.md` gives `deck`). `body` must be the body [`split_front_matter`] returned, so the
/// heading search never sees the block.
///
/// A step that yields nothing after trimming is not a title: the chain continues instead of ending
/// on the blank, so a blank `title` or a `# ` line with nothing after it reaches the file stem. That
/// last step is what keeps the deck usable — a blank would otherwise reach the index as an anchor
/// with no text, no accessible name and no clickable pixel, and the deck page as an empty
/// `<title>`.
///
/// A path with no file stem — it names a root, or ends in `..` — yields the empty string rather than
/// a panic, and the leading `# ` marker is never part of the result.
pub fn deck_title(front_matter: &FrontMatter, body: &str, deck: &Path) -> String {
    let front_matter_title = front_matter
        .title
        .as_deref()
        .filter(|title| !title.trim().is_empty());
    if let Some(title) = front_matter_title {
        return title.to_owned();
    }

    let heading = body
        .lines()
        .find_map(|line| line.strip_prefix("# "))
        .map(str::trim)
        .filter(|heading| !heading.is_empty());
    if let Some(heading) = heading {
        return heading.to_owned();
    }

    deck.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The settings one deck page is rendered with: the merged view of AAP 0.4.5 (AAP 0.9.2).
///
/// Every `slides.*` value a deck may override has its resolved value here, together with the merged
/// `revealjs` map and the `base` prefix the page's relative links start with. The deck's source and
/// output paths are not here: `crate::builder::discover` already carries them in its `Deck`, and a
/// second copy would be a second source of truth for the one fact that decides where a page is
/// written.
#[derive(Debug, Clone, PartialEq)]
pub struct DeckSettings {
    /// The resolved title: the chain of [`deck_title`] once [`resolve_deck_settings`] has run, and
    /// the front matter's own `title` — possibly empty — straight from [`effective_settings`].
    pub title: String,

    /// reveal.js theme name under `revealjs/dist/theme/`, without `.css`.
    pub theme: String,

    /// highlight.js theme name under `revealjs/plugin/highlight/`, without `.css`.
    pub highlight_theme: String,

    /// Horizontal slide separator, emitted as `data-separator`.
    pub separator: String,

    /// Vertical slide separator, emitted as `data-separator-vertical`.
    pub separator_vertical: String,

    /// Speaker-notes separator, emitted as `data-separator-notes`.
    pub separator_notes: String,

    /// The config's `revealjs` map with this deck's front matter merged over it, ready to be
    /// serialised into `Reveal.initialize` (AAP 0.9.3).
    pub revealjs: RevealjsMap,

    /// The page-relative prefix every link on the page starts with: empty at the site root, else one
    /// `../` per directory level and always ending in `/` (AAP 0.9.3).
    ///
    /// [`effective_settings`] leaves it empty because only the builder knows how deep the page sits;
    /// [`DeckSettings::with_base`] is how the renderer sets the computed value.
    base: String,
}

impl DeckSettings {
    /// The page-relative prefix every link on this page starts with (AAP 0.9.3), set only through
    /// [`DeckSettings::with_base`].
    pub fn base(&self) -> &str {
        &self.base
    }

    /// Returns these settings with `base` replaced by the caller's computed prefix.
    ///
    /// The builder computes it from the page's output path — empty at the site root, one `../` per
    /// directory level otherwise — and passes it here rather than having this module guess at a
    /// layout it does not own.
    ///
    /// `base` is private, so outside this module this setter is the only way the value is set, and
    /// [`effective_settings`] — the one producer inside the module — only ever starts it empty. The
    /// shape is asserted here in a debug build ([`is_page_prefix`]) and nowhere unconditionally: a
    /// release build stores whatever it is given.
    ///
    /// The shape is load-bearing because the default deck template writes `base` into a JavaScript
    /// string literal as a safe string, so the auto-escaping that protects every ordinary value on
    /// a page does not apply to it, and a quote, a backslash, a `<` or a line terminator in the
    /// value would end that literal and run as script. AAP 0.9.3's shape — `""` at the site root,
    /// else one `"../"` per directory level, always ending in `/` — is what keeps the emission safe.
    pub fn with_base(mut self, base: impl Into<String>) -> Self {
        let base = base.into();
        debug_assert!(
            is_page_prefix(&base),
            "base must be \"\" or one \"../\" per directory level (AAP 0.9.3): {base:?}"
        );
        self.base = base;
        self
    }

    /// Returns these settings with a `theme` or `highlight_theme` that the payload does not carry
    /// replaced by its built-in default (AAP 0.4.4, 0.4.6, 0.4.7).
    ///
    /// Both names become the last segment of a page-relative URL inside the vendored payload —
    /// `revealjs/dist/theme/<theme>.css` and `revealjs/plugin/highlight/<highlight_theme>.css` — and
    /// the site's payload is a copy of that tree, so the only value that names a stylesheet the site
    /// actually carries is one of the bundled stems: `themes` and `highlight_themes` are
    /// `crate::assets::available_themes` and `crate::assets::available_highlight_themes`, read from
    /// the embedded tree. A value outside those sets is a link the browser fails to load, and a page
    /// whose theme link failed renders with no theme at all — the dead stylesheet link AAP 0.2.2
    /// names as a pitfall and the reason AAP 0.9.4 requires every deck page to show its theme applied
    /// — so the page links the built-in default instead, which is one of those stems by construction
    /// (AAP 0.4.4; pinned by the `crate::assets` unit tests that compare the probed sets with the
    /// stylesheets the embedded tree carries).
    ///
    /// That single membership test also covers every value a URL could be talked out of naming a
    /// bundled stylesheet: a name carrying `/` or `\` climbs out of the theme directory, a NUL byte
    /// has no place in a URL at all, and a `%` can be decoded into a separator before a file-URL
    /// resolution — `%2e%2e%2f%2e%2e%2fx` and `a%5cb` both name a file outside the directory without
    /// carrying a separator — while a blank name, `.` and `..` name no stylesheet anywhere. None of
    /// them is a bundled stem, so none of them survives, and the emitted URL can only ever be one of
    /// the payload's own names.
    ///
    /// D-8 and D-9 have already reported an unbundled value as the author wrote it, and callers clamp
    /// after they do, so the warning keeps naming that value (AAP 0.4.7). A bundled name is left
    /// exactly as resolved, whichever layer supplied it (AAP 0.4.5).
    pub fn with_bundled_themes(mut self, themes: &[&str], highlight_themes: &[&str]) -> Self {
        if !themes.contains(&self.theme.as_str()) {
            self.theme = schema::DEFAULT_THEME.to_owned();
        }
        if !highlight_themes.contains(&self.highlight_theme.as_str()) {
            self.highlight_theme = schema::DEFAULT_HIGHLIGHT_THEME.to_owned();
        }
        self
    }
}

/// Whether `base` is a page prefix of the shape AAP 0.9.3 defines: `""` at the site root, else an
/// exact repetition of `"../"`.
///
/// [`DeckSettings::with_base`] asserts this in a debug build, and its doc states why the shape is
/// load-bearing for the deck template rather than for this module.
fn is_page_prefix(base: &str) -> bool {
    let mut rest = base;
    while let Some(tail) = rest.strip_prefix("../") {
        rest = tail;
    }
    rest.is_empty()
}

/// Resolves one deck's `theme`, `highlight_theme`, separators and `revealjs` (AAP 0.4.5).
///
/// Precedence is front matter over config file over built-in default, and the `slides.*` values are
/// already defaulted by `crate::config::schema`, so each of them collapses to two layers here: the
/// front matter's value when it has one, else the config's. `revealjs` starts from the config's map —
/// itself already merged over the built-in `{history: true}` — and this deck's map is deep-merged
/// over it, so a key the deck sets never drops the keys it does not mention.
///
/// `title` is the front matter's `title` as written, empty when absent: the full chain of FR-6 needs
/// the body and the path, so a caller that wants it calls [`resolve_deck_settings`] or [`deck_title`]
/// instead. `index.title`, the two templates, `slides.favicon` and `plugins` have no front matter
/// override at all — they belong to the site rather than to one deck (AAP 0.4.5) — which is why none
/// of them appears among [`DeckSettings`]' inheritable fields.
pub fn effective_settings(config: &Config, front_matter: &FrontMatter) -> DeckSettings {
    let mut revealjs = config.revealjs.clone();
    merge_revealjs(&mut revealjs, &front_matter.revealjs);

    DeckSettings {
        title: front_matter.title.clone().unwrap_or_default(),
        theme: inherit(&front_matter.theme, &config.slides.theme),
        highlight_theme: inherit(
            &front_matter.highlight_theme,
            &config.slides.highlight_theme,
        ),
        separator: inherit(&front_matter.separator, &config.slides.separator),
        separator_vertical: inherit(
            &front_matter.separator_vertical,
            &config.slides.separator_vertical,
        ),
        separator_notes: inherit(
            &front_matter.separator_notes,
            &config.slides.separator_notes,
        ),
        revealjs,
        base: String::new(),
    }
}

/// Resolves one deck's settings and completes the title chain (AAP 0.4.5, FR-6).
///
/// This is [`effective_settings`] with its `title` filled by [`deck_title`], so it is the call a
/// renderer makes when it has the body in hand: front matter `title`, else the first `# ` heading,
/// else the file stem. `body` must be the body [`split_front_matter`] returned, with the front
/// matter block already removed.
pub fn resolve_deck_settings(
    config: &Config,
    front_matter: &FrontMatter,
    body: &str,
    deck: &Path,
) -> DeckSettings {
    let mut settings = effective_settings(config, front_matter);
    settings.title = deck_title(front_matter, body, deck);
    settings
}

/// Returns the front matter value when it has one, else the config's (AAP 0.4.5).
fn inherit(over: &Option<String>, fallback: &str) -> String {
    over.clone().unwrap_or_else(|| fallback.to_owned())
}

/// Whether `line` is a front matter delimiter (AAP 0.4.4).
///
/// Trailing whitespace is ignored so that `---` followed by a stray `\r` — the second half of a CRLF
/// line ending — or by spaces still delimits the block. Leading whitespace is not ignored: a line
/// the author indented is Markdown, not a delimiter.
fn is_delimiter(line: &str) -> bool {
    line.trim_end() == DELIMITER
}

/// Returns the line that starts at byte `start`, without its `\n`, and where the next one starts.
///
/// The second element is `None` when the line is the last one in `text`, which is what lets a caller
/// tell "no line ending follows" from "an empty line follows". `start` at or past the end of `text`
/// names no line and yields `None`; the `\r` of a CRLF ending is left in place, because deciding
/// whether it is whitespace is [`is_delimiter`]'s and [`trim_line_ending`]'s business.
fn line_at(text: &str, start: usize) -> Option<(&str, Option<usize>)> {
    let rest = text.get(start..)?;
    if rest.is_empty() {
        return None;
    }
    Some(match rest.find('\n') {
        Some(index) => (&rest[..index], Some(start + index + 1)),
        None => (rest, None),
    })
}

/// Removes one line ending — `\n` or `\r\n` — from the end of `text`.
///
/// Only the block between the delimiters goes through this, to keep the YAML handed to the parser
/// free of the delimiter's own line ending. The body is never touched by it.
fn trim_line_ending(text: &str) -> &str {
    let text = text.strip_suffix('\n').unwrap_or(text);
    text.strip_suffix('\r').unwrap_or(text)
}

/// Parses the text between the delimiters into [`FrontMatter`] plus its unknown keys (D-4, D-6).
///
/// The typed parse is the authority on validity, so it runs first and its fault becomes the D-4
/// detail. The second, untyped parse cannot fail once that one succeeded, and exists only to say
/// which keys the typed parse had to ignore.
fn parse_block(block: &str) -> anyhow::Result<FrontMatter> {
    let mut front_matter: FrontMatter =
        serde_yaml_ng::from_str(block).map_err(|error| anyhow::Error::new(locate_error(&error)))?;
    let document: Value =
        serde_yaml_ng::from_str(block).map_err(|error| anyhow::Error::new(locate_error(&error)))?;
    front_matter.unknown_keys = unknown_front_matter_keys(&document);
    Ok(front_matter)
}

/// Turns a parser error into the D-4 payload, with the line made absolute in the deck file.
///
/// The block starts on deck line 2 — line 1 is the opening `---` — while the parser counts from 1
/// inside the block, so the offset is a single `+ 1`. An error that carries no location at all is
/// reported at line 1, the opening delimiter, rather than panicking on the missing position.
fn locate_error(error: &serde_yaml_ng::Error) -> FrontMatterError {
    let line = error.location().map_or(1, |location| location.line() + 1);
    FrontMatterError {
        line,
        detail: strip_location_suffix(&error.to_string()),
    }
}

/// Removes the trailing ` at line N column M` from a parser message.
///
/// D-4 states the line once, before the detail, so the copy the parser appends to a typed value's
/// message would repeat it. Messages that carry no such suffix — a syntax error's, for instance —
/// are returned trimmed and otherwise untouched, so nothing the parser said is lost.
fn strip_location_suffix(message: &str) -> String {
    const MARKER: &str = " at line ";

    let message = message.trim_end();
    let Some(index) = message.rfind(MARKER) else {
        return message.to_owned();
    };
    let tail = &message[index + MARKER.len()..];
    let Some((line, column)) = tail.split_once(" column ") else {
        return message.to_owned();
    };
    if !is_digits(line) || !is_digits(column) {
        return message.to_owned();
    }
    message[..index].trim_end().to_owned()
}

/// Whether `text` is a non-empty run of ASCII digits, the shape of a parser position.
fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// Collects the top-level keys of a block that [`FRONT_MATTER_KEYS`] does not list (D-6).
///
/// Only the block's own keys are walked, so any key inside `revealjs` is valid by construction. A
/// key the block does not spell as a string is as far outside the contract as an unrecognised name
/// is — the typed parse takes it as an unknown field and the key takes no part in the deck's
/// settings — so it is reported too, named by its own spelling ([`spell_value`]): `1`, `true`,
/// `null`. D-6 stays a warning for it, because DR-17 makes no unknown key a hard error. A key the
/// typed parse cannot take at all — a sequence or a mapping key — is already D-4 by the time this
/// runs, and a document that is not a mapping yields nothing here for the same reason.
fn unknown_front_matter_keys(document: &Value) -> Vec<String> {
    let Some(mapping) = document.as_mapping() else {
        return Vec::new();
    };

    let mut unknown = Vec::new();
    for key in mapping.keys() {
        let Some(name) = key.as_str() else {
            // A key the block does not spell as a string is outside the contract too, and the
            // typed parse takes it as an unknown field without a word, so the walk is the only
            // place D-6 can name it.
            unknown.push(spell_value(key));
            continue;
        };
        if !FRONT_MATTER_KEYS.contains(&name) {
            unknown.push(name.to_owned());
        }
    }
    unknown
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Parses a configuration document the way `crate::config` does for its typed half.
    fn config_from(document: &str) -> Config {
        serde_yaml_ng::from_str(document)
            .expect("the document should deserialize as a configuration")
    }

    /// Parses `block` as the front matter of a deck, through the plain splitter.
    fn front_matter_from(block: &str) -> FrontMatter {
        let deck = format!("---\n{block}---\n");
        split_front_matter(&deck)
            .expect("the block should parse")
            .0
            .expect("the block should be front matter")
    }

    /// Returns the [`FrontMatterError`] a split failed with.
    fn split_error(text: &str) -> FrontMatterError {
        let error = split_front_matter(text).expect_err("the block should not parse");
        error
            .downcast::<FrontMatterError>()
            .expect("the fault should be a located front matter error")
    }

    #[test]
    fn a_byte_order_mark_is_stripped_before_the_block_is_looked_for() {
        let (front_matter, body) =
            split_front_matter("\u{feff}---\ntitle: T\n---\n# Heading\n").expect("the deck parses");

        let front_matter = front_matter.expect("the block should be found behind the mark");
        assert_eq!(front_matter.title.as_deref(), Some("T"));
        assert_eq!(body, "# Heading\n");
        assert!(!body.contains(BOM), "the body carries the byte order mark");
    }

    #[test]
    fn a_byte_order_mark_on_a_deck_without_front_matter_is_still_stripped() {
        let (front_matter, body) =
            split_front_matter("\u{feff}# Heading\n").expect("a plain deck parses");

        assert!(front_matter.is_none());
        assert_eq!(body, "# Heading\n");
    }

    #[test]
    fn a_deck_without_front_matter_comes_back_byte_for_byte() {
        for text in [
            "",
            "# Heading\n\nbody\n",
            "# Heading\n\n---\n\nafter a rule\n",
            "intro\n---\ntitle: T\n---\n",
            "---\n",
            "---\ntitle: T\n",
            " ----\ntitle: T\n---\n",
        ] {
            let (front_matter, body) =
                split_front_matter(text).expect("a deck without a block never fails");
            assert!(front_matter.is_none(), "{text:?} was read as front matter");
            assert_eq!(body, text, "{text:?} was rewritten");
        }
    }

    #[test]
    fn the_block_is_parsed_and_removed_from_the_body() {
        let (front_matter, body) =
            split_front_matter("---\ntitle: T\n---\n# Heading\n\nbody\n").expect("the deck parses");

        let front_matter = front_matter.expect("the deck has a block");
        assert_eq!(front_matter.title.as_deref(), Some("T"));
        assert!(front_matter.unknown_keys.is_empty());
        assert_eq!(body, "# Heading\n\nbody\n");
        assert!(body.starts_with("# Heading"));
    }

    #[test]
    fn an_empty_block_is_valid_front_matter() {
        for text in ["---\n---\n# Heading\n", "---\n   \n---\n# Heading\n"] {
            let (front_matter, body) = split_front_matter(text).expect("an empty block parses");
            assert_eq!(front_matter, Some(FrontMatter::default()), "{text:?}");
            assert_eq!(body, "# Heading\n", "{text:?}");
        }
    }

    #[test]
    fn delimiters_tolerate_trailing_whitespace_and_a_carriage_return() {
        let (front_matter, body) =
            split_front_matter("---  \ntitle: T\n---\t\r\n# Heading\n").expect("the deck parses");

        assert_eq!(
            front_matter
                .expect("the block should be found")
                .title
                .as_deref(),
            Some("T")
        );
        assert_eq!(body, "# Heading\n");
    }

    #[test]
    fn crlf_line_endings_survive_the_split() {
        let text = "---\r\ntitle: T\r\n---\r\n# Heading\r\n\r\nbody\r\n";
        let (front_matter, body) = split_front_matter(text).expect("the deck parses");

        assert_eq!(
            front_matter
                .expect("the block should be found")
                .title
                .as_deref(),
            Some("T")
        );
        assert_eq!(body.as_bytes(), b"# Heading\r\n\r\nbody\r\n");
        assert!(
            !body.replace("\r\n", "").contains('\n'),
            "{body:?} holds a normalised line ending"
        );
    }

    #[test]
    fn mixed_line_endings_after_the_block_are_preserved() {
        let (_, body) = split_front_matter("---\r\ntitle: T\r\n---\n# Heading\n\nbody\r\n")
            .expect("the deck parses");

        assert_eq!(body.as_bytes(), b"# Heading\n\nbody\r\n");
    }

    #[test]
    fn a_field_of_the_wrong_type_reports_the_deck_line_of_the_block() {
        let error = split_error("---\ntitle: [1, 2]\n---\n# Heading\n");

        assert_eq!(error.line, 2, "the block's first YAML line is deck line 2");
        assert_eq!(
            error.detail,
            "title: invalid type: sequence, expected a string or null"
        );
    }

    #[test]
    fn a_field_that_is_not_a_string_is_refused_and_a_null_field_inherits() {
        // AAP 0.4.4 declares the six string fields `string`; AAP 0.4.7 makes a field of the wrong
        // type D-4, naming the field and the line in the deck. Only a string or null is admitted:
        // a null field is absent, and an absent field inherits the config value (AAP 0.4.5).
        let cases = [
            (
                "---\ntheme: 5\n---\n",
                "theme: invalid type: integer `5`, expected a string or null",
            ),
            (
                "---\ntitle: 7\n---\n",
                "title: invalid type: integer `7`, expected a string or null",
            ),
            (
                "---\ntitle: T\nhighlight_theme: true\n---\n",
                "highlight_theme: invalid type: boolean `true`, expected a string or null",
            ),
            (
                "---\nseparator: 1.5\n---\n",
                "separator: invalid type: floating point `1.5`, expected a string or null",
            ),
        ];
        for (deck, expected) in cases {
            let error = split_error(deck);
            assert_eq!(error.detail, expected, "{deck:?}");
        }

        let front_matter = front_matter_from("theme:\ntitle: \"7\"\n");
        assert_eq!(
            front_matter.theme, None,
            "a null field is absent and inherits the config value"
        );
        assert_eq!(
            front_matter.title.as_deref(),
            Some("7"),
            "a quoted scalar is the string it spells"
        );
    }

    #[test]
    fn revealjs_that_is_not_a_mapping_is_refused_in_both_null_spellings() {
        // AAP 0.9.2 types the field a `map`, so a null — spelled outright, or by writing the key with
        // no value at all — is D-4 naming the field and the line in the deck rather than an absent
        // field that inherits (AAP 0.4.4, 0.4.7). The config key refuses the same null as D-3.
        for deck in ["---\nrevealjs: null\n---\n", "---\nrevealjs:\n---\n"] {
            let error = split_error(deck);
            assert_eq!(error.line, 2, "{deck:?} fails on the field's own line");
            assert_eq!(
                error.detail, "revealjs: invalid type: unit value, expected a map",
                "{deck:?}"
            );
        }

        // A mapping is what the field does admit, and it merges key by key over the config's map.
        let front_matter = front_matter_from("revealjs:\n  history: false\n");
        assert_eq!(front_matter.revealjs.len(), 1);
        assert_eq!(front_matter.revealjs["history"], json!(false));
    }

    #[test]
    fn a_fault_on_a_later_block_line_carries_the_offset() {
        let error = split_error("---\ntitle: T\ntheme: [1, 2]\n---\n");

        assert_eq!(error.line, 3, "the block's second YAML line is deck line 3");
        assert_eq!(
            error.detail,
            "theme: invalid type: sequence, expected a string or null"
        );
    }

    #[test]
    fn a_yaml_syntax_error_reports_the_line_it_was_found_on() {
        let error = split_error("---\n: bad\n---\n");

        assert_eq!(error.line, 2);
        assert_eq!(
            error.detail,
            "did not find expected key, while parsing a block mapping"
        );
    }

    #[test]
    fn a_block_that_is_not_a_mapping_is_an_error() {
        let error = split_error("---\n- a\n- b\n---\n");

        assert_eq!(error.line, 2);
        assert!(
            error.detail.contains("expected struct FrontMatter"),
            "{}",
            error.detail
        );
    }

    #[test]
    fn split_front_matter_in_names_the_deck_it_failed_on() {
        let error = split_front_matter_in(Path::new("sub/c.md"), "---\ntitle: [1, 2]\n---\n")
            .expect_err("the block should not parse");

        assert_eq!(
            error.to_string(),
            "invalid YAML in sub/c.md at line 2: title: invalid type: sequence, expected a string or \
             null"
        );
        assert!(!error.is_strict_warning());
        assert_eq!(error.exit_code(), 1);
    }

    #[test]
    fn split_front_matter_in_passes_a_valid_deck_through() {
        let (front_matter, body) = split_front_matter_in(
            Path::new("sub/c.md"),
            "---\ntheme: dracula\n---\n# Heading\n",
        )
        .expect("the deck parses");

        assert_eq!(
            front_matter.expect("the deck has a block").theme.as_deref(),
            Some("dracula")
        );
        assert_eq!(body, "# Heading\n");
    }

    #[test]
    fn unknown_keys_are_the_block_keys_the_contract_does_not_define() {
        let front_matter = front_matter_from(
            "title: T\ntheme: dracula\nhighlight_theme: zenburn\nseparator: a\n\
             separator_vertical: b\nseparator_notes: c\nrevealjs:\n  history: false\nbogus: 1\n\
             1: x\ntrue: y\nnull: z\n",
        );

        // A key the block does not spell as a string is outside the contract the same way an
        // unrecognised name is, so it is reported by its own spelling, in document order (D-6).
        assert_eq!(
            front_matter.unknown_keys,
            vec![
                "bogus".to_owned(),
                "1".to_owned(),
                "true".to_owned(),
                "null".to_owned()
            ]
        );
        assert_eq!(front_matter.theme.as_deref(), Some("dracula"));
    }

    #[test]
    fn keys_inside_revealjs_are_never_reported() {
        let front_matter = front_matter_from(
            "revealjs:\n  history: false\n  transition: none\n  katex:\n    throwOnError: true\n",
        );

        assert!(front_matter.unknown_keys.is_empty());
        assert_eq!(front_matter.revealjs.len(), 3);
    }

    #[test]
    fn deck_title_prefers_the_front_matter_then_the_heading_then_the_file_stem() {
        let deck = Path::new("sub/deck.md");
        let cases: [(Option<&str>, &str, &str); 9] = [
            (Some("Front matter"), "# Heading\n", "Front matter"),
            (None, "intro\n\n# Heading\n\n# Second\n", "Heading"),
            (None, "no heading at all\n", "deck"),
            (None, "# \n\n# Real\n", "deck"),
            (Some("   "), "no heading at all\n", "deck"),
            (Some("  padded  "), "# Heading\n", "  padded  "),
            (None, "# \n", "deck"),
            (Some(""), "# Heading\n", "Heading"),
            (Some("   "), "# Real\n", "Real"),
        ];

        for (title, body, expected) in cases {
            let front_matter = FrontMatter {
                title: title.map(str::to_owned),
                ..FrontMatter::default()
            };
            let resolved = deck_title(&front_matter, body, deck);
            assert_eq!(resolved, expected, "{title:?} with {body:?}");
            assert!(!resolved.starts_with('#'), "{resolved:?} keeps the marker");
        }
    }

    #[test]
    fn a_deck_without_front_matter_inherits_every_config_value() {
        let config = config_from("slides:\n  theme: white\n");
        let settings = effective_settings(&config, &FrontMatter::default());

        assert_eq!(settings.title, "");
        assert_eq!(settings.theme, "white");
        assert_eq!(settings.highlight_theme, "monokai");
        assert_eq!(settings.separator, r"^\r?\n---\r?\n$");
        assert_eq!(settings.separator_vertical, r"^\r?\n--\r?\n$");
        assert_eq!(settings.separator_notes, r"^Notes?:");
        assert_eq!(settings.revealjs, config.revealjs);
        assert_eq!(settings.base, "");
    }

    #[test]
    fn front_matter_overrides_the_config_and_absent_fields_inherit_it() {
        let config = config_from(
            "slides:\n  theme: white\n  highlight_theme: zenburn\n  separator: ^CONFIGSEP$\n",
        );
        let front_matter = front_matter_from("theme: dracula\nseparator_notes: ^NOTES$\n");

        let settings = effective_settings(&config, &front_matter);

        assert_eq!(settings.theme, "dracula");
        assert_eq!(settings.highlight_theme, "zenburn");
        assert_eq!(settings.separator, "^CONFIGSEP$");
        assert_eq!(settings.separator_vertical, r"^\r?\n--\r?\n$");
        assert_eq!(settings.separator_notes, "^NOTES$");
    }

    #[test]
    fn revealjs_merges_the_front_matter_over_the_config() {
        let config = config_from("revealjs:\n  transition: none\n");
        let front_matter = front_matter_from("revealjs:\n  history: false\n");

        let settings = effective_settings(&config, &front_matter);

        assert_eq!(
            serde_json::Value::Object(settings.revealjs),
            json!({"history": false, "transition": "none"})
        );
    }

    #[test]
    fn nested_revealjs_maps_merge_key_by_key() {
        let config =
            config_from("revealjs:\n  katex:\n    local: ./katex\n    throwOnError: false\n");
        let front_matter = front_matter_from("revealjs:\n  katex:\n    throwOnError: true\n");

        let settings = effective_settings(&config, &front_matter);

        assert_eq!(
            settings.revealjs["katex"],
            json!({"local": "./katex", "throwOnError": true})
        );
    }

    #[test]
    fn a_front_matter_list_replaces_a_config_object() {
        let config = config_from("revealjs:\n  transition:\n    speed: fast\n");
        let front_matter = front_matter_from("revealjs:\n  transition:\n    - none\n");

        let settings = effective_settings(&config, &front_matter);

        assert_eq!(settings.revealjs["transition"], json!(["none"]));
    }

    #[test]
    fn resolve_deck_settings_completes_the_title_chain() {
        let config = Config::default();
        let front_matter = FrontMatter::default();

        let settings = resolve_deck_settings(
            &config,
            &front_matter,
            "# From the heading\n",
            Path::new("deck.md"),
        );

        assert_eq!(settings.title, "From the heading");
        assert_eq!(
            resolve_deck_settings(&config, &front_matter, "no heading\n", Path::new("deck.md"))
                .title,
            "deck"
        );
        assert_eq!(
            resolve_deck_settings(
                &config,
                &FrontMatter {
                    title: Some("Front matter".to_owned()),
                    ..FrontMatter::default()
                },
                "no heading\n",
                Path::new("deck.md")
            )
            .title,
            "Front matter"
        );
    }

    #[test]
    fn base_is_empty_until_the_renderer_sets_it() {
        let settings = effective_settings(&Config::default(), &FrontMatter::default());

        assert_eq!(settings.base, "");
        assert_eq!(settings.clone().with_base("").base, "");
        assert_eq!(settings.with_base("../../").base, "../../");
    }

    #[test]
    fn only_a_repetition_of_the_parent_prefix_is_a_page_prefix() {
        for accepted in ["", "../", "../../", "../../../"] {
            assert!(is_page_prefix(accepted), "{accepted:?} was refused");
        }
        for refused in ["..", "/", "./", "../..", "../x", "../ ../", "\u{2028}../"] {
            assert!(!is_page_prefix(refused), "{refused:?} was accepted");
        }
    }

    #[test]
    fn a_theme_name_that_is_not_bundled_falls_back_to_the_built_in_default() {
        // `true` marks a value the payload carries: the bundled sets below are the two names the
        // site would serve, so a value inside them is left byte for byte and anything else —
        // `notatheme`, a path separator, a NUL byte, a percent escape (which a file-URL-to-path
        // conversion may decode into a separator), a blank name, `.` or `..` — is replaced by the
        // built-in default, because the page would otherwise link a stylesheet the tool never wrote
        // (AAP 0.4.4, 0.4.7). `moon` and `monokai` are bundled in one set and not the other, which is
        // what keeps the two memberships separate rather than one list for both names.
        let themes = ["black", "moon"];
        let highlight_themes = ["monokai", "zenburn"];
        let cases: [(&str, bool, bool); 15] = [
            ("../../x", false, false),
            ("../x", false, false),
            ("a/b", false, false),
            (r"\etc\x", false, false),
            ("x\0y", false, false),
            ("%2e%2e%2f%2e%2e%2fx", false, false),
            ("..%2f", false, false),
            ("a%5cb", false, false),
            ("moon", true, false),
            ("monokai", false, true),
            ("black", true, false),
            ("notatheme", false, false),
            ("", false, false),
            (".", false, false),
            ("..", false, false),
        ];

        for (value, theme_is_bundled, highlight_theme_is_bundled) in cases {
            let front_matter = FrontMatter {
                theme: Some(value.to_owned()),
                highlight_theme: Some(value.to_owned()),
                ..FrontMatter::default()
            };
            let resolved = effective_settings(&Config::default(), &front_matter);
            let safe = resolved
                .clone()
                .with_bundled_themes(&themes, &highlight_themes);

            let theme = if theme_is_bundled {
                value
            } else {
                schema::DEFAULT_THEME
            };
            let highlight_theme = if highlight_theme_is_bundled {
                value
            } else {
                schema::DEFAULT_HIGHLIGHT_THEME
            };
            assert_eq!(safe.theme, theme, "theme {value:?}");
            assert_eq!(
                safe.highlight_theme, highlight_theme,
                "highlight_theme {value:?}"
            );

            // Only the two names the page links are touched; the rest of the merge stands.
            assert_eq!(safe.title, resolved.title);
            assert_eq!(safe.separator, resolved.separator);
            assert_eq!(safe.separator_vertical, resolved.separator_vertical);
            assert_eq!(safe.separator_notes, resolved.separator_notes);
            assert_eq!(safe.revealjs, resolved.revealjs);
            assert_eq!(safe.base, resolved.base);
        }
    }

    #[test]
    fn a_name_inherited_from_the_config_is_clamped_the_same_way() {
        let themes = ["black", "moon"];
        let highlight_themes = ["monokai", "zenburn"];

        let unbundled = config_from("slides:\n  theme: ../conf\n  highlight_theme: sub/conf\n");
        let clamped = effective_settings(&unbundled, &FrontMatter::default())
            .with_bundled_themes(&themes, &highlight_themes);
        assert_eq!(clamped.theme, schema::DEFAULT_THEME);
        assert_eq!(clamped.highlight_theme, schema::DEFAULT_HIGHLIGHT_THEME);

        let plain_config = config_from("slides:\n  theme: moon\n  highlight_theme: zenburn\n");
        let kept = effective_settings(&plain_config, &FrontMatter::default())
            .with_bundled_themes(&themes, &highlight_themes);
        assert_eq!(kept.theme, "moon");
        assert_eq!(kept.highlight_theme, "zenburn");
    }
}
