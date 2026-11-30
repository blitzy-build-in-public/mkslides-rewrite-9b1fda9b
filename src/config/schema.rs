//! The typed YAML configuration contract of `mkslides` (AAP 0.4.4, FR-3).
//!
//! [`Config`] mirrors the eleven configuration keys and [`Index`] and [`Slides`] their two
//! sections, [`PluginName`] is the closed plugin allowlist of AAP 0.4.4 together with the payload
//! paths and JavaScript globals AAP 0.9.3 needs, and [`unknown_config_keys`] performs the walk
//! behind the D-5 unknown-key warning.
//!
//! The declared type of every key is enforced rather than coerced: the `string` and `path or null`
//! keys of both sections go through the strict deserialisers below, and the `map` key (`revealjs`)
//! through the one that merges its value over the built-in default, so a value of another kind — a
//! null included — is D-3 carrying the line the parser reported (AAP 0.4.4, 0.4.7). A key the
//! document does not spell as a string is named by `spell_value`'s spelling of it, the same spelling
//! `config::mod` uses for a `plugins` entry that is not a name.
//!
//! Every built-in default lives here: [`Config::default`] is the value a key absent from both the
//! config file and a deck's front matter resolves to (AAP 0.4.5), and it equals the document `{}`.
//! The module reads no file, parses nothing and imports nothing from the rest of the crate —
//! locating and parsing the config file belong to `config::mod`, front matter to
//! `config::frontmatter` — so it compiles and tests on its own.
//!
//! Diagnostic wording is not here either. `src/error.rs` owns the exact text of D-5, D-7, D-8 and
//! D-9, and theme-name validation belongs to the builder against the embedded payload
//! (`src/assets.rs`); this module only reports *which* keys and plugin names are unknown.

use std::{
    fmt,
    path::{Path, PathBuf},
    str::FromStr,
};

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::map::Entry;

/// The `revealjs` option map, carried to `Reveal.initialize` untouched (AAP 0.9.2).
///
/// `src/builder/render.rs` renders this map into the template's `revealjs_config` with a single
/// [`serde_json::to_string`], which is why the map is `serde_json`'s: it is keyed by `String` and
/// holds `serde_json::Value`s that serialise as they are. `serde_yaml_ng::Mapping` is keyed by
/// `serde_yaml_ng::Value` instead, so it would force a key-by-key conversion before that
/// serialisation — a lossy step in a path whose whole job is to pass author options through
/// unchanged. AAP 0.9.2 admits either map type; this is the one the JSON output needs.
pub type RevealjsMap = serde_json::Map<String, serde_json::Value>;

/// Built-in value of [`Index::title`] (AAP 0.4.4, DR-2).
const DEFAULT_INDEX_TITLE: &str = "Slides";

/// Built-in value of [`Slides::theme`] (AAP 0.4.4): a stylesheet name under
/// `revealjs/dist/theme/`, without its `.css` extension.
pub const DEFAULT_THEME: &str = "black";

/// Built-in value of [`Slides::highlight_theme`] (AAP 0.4.4): a highlight.js stylesheet name
/// under `revealjs/plugin/highlight/`, without its `.css` extension.
pub const DEFAULT_HIGHLIGHT_THEME: &str = "monokai";

/// Built-in value of [`Slides::separator`] (AAP 0.4.4): the regular expression reveal.js's
/// Markdown plugin splits horizontal slides on.
///
/// These three separators are regular expressions, so the stored text contains literal
/// backslashes; writing the same text as a non-raw Rust string would turn `\r` and `\n` into
/// carriage-return and newline characters and change what reveal.js matches.
const DEFAULT_SEPARATOR: &str = r"^\r?\n---\r?\n$";

/// Built-in value of [`Slides::separator_vertical`] (AAP 0.4.4): the vertical slide separator,
/// so a `--` line splits slides out of the box (DR-6).
const DEFAULT_SEPARATOR_VERTICAL: &str = r"^\r?\n--\r?\n$";

/// Built-in value of [`Slides::separator_notes`] (AAP 0.4.4): the speaker-notes separator.
const DEFAULT_SEPARATOR_NOTES: &str = r"^Notes?:";

/// Returns the built-in `revealjs` map, exactly `{"history": true}` and nothing else (AAP 0.4.4,
/// DR-21).
///
/// `history` is part of the product rather than a presentation choice: it is what keeps the
/// current slide across the reload FR-12 performs. `config::frontmatter` merges a deck's front
/// matter over this map through [`merge_revealjs`], so the same base serves both layers.
pub fn default_revealjs() -> RevealjsMap {
    let mut map = RevealjsMap::new();
    map.insert("history".to_owned(), serde_json::Value::Bool(true));
    map
}

/// Returns the built-in plugin list `[markdown, highlight, notes]` (AAP 0.4.4).
fn default_plugins() -> Vec<PluginName> {
    vec![
        PluginName::Markdown,
        PluginName::Highlight,
        PluginName::Notes,
    ]
}

/// Returns the built-in [`Index::title`] (AAP 0.4.4, DR-2).
fn default_index_title() -> String {
    DEFAULT_INDEX_TITLE.to_owned()
}

/// Returns the built-in [`Slides::theme`] (AAP 0.4.4).
fn default_theme() -> String {
    DEFAULT_THEME.to_owned()
}

/// Returns the built-in [`Slides::highlight_theme`] (AAP 0.4.4).
fn default_highlight_theme() -> String {
    DEFAULT_HIGHLIGHT_THEME.to_owned()
}

/// Returns the built-in [`Slides::separator`] (AAP 0.4.4).
fn default_separator() -> String {
    DEFAULT_SEPARATOR.to_owned()
}

/// Returns the built-in [`Slides::separator_vertical`] (AAP 0.4.4).
fn default_separator_vertical() -> String {
    DEFAULT_SEPARATOR_VERTICAL.to_owned()
}

/// Returns the built-in [`Slides::separator_notes`] (AAP 0.4.4).
fn default_separator_notes() -> String {
    DEFAULT_SEPARATOR_NOTES.to_owned()
}

