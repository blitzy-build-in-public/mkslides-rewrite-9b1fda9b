//! The typed YAML configuration contract of `mkslides` (AAP 0.4.4, FR-3).
//!
//! [`Config`] mirrors the eleven configuration keys and [`Index`] and [`Slides`] their two
//! sections, [`PluginName`] is the closed plugin allowlist of AAP 0.4.4 together with the payload
//! paths and JavaScript globals AAP 0.9.3 needs, and [`unknown_config_keys`] performs the walk
//! behind the D-5 unknown-key warning.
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
const DEFAULT_THEME: &str = "black";

/// Built-in value of [`Slides::highlight_theme`] (AAP 0.4.4): a highlight.js stylesheet name
/// under `revealjs/plugin/highlight/`, without its `.css` extension.
const DEFAULT_HIGHLIGHT_THEME: &str = "monokai";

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
/// none}` has to keep `history: true` (AAP 0.4.4 with 0.4.5). An absent or null `revealjs` key
/// leaves the default untouched.
fn revealjs_over_default<'de, D>(deserializer: D) -> Result<RevealjsMap, D::Error>
where
    D: Deserializer<'de>,
{
    let provided = Option::<RevealjsMap>::deserialize(deserializer)?;
    let mut merged = default_revealjs();
    if let Some(provided) = provided {
        merge_revealjs(&mut merged, &provided);
    }
    Ok(merged)
}

/// The `index` section of the configuration file (AAP 0.4.4): the generated listing page.
///
/// Every key is optional (FR-3); an absent key takes the value of [`Index::default`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Index {
    /// `<title>` of `<site>/index.html`. Defaults to `Slides` (AAP 0.4.4, DR-2).
    #[serde(default = "default_index_title")]
    pub title: String,

    /// Custom index template, resolved relative to the config file. `None` selects the embedded
    /// `templates/index.html.j2`, and a supplied template replaces it completely (AAP 0.4.5).
    #[serde(default)]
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
/// templates and the favicon do not, because they belong to the site rather than to one deck.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Slides {
    /// Custom deck template, resolved relative to the config file. `None` selects the embedded
    /// `templates/slide.html.j2`, and a supplied template replaces it completely (AAP 0.4.5).
    #[serde(default)]
    pub template: Option<PathBuf>,

    /// reveal.js theme name under `revealjs/dist/theme/`, without `.css`. Defaults to `black`;
    /// warning D-8 reports a name that is not bundled.
    #[serde(default = "default_theme")]
    pub theme: String,

    /// highlight.js theme name under `revealjs/plugin/highlight/`, without `.css`. Defaults to
    /// `monokai`; warning D-9 reports a name that is not bundled.
    #[serde(default = "default_highlight_theme")]
    pub highlight_theme: String,

    /// Favicon copied to the site root and linked from every page. `None` emits no link.
    #[serde(default)]
    pub favicon: Option<PathBuf>,

    /// Horizontal slide separator, passed to the reveal.js Markdown plugin as `data-separator`.
    /// Defaults to `^\r?\n---\r?\n$`.
    #[serde(default = "default_separator")]
    pub separator: String,

    /// Vertical slide separator, passed as `data-separator-vertical`. Defaults to
    /// `^\r?\n--\r?\n$`.
    #[serde(default = "default_separator_vertical")]
    pub separator_vertical: String,

    /// Speaker-notes separator, passed as `data-separator-notes`. Defaults to `^Notes?:`.
    #[serde(default = "default_separator_notes")]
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
/// it omits. A key this struct does not know is reported as a warning by [`unknown_config_keys`]
/// rather than rejected, which is why this module denies no unknown field anywhere and why the
/// typed parse in `config::mod` must not either (AAP 0.3.1, DR-17).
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

/// Returns the keys a config document sets that the contract does not define (AAP 0.4.7, D-5).
///
/// The walk covers the top level and the inside of `index` and `slides` only. Keys inside
/// `revealjs` are never reported: that map is deliberately open, because every reveal.js option
/// passes through to `Reveal.initialize` untouched (AAP 0.9.2). Section keys come back as dotted
/// paths (`index.nav`, `slides.title`) and top-level keys by their bare name (`foo`), in document
/// order and without duplicates. That string is exactly what `src/error.rs` interpolates into the
/// D-5 warning, so `config::mod` and `src/cli.rs` pass it through unmodified.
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
        if let Some(name) = key.as_str() {
            if !known.contains(&name) {
                push_unique(unknown, format!("{prefix}.{name}"));
            }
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