/// Merges `over` into `base` key by key, deepest value winning (AAP 0.4.5).
///
/// A value that is a JSON object merges into a base object key by key, recursively; any other
/// value — scalar, list or null — replaces whatever it meets. Keys absent from `over` keep their
/// base value, so merging an empty map changes nothing.
///
/// This is the single implementation of the rule for all three layers: [`Config`] applies it to
/// merge the config file's `revealjs` over the built-in default, and `config::frontmatter`
/// applies it again to merge a deck's front matter over the result.
pub fn merge_revealjs(base: &mut RevealjsMap, over: &RevealjsMap) {
    for (key, over_value) in over {
        match base.entry(key.clone()) {
            Entry::Occupied(mut occupied) => match (occupied.get_mut(), over_value) {
                (
                    serde_json::Value::Object(base_object),
                    serde_json::Value::Object(over_object),
                ) => {
                    merge_revealjs(base_object, over_object);
                }
                (slot, over_value) => *slot = over_value.clone(),
            },
            Entry::Vacant(vacant) => {
                vacant.insert(over_value.clone());
            }
        }
    }
}

/// Deserialises the `revealjs` key as the built-in default with the document's map merged over it.
///
/// A config file that sets one reveal option must not drop the others: `revealjs: {transition:
/// none}` has to keep `history: true` (AAP 0.4.4 with 0.4.5). A key the document omits keeps the
/// built-in default untouched, which `Config`'s `default = "default_revealjs"` already covers, while
/// a key that is present with a value that is not a map — a null included — is a wrong-typed `map`
/// key and D-3 with the parser's line, exactly as the same null in a deck's front matter is D-4
/// (AAP 0.4.4, 0.4.7). [`strict_map`] is what draws that line for both layers.
fn revealjs_over_default<'de, D>(deserializer: D) -> Result<RevealjsMap, D::Error>
where
    D: Deserializer<'de>,
{
    let provided = strict_map(deserializer)?;
    let mut merged = default_revealjs();
    merge_revealjs(&mut merged, &provided);
    Ok(merged)
}

/// Deserialises a `map` key or field, refusing every value that is not a YAML mapping (AAP 0.4.4,
/// D-3, D-4).
///
/// A map type has no null state, so `serde_json::Map`'s own `Deserialize` already refuses `null`
/// with a type error. It is reached through `deserialize_map` though, and `serde_yaml_ng` reads a key
/// written with no value at all — `revealjs:` alone on its line — as an *empty* mapping on that path
/// rather than as the null the document spells. Both layers the contract types as a map must agree
/// that a key present without a value is a value of the wrong type: the config's `revealjs` key is
/// D-3, a deck's `revealjs` field is D-4 (AAP 0.4.4, 0.4.7).
///
/// The visitor goes through `deserialize_any` and implements the mapping entry point only, so every
/// other kind — the two null spellings included — falls to serde's own
/// ``invalid type: unit value, expected a map`` with the mark of the line the key is written on, the
/// line `config::mod` and `config::frontmatter` put into the diagnostic.
pub(crate) fn strict_map<'de, D>(deserializer: D) -> Result<RevealjsMap, D::Error>
where
    D: Deserializer<'de>,
{
    struct StrictMap;

    impl<'de> Visitor<'de> for StrictMap {
        type Value = RevealjsMap;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a map")
        }

        fn visit_map<A: de::MapAccess<'de>>(self, access: A) -> Result<Self::Value, A::Error> {
            RevealjsMap::deserialize(de::value::MapAccessDeserializer::new(access))
        }
    }

    deserializer.deserialize_any(StrictMap)
}

/// Deserialises a config `string` key, refusing every value that is not a string (AAP 0.4.4, D-3).
///
/// `serde_yaml_ng` treats a YAML scalar as untyped, so a plain `String` field would take `theme: 5`
/// as `"5"` and the `string` type AAP 0.4.4 declares would never be enforced. The visitor implements
/// the two string entry points and nothing else, so the parser itself raises
/// ``invalid type: integer `5`, expected a string`` with the mark of the line the key is written on
/// — the line `config::mod` puts into D-3. A hand-written check would have to raise the same error
/// itself, and `serde_yaml_ng`'s `de::Error` carries no position for a message it composes, so the
/// line would be lost. Null is the wrong type here too: a `string` key has no null state, and only a
/// key the document omits falls back to the built-in default.
pub(crate) fn strict_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    struct StrictString;

    impl<'de> Visitor<'de> for StrictString {
        type Value = String;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a string")
        }

        fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
            Ok(value.to_owned())
        }

        fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
            Ok(value)
        }
    }

    deserializer.deserialize_any(StrictString)
}

/// Deserialises a nullable `string` field, refusing every value that is neither a string nor null
/// (AAP 0.4.4, D-3, D-4).
///
/// The six string fields of a deck's front matter are of this shape: a string overrides the config
/// value, while `null` — and a field the block writes with no value at all — means "absent", which
/// is what inherits the config value (AAP 0.4.5). Anything else is refused exactly as
/// [`strict_string`] refuses it, so a front-matter `theme: 5` is D-4 naming the field and the line
/// in the deck instead of reaching the page as the theme `5`.
pub(crate) fn strict_optional_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    struct StrictOptionalString;

    impl<'de> Visitor<'de> for StrictOptionalString {
        type Value = Option<String>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a string or null")
        }

        fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
            Ok(Some(value.to_owned()))
        }

        fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
            Ok(Some(value))
        }

        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
    }

    deserializer.deserialize_any(StrictOptionalString)
}

/// Deserialises a `path or null` config key (AAP 0.4.4, D-3).
///
/// The declared type is a path and YAML has none, so a path is written as a string and anything
/// else is refused with `expected a path or null`: `slides.template: 5` is D-3 naming the key and
/// the line rather than a lookup of a template called `5`, which would fail later as D-12 with a
/// message about `./5`. Null means "absent" — the embedded template, or no favicon link.
pub(crate) fn strict_optional_path<'de, D>(deserializer: D) -> Result<Option<PathBuf>, D::Error>
where
    D: Deserializer<'de>,
{
    struct StrictOptionalPath;

    impl<'de> Visitor<'de> for StrictOptionalPath {
        type Value = Option<PathBuf>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a path or null")
        }

        fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
            Ok(Some(PathBuf::from(value)))
        }

        fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
            Ok(Some(PathBuf::from(value)))
        }

        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
    }

    deserializer.deserialize_any(StrictOptionalPath)
}

/// The `index` section of the configuration file (AAP 0.4.4): the generated listing page.
///
/// Every key is optional (FR-3); an absent key takes the value of [`Index::default`]. A key that is
/// present with a value of another type is D-3 rather than a coerced value (AAP 0.4.4, 0.4.7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Index {
    /// `<title>` of `<site>/index.html`. Defaults to `Slides` (AAP 0.4.4, DR-2).
    #[serde(default = "default_index_title", deserialize_with = "strict_string")]
    pub title: String,

    /// Custom index template, resolved relative to the config file. `None` selects the embedded
    /// `templates/index.html.j2`, and a supplied template replaces it completely (AAP 0.4.5).
    #[serde(default, deserialize_with = "strict_optional_path")]
    pub template: Option<PathBuf>,
}

impl Default for Index {
    fn default() -> Self {
        Self {
            title: default_index_title(),
            template: None,
        }
    }
}

/// The `slides` section of the configuration file (AAP 0.4.4): the deck page shared by every deck.
///
/// Every key here is a site-wide default a deck may override in its own front matter — `theme`,
/// `highlight_theme` and the three separators have a front matter counterpart (AAP 0.4.5); the
/// templates and the favicon do not, because they belong to the site rather than to one deck. A key
/// that is present with a value of another type is D-3 rather than a coerced value (AAP 0.4.4,
/// 0.4.7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Slides {
    /// Custom deck template, resolved relative to the config file. `None` selects the embedded
    /// `templates/slide.html.j2`, and a supplied template replaces it completely (AAP 0.4.5).
    #[serde(default, deserialize_with = "strict_optional_path")]
    pub template: Option<PathBuf>,

    /// reveal.js theme name under `revealjs/dist/theme/`, without `.css`. Defaults to `black`;
    /// warning D-8 reports a name that is not bundled.
    #[serde(default = "default_theme", deserialize_with = "strict_string")]
    pub theme: String,

    /// highlight.js theme name under `revealjs/plugin/highlight/`, without `.css`. Defaults to
    /// `monokai`; warning D-9 reports a name that is not bundled.
    #[serde(
        default = "default_highlight_theme",
        deserialize_with = "strict_string"
    )]
    pub highlight_theme: String,

    /// Favicon copied to the site root and linked from every page. `None` emits no link.
    #[serde(default, deserialize_with = "strict_optional_path")]
    pub favicon: Option<PathBuf>,

    /// Horizontal slide separator, passed to the reveal.js Markdown plugin as `data-separator`.
    /// Defaults to `^\r?\n---\r?\n$`.
    #[serde(default = "default_separator", deserialize_with = "strict_string")]
    pub separator: String,

    /// Vertical slide separator, passed as `data-separator-vertical`. Defaults to
    /// `^\r?\n--\r?\n$`.
    #[serde(
        default = "default_separator_vertical",
        deserialize_with = "strict_string"
    )]
    pub separator_vertical: String,

    /// Speaker-notes separator, passed as `data-separator-notes`. Defaults to `^Notes?:`.
    #[serde(
        default = "default_separator_notes",
        deserialize_with = "strict_string"
    )]
    pub separator_notes: String,
}

impl Default for Slides {
    fn default() -> Self {
        Self {
            template: None,
            theme: default_theme(),
            highlight_theme: default_highlight_theme(),
            favicon: None,
            separator: default_separator(),
            separator_vertical: default_separator_vertical(),
            separator_notes: default_separator_notes(),
        }
    }
}

/// The whole configuration file: the eleven keys of AAP 0.4.4 and their built-in defaults.
///
/// Every key is optional (FR-3), so a partial document parses and keeps the defaults of the keys
/// it omits. A key that is present with a value of the wrong type is D-3 (AAP 0.4.7): every
/// `string`, `path or null`, map and list key refuses what its declared type does not admit —
/// `theme: 5` included — through the strict deserialisers above, rather than being coerced into it.
/// A key this struct does not know is reported as a warning by [`unknown_config_keys`] rather than
/// rejected, which is why this module denies no unknown field anywhere and why the typed parse in
/// `config::mod` must not either (AAP 0.3.1, DR-17).
///
/// Precedence is front matter over config file over built-in default (AAP 0.4.5): `revealjs` is
/// already merged over its default by `revealjs_over_default`, and merging a deck's front matter
/// over that result is `config::frontmatter`'s.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// The generated listing page: `index.title` and `index.template`.
    #[serde(default)]
    pub index: Index,

    /// Site-wide deck defaults: `slides.*`.
    #[serde(default)]
    pub slides: Slides,

    /// Options merged into `Reveal.initialize`. The built-in default is `{"history": true}`
    /// (AAP 0.4.4, DR-21) and a document's own map is merged over it (AAP 0.4.5), so setting one
    /// option never drops another.
    #[serde(
        default = "default_revealjs",
        deserialize_with = "revealjs_over_default"
    )]
    pub revealjs: RevealjsMap,

    /// The reveal.js plugins to load, in the order the deck template registers them. The default
    /// is `[markdown, highlight, notes]`; a name outside [`ALLOWED_PLUGINS`] is D-7, an error.
    #[serde(default = "default_plugins")]
    pub plugins: Vec<PluginName>,

    /// Keys a document set at the top level or inside `index` or `slides` that the contract does
    /// not define, in document order.
    ///
    /// Serde never fills this and [`Config::default`] leaves it empty, because producing it needs
    /// the untyped document as well as the typed one: `config::mod` parses the file into a
    /// `serde_yaml_ng::Value`, calls [`unknown_config_keys`] and stores the result here, and
    /// `src/cli.rs` turns each entry into the D-5 warning
    /// (`warning: unknown config key '<key>' in <file>`) through the strict-aware diagnostics.
    /// Reporting them after the typed parse keeps the loader free of a `Diagnostics` handle that
    /// `config::load` does not take.
    #[serde(skip)]
    pub unknown_keys: Vec<String>,

    /// The config file these values came from, or `None` when the built-in defaults apply.
    ///
    /// `src/builder/mod.rs` adds it to `BuildOutcome::watch_paths`, because a change to the config
    /// file must rebuild a served site (FR-12).
    #[serde(skip)]
    pub source_file: Option<PathBuf>,
}

impl Config {
    /// Returns the config file the values came from, or `None` when the built-in defaults apply.
    pub fn source_file(&self) -> Option<&Path> {
        self.source_file.as_deref()
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            index: Index::default(),
            slides: Slides::default(),
            revealjs: default_revealjs(),
            plugins: default_plugins(),
            unknown_keys: Vec::new(),
            source_file: None,
        }
    }
}

/// The plugins this crate can load, and the only names `plugins` may hold (AAP 0.4.4).
///
/// The list is closed because the binary ships exactly these six bundles: a config naming anything
/// else is D-7, an error listing the allowed names, and `config::mod` reports it before the typed
/// parse so the message can name the file. Each variant knows the UMD bundle its deck page loads,
/// the JavaScript global that bundle defines, and the extra payload files it needs loaded first
/// (AAP 0.9.3, DR-4, DR-22).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginName {
    /// `markdown`: splits the embedded Markdown into slides in the browser; defines
    /// `RevealMarkdown`.
    Markdown,
    /// `highlight`: syntax highlighting for fenced code blocks; defines `RevealHighlight`.
    Highlight,
    /// `notes`: the speaker view and its notes window; defines `RevealNotes`.
    Notes,
    /// `search`: in-deck text search; defines `RevealSearch`.
    Search,
    /// `zoom`: zoomed detail on alt-click; defines `RevealZoom`.
    Zoom,
    /// `math`: typesetting through the vendored KaTeX build; defines `RevealMath.KaTeX`.
    Math,
}

/// The six plugin names `plugins` accepts, in the order the D-7 message lists them (AAP 0.4.4).
pub const ALLOWED_PLUGINS: [&str; 6] = ["markdown", "highlight", "notes", "search", "zoom", "math"];

/// Returns [`ALLOWED_PLUGINS`], the allowlist `config::mod` validates a raw `plugins` list against.
pub fn allowed_plugin_names() -> &'static [&'static str] {
    &ALLOWED_PLUGINS
}

impl PluginName {
    /// Returns the plugin `name` spells, or `None` for any other name.
    ///
    /// The match is exact and case-sensitive: `markdown` is a plugin and `Markdown` is not.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "markdown" => Some(Self::Markdown),
            "highlight" => Some(Self::Highlight),
            "notes" => Some(Self::Notes),
            "search" => Some(Self::Search),
            "zoom" => Some(Self::Zoom),
            "math" => Some(Self::Math),
            _ => None,
        }
    }

    /// Returns this plugin's configuration spelling, one of [`ALLOWED_PLUGINS`].
    pub fn name(&self) -> &'static str {
        match self {
            Self::Markdown => "markdown",
            Self::Highlight => "highlight",
            Self::Notes => "notes",
            Self::Search => "search",
            Self::Zoom => "zoom",
            Self::Math => "math",
        }
    }

    /// Returns the JavaScript global this plugin defines, exactly as the deck template appends it
    /// to the `plugins` array of `Reveal.initialize` (AAP 0.9.3).
    ///
    /// Five of the six are named after themselves. `math` registers its KaTeX typesetter, so its
    /// global is `RevealMath.KaTeX`; a bare `RevealMath` would hand `Reveal.initialize` the plugin
    /// factory rather than a plugin and typesetting would never start.
    pub fn js_global(&self) -> &'static str {
        match self {
            Self::Markdown => "RevealMarkdown",
            Self::Highlight => "RevealHighlight",
            Self::Notes => "RevealNotes",
            Self::Search => "RevealSearch",
            Self::Zoom => "RevealZoom",
            Self::Math => "RevealMath.KaTeX",
        }
    }

    /// Returns the site-root-relative UMD bundle that defines [`PluginName::js_global`] (AAP 0.9.3,
    /// DR-4).
    ///
    /// The path carries no `base` prefix — the template prepends `{{ base }}` — uses `/`
    /// separators on every platform, and follows the layout reveal.js 5.2.1 ships:
    /// `revealjs/plugin/<name>/<name>.js`. 6.x moved these files to `dist/plugin/<name>.js`, which
    /// does not exist in the vendored tree.
    pub fn script(&self) -> &'static str {
        match self {
            Self::Markdown => "revealjs/plugin/markdown/markdown.js",
            Self::Highlight => "revealjs/plugin/highlight/highlight.js",
            Self::Notes => "revealjs/plugin/notes/notes.js",
            Self::Search => "revealjs/plugin/search/search.js",
            Self::Zoom => "revealjs/plugin/zoom/zoom.js",
            Self::Math => "revealjs/plugin/math/math.js",
        }
    }

    /// Returns the stylesheets [`PluginName::script`] needs loaded before it runs (AAP 0.9.3,
    /// DR-22).
    ///
    /// Only `math` has any: reveal.js's math plugin delegates typesetting to an external library,
    /// so the deck page links the vendored KaTeX stylesheet ahead of the plugin itself.
    pub fn support_styles(&self) -> &'static [&'static str] {
        match self {
            Self::Math => &["revealjs/katex/katex.min.css"],
            _ => &[],
        }
    }

    /// Returns the scripts [`PluginName::script`] needs loaded before it runs (AAP 0.9.3, DR-22).
    ///
    /// Only `math` has any, and it must precede `revealjs/plugin/math/math.js` so the typesetter
    /// exists when `RevealMath.KaTeX` initialises. The five other plugins are self-contained, and
    /// their empty slice is why `src/builder/render.rs` emits the support lists for every plugin
    /// without a special case.
    pub fn support_scripts(&self) -> &'static [&'static str] {
        match self {
            Self::Math => &["revealjs/katex/katex.min.js"],
            _ => &[],
        }
    }
}

impl fmt::Display for PluginName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for PluginName {
    // The name that is not a plugin, so a caller composes its own message around it. `config::mod`
    // validates the raw list through `from_name` first, so this error never reaches the user.
    type Err = String;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Self::from_name(name).ok_or_else(|| name.to_owned())
    }
}

/// The four top-level configuration keys (AAP 0.4.4). Anything else at the top level is D-5.
pub const TOP_LEVEL_KEYS: [&str; 4] = ["index", "slides", "revealjs", "plugins"];

/// The two `index` keys (AAP 0.4.4). Anything else inside `index` is D-5 as `index.<key>`.
pub const INDEX_KEYS: [&str; 2] = ["title", "template"];

/// The seven `slides` keys (AAP 0.4.4). Anything else inside `slides` is D-5 as `slides.<key>`,
/// which is how the upstream-only keys of DR-18 — `slides.title`, `slides.charset`,
/// `slides.preprocess_script` among them — are reported instead of being silently ignored.
pub const SLIDES_KEYS: [&str; 7] = [
    "template",
    "theme",
    "highlight_theme",
    "favicon",
    "separator",
    "separator_vertical",
    "separator_notes",
];

/// Returns the one-line spelling a diagnostic uses to name a YAML value it cannot accept.
///
/// A string is spelled as written, a number or boolean as its own text, `null` as `null`, a
/// sequence as `[a, b]`, a mapping as `{k: v, k2: v2}` in document order, and a tagged value as
/// the value it tags. Only what [`serde_yaml_ng::Value`] itself holds appears: no quoting or block
/// style is produced, and a control character in a string is escaped rather than written out
/// (`a\nb`, not a two-line result), because the result is interpolated into one line of a
/// diagnostic (AAP 0.4.7). Two callers name a value this way — [`unknown_config_keys`] for a config
/// key the document does not spell as a string (D-5), and `config::mod` for a `plugins` entry that
/// is not a name (D-7).
pub(crate) fn spell_value(value: &serde_yaml_ng::Value) -> String {
    match value {
        serde_yaml_ng::Value::Null => "null".to_owned(),
        serde_yaml_ng::Value::Bool(boolean) => boolean.to_string(),
        serde_yaml_ng::Value::Number(number) => number.to_string(),
        serde_yaml_ng::Value::String(text) => escaped(text),
        serde_yaml_ng::Value::Sequence(items) => {
            let spelled: Vec<String> = items.iter().map(spell_value).collect();
            format!("[{}]", spelled.join(", "))
        }
        serde_yaml_ng::Value::Mapping(entries) => {
            let spelled: Vec<String> = entries
                .iter()
                .map(|(key, value)| format!("{}: {}", spell_value(key), spell_value(value)))
                .collect();
            format!("{{{}}}", spelled.join(", "))
        }
        serde_yaml_ng::Value::Tagged(tagged) => spell_value(&tagged.value),
    }
}

/// Returns `text` with the control characters that would break a one-line diagnostic escaped.
///
/// The spelling of a value is interpolated into one line of `warning: …` or `error: …` (AAP 0.4.7),
/// so a newline inside an author's key or plugin entry is written as `\n` rather than ending the
/// line and letting the rest of the value read as a diagnostic of its own. The escape is the one
/// Rust and YAML agree on for the two line endings and the tab; any other control character is
/// written as its code point.
fn escaped(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            control if control.is_control() => {
                escaped.push_str(&format!("\\u{{{:x}}}", control as u32));
            }
            other => escaped.push(other),
        }
    }
    escaped
}

/// Returns the keys a config document sets that the contract does not define (AAP 0.4.7, D-5).
///
/// The walk covers the top level and the inside of `index` and `slides` only. Keys inside
/// `revealjs` are never reported: that map is deliberately open, because every reveal.js option
/// passes through to `Reveal.initialize` untouched (AAP 0.9.2). Section keys come back as dotted
/// paths (`index.nav`, `slides.title`) and top-level keys by their bare name (`foo`), in document
/// order and without duplicates. That string is exactly what `src/error.rs` interpolates into the
/// D-5 warning, so `config::mod` and `src/cli.rs` pass it through unmodified.
///
/// A key the document spells as a number, a boolean, a null or a collection is as far outside the
/// contract as an unrecognised name is — the typed parse takes it as an unknown field and the key
/// takes no part in the configuration — so it is reported too, named by its own spelling
/// (`spell_value`): `1` at the top level, `index.1` inside a section. D-5 stays a warning for it,
/// because DR-17 makes no unknown key a hard error.
///
/// A document that is not a mapping, or a section whose value is not a mapping, yields nothing
/// here — neither is this function's to report, and the typed parse in `config::mod` reports the
/// first as D-3.
pub fn unknown_config_keys(doc: &serde_yaml_ng::Value) -> Vec<String> {
    let Some(sections) = doc.as_mapping() else {
        return Vec::new();
    };

    let mut unknown = Vec::new();
    for (key, value) in sections {
        let Some(name) = key.as_str() else {
            // A key the document does not spell as a string is outside the contract too, and the
            // typed parse takes it as an unknown field without a word, so the walk is the only
            // place D-5 can name it.
            push_unique(&mut unknown, spell_value(key));
            continue;
        };
        match name {
            "index" => collect_unknown_section_keys(value, "index", &INDEX_KEYS, &mut unknown),
            "slides" => collect_unknown_section_keys(value, "slides", &SLIDES_KEYS, &mut unknown),
            known if TOP_LEVEL_KEYS.contains(&known) => {}
            other => push_unique(&mut unknown, other.to_owned()),
        }
    }
    unknown
}

/// Collects the keys of one `index` or `slides` section that `known` does not list.
///
/// A key the document does not spell as a string is collected by its own spelling, the same way
/// [`unknown_config_keys`] collects one at the top level: `index.1`, `slides.true`.
fn collect_unknown_section_keys(
    section: &serde_yaml_ng::Value,
    prefix: &str,
    known: &[&str],
    unknown: &mut Vec<String>,
) {
    let Some(section) = section.as_mapping() else {
        return;
    };
    for key in section.keys() {
        match key.as_str() {
            Some(name) if known.contains(&name) => {}
            Some(name) => push_unique(unknown, format!("{prefix}.{name}")),
            None => push_unique(unknown, format!("{prefix}.{}", spell_value(key))),
        }
    }
}

/// Appends `key` unless it is already recorded, so a document that repeats one reports it once.
fn push_unique(unknown: &mut Vec<String>, key: String) {
    if !unknown.contains(&key) {
        unknown.push(key);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Parses a document the way `config::mod` does for the typed half of the loader.
    fn config_from(document: &str) -> Config {
        serde_yaml_ng::from_str(document)
            .expect("the document should deserialize as a configuration")
    }

    /// Parses a document as the untyped value [`unknown_config_keys`] walks.
    fn value_from(document: &str) -> serde_yaml_ng::Value {
        serde_yaml_ng::from_str(document).expect("the document should parse as YAML")
    }

    /// Turns a JSON object literal into the map the reveal merge helpers receive.
    fn revealjs_map(literal: serde_json::Value) -> RevealjsMap {
        literal
            .as_object()
            .expect("the literal should be a JSON object")
            .clone()
    }

    #[test]
    fn defaults_match_the_contract() {
        let config = Config::default();

        assert_eq!(config.index.title, "Slides");
        assert!(config.index.template.is_none());

        assert!(config.slides.template.is_none());
        assert_eq!(config.slides.theme, "black");
        assert_eq!(config.slides.highlight_theme, "monokai");
        assert!(config.slides.favicon.is_none());
        assert_eq!(config.slides.separator, r"^\r?\n---\r?\n$");
        assert_eq!(config.slides.separator_vertical, r"^\r?\n--\r?\n$");
        assert_eq!(config.slides.separator_notes, r"^Notes?:");

        assert_eq!(config.revealjs.len(), 1);
        assert_eq!(config.revealjs["history"], json!(true));

        assert_eq!(
            config.plugins,
            vec![
                PluginName::Markdown,
                PluginName::Highlight,
                PluginName::Notes
            ]
        );

        assert!(config.unknown_keys.is_empty());
        assert!(config.source_file().is_none());
    }

    #[test]
    fn separator_defaults_hold_pattern_text_not_control_characters() {
        let slides = Slides::default();

        for separator in [
            &slides.separator,
            &slides.separator_vertical,
            &slides.separator_notes,
        ] {
            assert!(
                !separator.contains('\r'),
                "{separator:?} holds a carriage return"
            );
            assert!(!separator.contains('\n'), "{separator:?} holds a newline");
        }
        assert_eq!(slides.separator, r"^\r?\n---\r?\n$");
        assert_eq!(slides.separator.as_bytes()[1], b'\\');
        assert_eq!(slides.separator_vertical.as_bytes()[1], b'\\');
        assert_eq!(slides.separator_notes, r"^Notes?:");
    }

    #[test]
    fn default_equals_the_empty_document() {
        assert_eq!(Config::default(), config_from("{}"));
    }

    #[test]
    fn partial_documents_keep_the_other_defaults() {
        let config = config_from("index:\n  title: T\n");
        assert_eq!(config.index.title, "T");
        assert!(config.index.template.is_none());
        assert_eq!(config.slides.theme, DEFAULT_THEME);
        assert_eq!(config.plugins, default_plugins());

        let config = config_from("slides:\n  theme: dracula\n");
        assert_eq!(config.slides.theme, "dracula");
        assert_eq!(config.slides.highlight_theme, DEFAULT_HIGHLIGHT_THEME);
        assert_eq!(config.slides.separator, DEFAULT_SEPARATOR);

        let config = config_from("slides:\n  template: deck.j2\n  favicon: fav.ico\n");
        assert_eq!(config.slides.template, Some(PathBuf::from("deck.j2")));
        assert_eq!(config.slides.favicon, Some(PathBuf::from("fav.ico")));

        let config = config_from("index:\n  template: list.j2\n");
        assert_eq!(config.index.template, Some(PathBuf::from("list.j2")));
        assert_eq!(config.index.title, DEFAULT_INDEX_TITLE);

        assert!(config_from("plugins: []").plugins.is_empty());
        assert_eq!(
            config_from("plugins: [math, zoom]").plugins,
            vec![PluginName::Math, PluginName::Zoom]
        );
    }

    #[test]
    fn a_string_key_refuses_a_scalar_that_is_not_a_string() {
        // AAP 0.4.4 declares these keys `string`, so a scalar that is not one is the wrong type
        // (AAP 0.4.7 D-3). serde_yaml_ng would otherwise coerce `theme: 5` into "5" and the
        // declared type would never be enforced.
        let cases = [
            (
                "slides:\n  theme: 5\n",
                "slides.theme: invalid type: integer `5`, expected a string",
            ),
            (
                "slides:\n  highlight_theme: true\n",
                "slides.highlight_theme: invalid type: boolean `true`, expected a string",
            ),
            (
                "index:\n  title: 1.5\n",
                "index.title: invalid type: floating point `1.5`, expected a string",
            ),
            (
                "slides:\n  separator:\n",
                "slides.separator: invalid type: unit value, expected a string",
            ),
            (
                "slides:\n  separator_notes: [a]\n",
                "slides.separator_notes: invalid type: sequence, expected a string",
            ),
        ];
        for (document, expected) in cases {
            let error = serde_yaml_ng::from_str::<Config>(document)
                .expect_err("a value of another type is not the declared string");
            assert!(
                error.to_string().contains(expected),
                "{document:?} reported {error}"
            );
        }

        // A float is a number, not a separator; the three separator keys are strings.
        for key in ["separator", "separator_vertical", "separator_notes"] {
            let document = format!("slides:\n  {key}: 5\n");
            assert!(
                serde_yaml_ng::from_str::<Config>(&document).is_err(),
                "{key}"
            );
        }

        // A quoted scalar is the string it spells, which is how an author keeps `5` as a name.
        let config = config_from("slides:\n  theme: \"5\"\n");
        assert_eq!(config.slides.theme, "5");
    }

    #[test]
    fn a_path_key_accepts_a_string_or_null_and_refuses_anything_else() {
        let config =
            config_from("slides:\n  template: deck.j2\n  favicon:\nindex:\n  template: null\n");
        assert_eq!(
            config.slides.template.as_deref(),
            Some(Path::new("deck.j2")),
            "a path is written as a string"
        );
        assert!(config.slides.favicon.is_none(), "null selects no favicon");
        assert!(
            config.index.template.is_none(),
            "null selects the embedded template"
        );

        let cases = [
            (
                "slides:\n  template: 5\n",
                "slides.template: invalid type: integer `5`, expected a path or null",
            ),
            (
                "slides:\n  favicon: true\n",
                "slides.favicon: invalid type: boolean `true`, expected a path or null",
            ),
            (
                "index:\n  template: [a]\n",
                "index.template: invalid type: sequence, expected a path or null",
            ),
        ];
        for (document, expected) in cases {
            let error = serde_yaml_ng::from_str::<Config>(document)
                .expect_err("a value of another type is not a path");
            assert!(
                error.to_string().contains(expected),
                "{document:?} reported {error}"
            );
        }
    }

    #[test]
    fn a_documents_revealjs_merges_over_the_default() {
        let config = config_from("revealjs:\n  transition: none\n");

        assert_eq!(config.revealjs.len(), 2);
        assert_eq!(config.revealjs["history"], json!(true));
        assert_eq!(config.revealjs["transition"], json!("none"));
    }

    #[test]
    fn revealjs_merge_keeps_untouched_keys_and_deepens_objects() {
        let mut base = revealjs_map(json!({
            "history": true,
            "katex": { "local": "katex", "extensions": ["mhchem"] },
            "slideNumber": "c/t",
            "loop": false,
            "transition": "slide",
            "width": 960,
        }));
        let over = revealjs_map(json!({
            "katex": { "local": "./katex" },
            "slideNumber": { "mode": "grid" },
            "loop": null,
            "transition": ["none"],
            "extra": 1,
        }));

        merge_revealjs(&mut base, &over);

        assert_eq!(
            base["katex"],
            json!({ "local": "./katex", "extensions": ["mhchem"] }),
            "an object merges into an object key by key"
        );
        assert_eq!(
            base["slideNumber"],
            json!({ "mode": "grid" }),
            "a scalar is replaced by an object"
        );
        assert_eq!(base["loop"], json!(null), "a scalar is replaced by null");
        assert_eq!(
            base["transition"],
            json!(["none"]),
            "a scalar is replaced by a list"
        );
        assert_eq!(base["extra"], json!(1), "an absent key is inserted");
        assert_eq!(
            base["history"],
            json!(true),
            "a key absent from the overlay keeps its base value"
        );
        assert_eq!(base["width"], json!(960));
    }

    #[test]
    fn revealjs_merge_replaces_an_object_with_a_scalar_or_list_and_ignores_an_empty_map() {
        let mut base = revealjs_map(json!({
            "katex": { "local": "katex" },
            "plugins": { "revealMath": true },
            "history": true,
        }));
        merge_revealjs(
            &mut base,
            &revealjs_map(json!({ "katex": "off", "plugins": ["math"] })),
        );
        assert_eq!(
            base["katex"],
            json!("off"),
            "an object is replaced by a scalar"
        );
        assert_eq!(
            base["plugins"],
            json!(["math"]),
            "an object is replaced by a list"
        );
        assert_eq!(base["history"], json!(true));

        let untouched = base.clone();
        merge_revealjs(&mut base, &RevealjsMap::new());
        assert_eq!(base, untouched);
    }

    #[test]
    fn unknown_top_level_keys_are_reported_in_document_order() {
        let keys = unknown_config_keys(&value_from("foo: 1\nindex:\n  title: T\nbar: 2\n"));
        assert_eq!(keys, vec!["foo".to_owned(), "bar".to_owned()]);
    }

    #[test]
    fn unknown_section_keys_are_reported_as_dotted_paths() {
        let keys = unknown_config_keys(&value_from(
            "index:\n  nav: true\n  title: T\nslides:\n  title: T\n  charset: utf-8\n  theme: black\n",
        ));
        assert_eq!(
            keys,
            vec![
                "index.nav".to_owned(),
                "slides.title".to_owned(),
                "slides.charset".to_owned(),
            ]
        );
    }

    #[test]
    fn known_keys_and_every_revealjs_key_are_not_reported() {
        let document = "{index: {title: T, template: list.j2}, slides: {template: deck.j2, \
                        theme: black, highlight_theme: monokai, favicon: fav.ico, separator: sep, \
                        separator_vertical: vsep, separator_notes: nsep}, revealjs: {slideNumber: c/t, \
                        katex: {local: ./katex}}, plugins: [markdown]}";
        assert!(unknown_config_keys(&value_from(document)).is_empty());
    }

    #[test]
    fn documents_that_are_not_keyed_mappings_report_nothing() {
        assert!(unknown_config_keys(&value_from("- a\n- b\n")).is_empty());
        assert!(unknown_config_keys(&value_from("plain")).is_empty());
        assert!(unknown_config_keys(&value_from("42")).is_empty());
        assert!(unknown_config_keys(&value_from("index: 3\nslides: [a]\n")).is_empty());
    }

    #[test]
    fn keys_the_document_does_not_spell_as_strings_are_reported_by_their_spelling() {
        // AAP 0.4.7 D-5 makes any key outside the contract a warning, and DR-17 keeps it a
        // warning. A numeric, boolean, null or collection key is outside the contract as surely as
        // an unrecognised name is — the typed parse takes it as an unknown field — so the walk is
        // the only place it can be named, and it names it by its own spelling.
        let keys = unknown_config_keys(&value_from("1: x\ntrue: y\nnull: z\n3.5: w\n"));
        assert_eq!(
            keys,
            vec![
                "1".to_owned(),
                "true".to_owned(),
                "null".to_owned(),
                "3.5".to_owned(),
            ]
        );

        let keys = unknown_config_keys(&value_from(
            "index:\n  1: x\n  true: y\n  title: T\nslides:\n  3.5: z\n  theme: black\n",
        ));
        assert_eq!(
            keys,
            vec![
                "index.1".to_owned(),
                "index.true".to_owned(),
                "slides.3.5".to_owned(),
            ]
        );
    }

    #[test]
    fn spell_value_renders_a_value_on_one_line() {
        let cases = [
            ("plain", "plain"),
            ("42", "42"),
            ("3.5", "3.5"),
            ("true", "true"),
            ("null", "null"),
            ("[markdown, 1]", "[markdown, 1]"),
            (
                "name: markdown\nextra_css: extra.css\n",
                "{name: markdown, extra_css: extra.css}",
            ),
            ("!custom 7", "7"),
            // A control character is escaped, so a value can never end the diagnostic's line.
            ("\"a\\nb\"", "a\\nb"),
            ("{name: \"a\\tb\"}", "{name: a\\tb}"),
        ];
        for (source, expected) in cases {
            let spelled = spell_value(&value_from(source));
            assert_eq!(spelled, expected, "{source:?}");
            assert!(!spelled.contains('\n'), "{source:?} spelled {spelled:?}");
        }
    }

    #[test]
    fn every_allowlisted_name_resolves_to_its_variant() {
        assert_eq!(ALLOWED_PLUGINS.len(), 6);
        assert_eq!(allowed_plugin_names(), ALLOWED_PLUGINS.as_slice());

        for name in ALLOWED_PLUGINS {
            let plugin = PluginName::from_name(name).expect("an allowlisted name should resolve");
            assert_eq!(plugin.name(), name);
            assert_eq!(plugin.to_string(), name);
            assert_eq!(name.parse::<PluginName>(), Ok(plugin));
        }
    }

    #[test]
    fn unknown_plugin_names_are_rejected() {
        for name in ["bogus", "Markdown", "", "revealmath", "notes "] {
            assert!(
                PluginName::from_name(name).is_none(),
                "{name:?} should not name a plugin"
            );
            assert_eq!(name.parse::<PluginName>(), Err(name.to_owned()));
        }
        assert!(serde_yaml_ng::from_str::<Config>("plugins: [bogus]").is_err());
    }

    #[test]
    fn plugin_names_round_trip_through_yaml() {
        for name in ALLOWED_PLUGINS {
            let plugin: PluginName =
                serde_yaml_ng::from_str(name).expect("a bare plugin name should parse");
            assert_eq!(plugin.name(), name);

            let written =
                serde_yaml_ng::to_string(&plugin).expect("a plugin name should serialize");
            assert_eq!(written.trim(), name);
        }
        assert!(serde_yaml_ng::from_str::<PluginName>("bogus").is_err());
    }

    #[test]
    fn plugin_globals_match_the_payload() {
        assert_eq!(PluginName::Markdown.js_global(), "RevealMarkdown");
        assert_eq!(PluginName::Highlight.js_global(), "RevealHighlight");
        assert_eq!(PluginName::Notes.js_global(), "RevealNotes");
        assert_eq!(PluginName::Search.js_global(), "RevealSearch");
        assert_eq!(PluginName::Zoom.js_global(), "RevealZoom");
        assert_eq!(PluginName::Math.js_global(), "RevealMath.KaTeX");
    }

    #[test]
    fn plugin_scripts_match_the_revealjs_5_2_payload() {
        assert_eq!(
            PluginName::Markdown.script(),
            "revealjs/plugin/markdown/markdown.js"
        );
        assert_eq!(
            PluginName::Highlight.script(),
            "revealjs/plugin/highlight/highlight.js"
        );
        assert_eq!(PluginName::Notes.script(), "revealjs/plugin/notes/notes.js");
        assert_eq!(
            PluginName::Search.script(),
            "revealjs/plugin/search/search.js"
        );
        assert_eq!(PluginName::Zoom.script(), "revealjs/plugin/zoom/zoom.js");
        assert_eq!(PluginName::Math.script(), "revealjs/plugin/math/math.js");

        for name in ALLOWED_PLUGINS {
            let script = PluginName::from_name(name)
                .expect("an allowlisted name should resolve")
                .script();
            assert!(
                script.starts_with("revealjs/plugin/"),
                "{script} must sit under the payload root, with no base prefix"
            );
            assert!(script.ends_with(".js"), "{script} must be a script");
            assert!(!script.contains('\\'), "{script} must use / separators");
        }
    }

    #[test]
    fn only_math_declares_support_files() {
        for plugin in [
            PluginName::Markdown,
            PluginName::Highlight,
            PluginName::Notes,
            PluginName::Search,
            PluginName::Zoom,
        ] {
            assert!(
                plugin.support_styles().is_empty(),
                "{} needs no stylesheet of its own",
                plugin.name()
            );
            assert!(
                plugin.support_scripts().is_empty(),
                "{} needs no script of its own",
                plugin.name()
            );
        }

        assert_eq!(
            PluginName::Math.support_styles(),
            ["revealjs/katex/katex.min.css"].as_slice()
        );
        assert_eq!(
            PluginName::Math.support_scripts(),
            ["revealjs/katex/katex.min.js"].as_slice()
        );
    }

    #[test]
    fn source_file_is_absent_by_default_and_returned_when_set() {
        assert!(Config::default().source_file().is_none());

        let config = Config {
            source_file: Some(PathBuf::from("conf/mkslides.yml")),
            ..Config::default()
        };
        assert_eq!(config.source_file(), Some(Path::new("conf/mkslides.yml")));
    }

    #[test]
    fn bookkeeping_fields_stay_outside_the_document() {
        let config = config_from("unknown_thing: 1\n");
        assert!(
            config.unknown_keys.is_empty(),
            "serde must not fill the recorded unknown keys"
        );
        assert!(
            config.source_file().is_none(),
            "serde must not fill the source file"
        );

        let mut recorded = config;
        recorded.unknown_keys = vec!["unknown_thing".to_owned()];
        recorded.source_file = Some(PathBuf::from("mkslides.yml"));
        let written = serde_yaml_ng::to_string(&recorded).expect("a config should serialize");
        assert!(!written.contains("unknown_thing"), "{written}");
        assert!(!written.contains("unknown_keys"), "{written}");
        assert!(!written.contains("source_file"), "{written}");
    }
}
