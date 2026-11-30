//! Template rendering: the `minijinja` environment, the template sources and the deck context.
//!
//! [`Templates`] resolves the two page templates a build renders — the embedded
//! `templates/slide.html.j2` and `templates/index.html.j2` of [`crate::assets`], or the user files
//! named by `slides.template` and `index.template` (AAP 0.4.1, 0.4.5) — [`environment`] registers
//! them in a `minijinja` [`Environment`], [`slide_context`] builds the twelve variables a deck page
//! receives (AAP 0.9.3), and [`render`] and [`render_deck`] turn a context into HTML, reporting a
//! parse, render or undefined-variable fault as D-12 (`template '<template>' line <n>: <detail>`,
//! exit 1).
//!
//! # A user template stays inside the tree its path is named in
//!
//! `slides.template` and `index.template` resolve against the config file's directory — the working
//! directory when the run has no config file — and a path that leaves that directory is refused with
//! D-12 instead of read: lexically through `..`, as an absolute path elsewhere, or through a symbolic
//! link whose target is outside. That is DR-23's discipline, which keeps every path-bearing surface
//! inside the tree it is resolved against, applied to the one surface that reads a file and then
//! evaluates it as a `minijinja` template (AAP 0.4.7). Refusing rather than falling back to the
//! embedded template is what the author's own choice of path demands: the file they named either
//! renders or is reported, and no page is written from a template nobody asked for.
//!
//! # What this module owns, and what it deliberately does not
//!
//! FR-6's embedding rule is here: a deck's Markdown reaches the page as text inside
//! `<section data-markdown><textarea data-template>…</textarea></section>`, which reveal.js's
//! Markdown plugin parses in the browser — this crate never parses Markdown (assumption A3). The
//! body is therefore carried by [`escape_textarea`], which neutralises any `</textarea` sequence in
//! it without touching another byte.
//!
//! Precedence is *not* re-implemented here. Front matter over config file over built-in default
//! (AAP 0.4.5) is `crate::config::frontmatter`'s, so a [`DeckSettings`] arrives at [`slide_context`]
//! already resolved, `base` included.
//!
//! # Escaping follows the page role, not the template's name
//!
//! [`environment`] installs an auto-escape callback that answers [`AutoEscape::Html`] for every
//! template registered in it, so both pages this crate renders are HTML-escaped whatever their files
//! are called (AAP 0.9.3, 0.10.2). `minijinja`'s own default would decide from the name alone: it
//! strips a trailing `.j2`, `.jinja` or `.jinja2` and then escapes only `.html`, `.htm` and `.xml`.
//! For a template the author named through `slides.template` or `index.template`, that would tie the
//! escaping of author text to a file name the author chose, so `slides.template: deck.tmpl` would
//! reach the page with a deck title — taken from the first `# ` line of third-party Markdown —
//! rendered raw. Installing the callback removes the dependency: a user template gets the same
//! guarantee as the shipped `slide.html.j2` and `index.html.j2` whatever it is named.
//!
//! Safe strings bypass escaping altogether, so the values this crate composed keep reaching the page
//! as they were spelled (below), and a template that genuinely wants raw output keeps `|safe`.
//!
//! The two halves of every context are split by what produced a value, not by what it contains. A
//! value the author supplied — `title`, `theme`, `highlight_theme`, `favicon`, the three separators
//! — stays an ordinary value, so that escaping is what keeps an unbundled theme name from injecting
//! into the attribute that names it. A value this crate composed — `base`, `markdown`,
//! `revealjs_config`, each plugin entry's `script` and support lists, and each index entry's `url` —
//! is handed over as a safe string, because escaping it would write every `/` as `&#x2f;` and the
//! page would no longer carry the spelled path the payload was written at. The escaped spelling
//! happens to work in a browser, which decodes a reference before resolving the URL, but the
//! emitted bytes would then differ from the contract and every raw-byte assertion would have to
//! decode entities to read the page.
//!
//! # The plugin order of AAP 0.9.3 and PF-3
//!
//! [`plugin_views`] emits one entry per configured plugin, in the configured order, carrying the
//! bundle path of the vendored reveal.js 5.2.1 tree and the JavaScript global that bundle defines
//! (`RevealMath.KaTeX` for `math`, never a bare `RevealMath`). Only `math` carries support files,
//! and the templates emit them ahead of the plugin's own `<script>` so the vendored typesetter
//! exists when the plugin initialises.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use minijinja::{AutoEscape, Environment, Error as MinijinjaError, UndefinedBehavior, Value};

use crate::assets;
use crate::builder::discover;
use crate::config::frontmatter::DeckSettings;
use crate::config::schema::{Config, PluginName, RevealjsMap};
use crate::error::MkslidesError;

/// Name the embedded deck template is registered under, and the name D-12 prints for it (AAP 0.9.3).
///
/// The `templates/` prefix matches the path the file has in the repository, so the diagnostic shows
/// a path a reader can open. Escaping does not depend on the `.html.j2` suffix: [`environment`]
/// escapes every template it registers (module documentation).
pub const SLIDE_TEMPLATE_NAME: &str = "templates/slide.html.j2";

/// Name the embedded index template is registered under, and the name D-12 prints for it
/// (AAP 0.9.3). Escaped by the environment like [`SLIDE_TEMPLATE_NAME`], not by its suffix.
pub const INDEX_TEMPLATE_NAME: &str = "templates/index.html.j2";

/// The `revealjs` key the template must not see inside its `revealjs_config` (AAP 0.9.3).
///
/// `Reveal.initialize` receives the plugin globals separately, from the same template, so a
/// `plugins` key left inside the options object would either be overwritten or would fight it.
const PLUGINS_OPTION: &str = "plugins";

/// The 10 ASCII bytes whose case-insensitive occurrence [`escape_textarea`] neutralises (AAP 0.9.1).
///
/// The trailing `>` is deliberately not part of it: `</textarea>` and `</textarea >` both open with
/// these bytes, and matching the shorter prefix catches both.
const TEXTAREA_CLOSE: &[u8] = b"</textarea";

/// Which of the two page templates is meant.
///
/// `Slide` is one deck's page and `Index` is the listing page every build writes (AAP 0.4.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TemplateKind {
    /// The deck template: `slides.template`, else the embedded `templates/slide.html.j2`.
    Slide,
    /// The index template: `index.template`, else the embedded `templates/index.html.j2`.
    Index,
}

/// One resolved template: the name the environment registers it under, and its text.
///
/// The embedded templates are borrowed from [`crate::assets`] rather than copied, and a user
/// template owns the path it was resolved from and the text read from it, so a build reads each
/// user file exactly once (AAP 0.4.1).
#[derive(Debug, Clone)]
struct TemplateSource {
    /// Registered name; what D-12 prints, and what a `minijinja` error reports as its name.
    name: Cow<'static, str>,
    /// The template text, as shipped or as read from the user's file.
    source: Cow<'static, str>,
}

impl TemplateSource {
    /// Wraps one of the embedded templates, which is compiled into the binary (AAP 0.7.3).
    fn embedded(name: &'static str, source: &'static str) -> Self {
        Self {
            name: Cow::Borrowed(name),
            source: Cow::Borrowed(source),
        }
    }

    /// Reads a user template from disk, naming it by the path it was resolved to.
    ///
    /// AAP 0.4.7 has no row for an unreadable template, and D-12 is the only template-scoped row, so
    /// the failure is reported there with line 1: the run then exits 1 during the plan phase, before
    /// the site dir is touched, instead of failing part-way through a build.
    fn user(template: &Path) -> Result<Self, MkslidesError> {
        let name = template.display().to_string();
        match fs::read_to_string(template) {
            Ok(source) => Ok(Self {
                name: Cow::Owned(name),
                source: Cow::Owned(source),
            }),
            Err(error) => Err(MkslidesError::TemplateError {
                template: name,
                line: 1,
                detail: format!("failed to read the template: {error}"),
            }),
        }
    }

    fn name(&self) -> &str {
        self.name.as_ref()
    }

    fn source(&self) -> &str {
        self.source.as_ref()
    }
}

/// The two page templates a build renders: the embedded pair, or the user's replacements.
///
/// A user template replaces its embedded counterpart completely — it is never concatenated with it
/// or fallen back to when rendering fails (AAP 0.4.5). Both are resolved once per build by
/// [`Templates::resolve`], so no template is read twice and no stale text survives into a rebuild.
#[derive(Debug, Clone)]
pub struct Templates {
    /// The deck template (`slides.template`).
    slide: TemplateSource,
    /// The index template (`index.template`).
    index: TemplateSource,
}

impl Templates {
    /// Resolves the slide and index templates from `config` (AAP 0.4.1, 0.4.5).
    ///
    /// `slides.template` and `index.template` are optional; when one is absent its embedded
    /// template is used. A relative path is joined to `config_dir` — the config file's directory,
    /// as `crate::config::load` reports it — and an absolute path is read where it is, which is what
    /// makes a template path mean the same thing from any working directory.
    ///
    /// Either spelling must stay inside `resolve_base` — that directory, or the working directory
    /// when there is no config file. A path that leaves it is refused and never read, and it is never
    /// answered with the embedded template either: the author named that file, so a template either
    /// renders from it or is reported. Containment is `discover::is_inside_dir`'s, which compares
    /// both sides in the filesystem's own shape, so a symbolic link inside the tree whose target is
    /// outside is refused as well (DR-23, module documentation).
    ///
    /// # Errors
    ///
    /// Returns [`MkslidesError::TemplateError`] when a named template resolves outside
    /// `resolve_base`, or cannot be read. Both are D-12, the only template-scoped row of AAP 0.4.7,
    /// and the run exits 1 during the plan phase, before the site dir is touched.
    pub fn resolve(config: &Config, config_dir: Option<&Path>) -> Result<Templates, MkslidesError> {
        Ok(Templates {
            slide: resolve_template(
                config.slides.template.as_deref(),
                config_dir,
                SLIDE_TEMPLATE_NAME,
                assets::SLIDE_TEMPLATE,
            )?,
            index: resolve_template(
                config.index.template.as_deref(),
                config_dir,
                INDEX_TEMPLATE_NAME,
                assets::INDEX_TEMPLATE,
            )?,
        })
    }

    /// The template's registered name — what the D-12 diagnostic prints (AAP 0.4.7).
    ///
    /// For an embedded template this is [`SLIDE_TEMPLATE_NAME`] or [`INDEX_TEMPLATE_NAME`]; for a
    /// user template it is the path it was resolved to, so the reader can open the file named.
    pub fn name(&self, kind: TemplateKind) -> &str {
        self.entry(kind).name()
    }

    fn entry(&self, kind: TemplateKind) -> &TemplateSource {
        match kind {
            TemplateKind::Slide => &self.slide,
            TemplateKind::Index => &self.index,
        }
    }
}

/// Resolves one configured template path, falling back to the embedded text.
///
/// A configured path is resolved and contained by [`contained_template`] before anything is read, so
/// the D-12 refusal of a path outside [`resolve_base`] happens here rather than in the reader.
fn resolve_template(
    requested: Option<&Path>,
    config_dir: Option<&Path>,
    embedded_name: &'static str,
    embedded_source: &'static str,
) -> Result<TemplateSource, MkslidesError> {
    match requested {
        None => Ok(TemplateSource::embedded(embedded_name, embedded_source)),
        Some(requested) => TemplateSource::user(&contained_template(requested, config_dir)?),
    }
}

/// The directory a configured template path is resolved against, and has to stay inside.
///
/// A relative `slides.template` or `index.template` is joined to the config file's directory, so that
/// directory is the tree the author named the template in; an absolute path is read where it is, and
/// this is the tree it must still be inside for the same reason. A run with no config file cannot name
/// a template at all (nothing but the config file sets either key), and `None` then means the working
/// directory, which is the base a relative path resolves against anyway.
fn resolve_base(config_dir: Option<&Path>) -> &Path {
    config_dir.unwrap_or(Path::new("."))
}

/// Joins a configured template path to the config file's directory unless it is absolute.
///
/// This is the resolution rule on its own, and every caller that is about to read the file passes the
/// result through [`contained_template`]: the join says which path was named, and containment is a
/// separate question about it. `configured_template_paths` shares both, so the paths `serve` snapshots
/// cannot drift from the ones a build resolves.
///
/// A run with no config file cannot name a template, so `None` leaves the path as the user wrote it
/// rather than inventing a base directory; the working directory is then what a relative path means,
/// which is why [`resolve_base`] answers the same `None` with `.`.
fn resolve_against(path: &Path, config_dir: Option<&Path>) -> PathBuf {
    match config_dir {
        Some(dir) if !path.is_absolute() => dir.join(path),
        _ => path.to_path_buf(),
    }
}

/// The path a build reads a configured template from, or the D-12 refusal when it leaves its base.
///
/// A template is the author's own choice of file, but it is read and then evaluated as a `minijinja`
/// template, so it is confined to the tree the configuration names it in exactly as a referenced asset
/// is confined to the input root (DR-23, D-11). [`discover::is_inside_dir`] compares both sides in the
/// shape [`discover::resolved_location`] gives them, so the three spellings of one escape — `..`, an
/// absolute path elsewhere, a symbolic link to a target outside — all end up refused, and a link that
/// stays inside is not.
///
/// The refusal is D-12 rather than a warning: no file is read, so there is no page to write, and the
/// run exits 1 during the plan phase. The detail names the base the path escaped, which is the value
/// the author has to change.
fn contained_template(
    requested: &Path,
    config_dir: Option<&Path>,
) -> Result<PathBuf, MkslidesError> {
    let base = resolve_base(config_dir);
    let resolved = resolve_against(requested, config_dir);
    if discover::is_inside_dir(base, &resolved) {
        return Ok(resolved);
    }
    Err(MkslidesError::TemplateError {
        template: resolved.display().to_string(),
        line: 1,
        detail: format!(
            "resolves outside {}; a template must stay inside the directory its path is relative to",
            base.display()
        ),
    })
}

/// The template files `config` names, resolved exactly as [`Templates::resolve`] resolves them
/// (`FR-12`).
///
/// `serve` needs this list *before* a build exists to report it: [`crate::builder::BuildOutcome`]'s
/// `watch_paths` names the same files, but only once [`crate::builder::build_site`] has returned, and
/// `serve` snapshots its sources before the initial build so it can tell what a change written
/// during the build-and-arm interval touched (`FR-12`). A custom template is a source of the served
/// site like any deck — editing it must rebuild and reload the preview — and because
/// `slides.template` and `index.template` resolve against the config file's directory it usually sits
/// outside the deck source `PATH`, where no walk of `PATH` reaches it. Resolving it here, through the
/// one rule [`Templates::resolve`] uses, is what lets that snapshot cover it without a second copy of
/// the resolution rule.
///
/// The deck template comes first and the index template second, and a template the configuration does
/// not name is absent rather than reported as its embedded counterpart: the embedded templates are
/// compiled into the binary and cannot change on disk. A path `contained_template` refuses is absent
/// for the same reason a missing or unreadable one is: the build that follows reports it as D-12, and a
/// file no page is rendered from is not a source of the served site.
pub fn configured_template_paths(config: &Config, config_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for requested in [
        config.slides.template.as_deref(),
        config.index.template.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        if let Ok(resolved) = contained_template(requested, config_dir) {
            paths.push(resolved);
        }
    }
    paths
}

/// Builds the `minijinja` environment with both templates registered (AAP 0.9.3).
///
/// Auto-escaping is installed here rather than left to `minijinja`'s default, which keys on the
/// template's name: every page this crate renders is HTML, and a user template is named by the
/// author, so the callback answers [`AutoEscape::Html`] for all of them (module documentation).
/// Safe strings bypass escaping, so the values this crate composed still reach the page as spelled.
///
/// Undefined variables are fatal: [`UndefinedBehavior::Strict`] makes a template that reads a
/// variable the context does not carry the D-12 error the contract requires, rather than silently
/// rendering an empty string.
///
/// Returns a `Result` rather than the plain [`Environment`] of AAP 0.9.1's sketch because
/// `Environment::add_template` parses the template and can fail, and AAP 0.4.7's D-12 makes a
/// template parse error a hard error (exit 1); reporting it here is the only way to honour that row.
///
/// # Errors
///
/// Returns [`MkslidesError::TemplateError`], naming the template and the line, when a template does
/// not parse.
pub fn environment(templates: &Templates) -> Result<Environment<'_>, MkslidesError> {
    let mut env = Environment::new();
    // Escaping is a property of the page, not of the name the author gave the template.
    env.set_auto_escape_callback(|_| AutoEscape::Html);
    env.set_undefined_behavior(UndefinedBehavior::Strict);

    for kind in [TemplateKind::Slide, TemplateKind::Index] {
        let entry = templates.entry(kind);
        env.add_template(entry.name(), entry.source())
            .map_err(|error| template_error(&error, entry.name()))?;
    }

    Ok(env)
}

/// `""` at the site root, else one `"../"` per directory level (AAP 0.9.3).
///
/// This is the `base` prefix every link a deck page emits starts with, so a deck at `a/b/deck.html`
/// reaches the payload at `../../revealjs/…` and a deck at the site root reaches it at `revealjs/…`.
/// The result ends in `/` unless it is empty, so a caller concatenates it without a separator.
pub fn base_for(rel_dir_depth: usize) -> String {
    "../".repeat(rel_dir_depth)
}

/// Neutralises every `</textarea` in a deck body so the Markdown cannot close its own element.
///
/// The rule is AAP 0.9.1's and it is deliberately minimal: for each case-insensitive occurrence of
/// the 10 bytes `</textarea`, only the leading `<` is replaced, by the reference `&lt;`. Three
/// consequences follow, and all three are load-bearing:
///
/// * The HTML parser decodes `&lt;` back to `<` when the browser reads `textarea.value`, so reveal.js
///   receives the author's original text — the escape is reversible, not destructive.
/// * Nothing else is rewritten. Line endings in particular are copied through untouched, so a CRLF
///   deck keeps every `\r\n` and the embedded-Markdown comparison of SC-7 sees the same bytes it
///   would have seen unescaped.
/// * No trailing `>` is required: `</TEXTAREA>`, `</TextArea>` and `</textarea >` are all caught,
///   and so is the harmless `</textareax`, because the prefix is what is matched.
pub fn escape_textarea(body: &str) -> String {
    let bytes = body.as_bytes();
    let mut escaped = String::with_capacity(body.len());
    let mut copied = 0;
    let mut cursor = 0;

    while cursor + TEXTAREA_CLOSE.len() <= bytes.len() {
        let candidate = &bytes[cursor..cursor + TEXTAREA_CLOSE.len()];
        if bytes[cursor] == b'<' && candidate.eq_ignore_ascii_case(TEXTAREA_CLOSE) {
            escaped.push_str(&body[copied..cursor]);
            escaped.push_str("&lt;");
            // The matched `<` is ASCII, so `cursor + 1` is a character boundary, and the rest of the
            // match is copied with the ordinary run that follows it.
            cursor += 1;
            copied = cursor;
        } else {
            cursor += 1;
        }
    }

    escaped.push_str(&body[copied..]);
    escaped
}

/// One entry of a deck page's `plugins` list, as the templates consume it (AAP 0.9.3, DR-22).
///
/// `name` is the JavaScript global the bundle defines and not the configured plugin name: the
/// template appends it to the `plugins` array of `Reveal.initialize`, which takes the globals.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PluginView {
    /// The global the bundle defines, e.g. `RevealMarkdown` or `RevealMath.KaTeX`.
    pub name: String,
    /// The site-root-relative bundle that defines it, e.g. `revealjs/plugin/markdown/markdown.js`.
    pub script: String,
    /// Stylesheets the bundle needs loaded first, site-root-relative (empty for five of the six).
    pub support_styles: Vec<String>,
    /// Scripts the bundle needs loaded first, site-root-relative (empty for five of the six).
    pub support_scripts: Vec<String>,
}

/// Maps the configured plugin list to the template's plugin entries, preserving the configured
/// order (AAP 0.9.3, DR-22, PF-3).
///
/// The paths, globals and support files all come from [`PluginName`]'s own accessors, so there is
/// one table rather than two: `revealjs/plugin/<name>/<name>.js`, the 5.2.1 layout, and the vendored
/// KaTeX stylesheet and script ahead of `revealjs/plugin/math/math.js` for `math` alone.
pub fn plugin_views(plugins: &[PluginName]) -> Vec<PluginView> {
    plugins
        .iter()
        .map(|plugin| PluginView {
            name: plugin.js_global().to_owned(),
            script: plugin.script().to_owned(),
            support_styles: owned_paths(plugin.support_styles()),
            support_scripts: owned_paths(plugin.support_scripts()),
        })
        .collect()
}

/// Copies a static list of site-relative payload paths into owned strings for the context.
fn owned_paths(paths: &'static [&'static str]) -> Vec<String> {
    paths.iter().map(|path| (*path).to_owned()).collect()
}

/// Builds the `plugins` value the templates iterate, with every crate-composed path safe
/// (AAP 0.9.3, DR-22).
///
/// [`plugin_views`] stays the single table of plugin paths, and this function only decides how each
/// field reaches the page: `script`, `support_styles` and `support_scripts` are the build's own
/// site-relative paths, so they are handed over as safe strings and the page carries them spelled
/// with plain `/`; `name` is the bundle's JavaScript global and stays an ordinary value. A
/// `Value::from_serialize` of values preserves each one as it is, safe marker included, so nesting
/// them in maps and sequences does not lose it.
fn plugin_context(plugins: &[PluginName]) -> Value {
    let entries: Vec<Value> = plugin_views(plugins)
        .into_iter()
        .map(|view| {
            let mut entry: BTreeMap<&'static str, Value> = BTreeMap::new();
            entry.insert("name", Value::from(view.name));
            entry.insert("script", Value::from_safe_string(view.script));
            entry.insert("support_styles", safe_paths(view.support_styles));
            entry.insert("support_scripts", safe_paths(view.support_scripts));
            Value::from_serialize(entry)
        })
        .collect();

    Value::from_serialize(entries)
}

/// Wraps a plugin's support paths as a sequence of safe strings (AAP 0.9.3).
fn safe_paths(paths: Vec<String>) -> Value {
    Value::from_serialize(
        paths
            .into_iter()
            .map(Value::from_safe_string)
            .collect::<Vec<Value>>(),
    )
}

/// Serialises a deck's merged reveal options as the JSON object `Reveal.initialize` receives
/// (AAP 0.9.3).
///
/// A `plugins` key is removed if the author put one in `revealjs`: the template builds the plugin
/// array from the configured plugin list, and two sources for the same option would either collide
/// or silently win. `serde_json` writes no trailing comma, and the empty map — which cannot occur
/// from the config, whose default is `{"history": true}` — is still a JSON object.
///
/// # Errors
///
/// Returns [`MkslidesError::Other`] if the map cannot be serialised, which is a library failure with
/// no row in AAP 0.4.7 rather than anything the user can correct.
pub fn revealjs_config_json(map: &RevealjsMap) -> Result<String, MkslidesError> {
    let mut options = map.clone();
    options.remove(PLUGINS_OPTION);

    serde_json::to_string(&options).map_err(|error| {
        MkslidesError::Other(
            anyhow::Error::new(error).context("failed to serialise the revealjs options as JSON"),
        )
    })
}

/// Builds the deck page's context: the twelve variables of AAP 0.9.3, and no others.
///
/// | Variable | Value |
/// |----------|-------|
/// | `title`, `theme`, `highlight_theme`, the three separators | [`DeckSettings`]'s, already resolved |
/// | `favicon` | the site-root-relative, percent-encoded favicon path, or none when the config sets no favicon |
/// | `base` | [`DeckSettings`]'s, safe, because this crate composed it |
/// | `plugins` | [`plugin_views`] of `config.plugins`, its paths safe and its `name` ordinary |
/// | `revealjs_config` | [`revealjs_config_json`], safe, so it reaches the page as JSON |
/// | `markdown` | [`escape_textarea`] of `body`, safe, so the body is not escaped as text |
/// | `live` | whether the live-reload client is on the page |
///
/// Safe and ordinary values are split by their producer. Everything this crate composed — `base`,
/// `markdown`, `revealjs_config` and each plugin's `script` and support paths — is a safe string, so
/// the page carries it spelled as the payload was written: an escaped path would write every `/` as
/// `&#x2f;`. Everything the author supplied — `title`, `theme`, `highlight_theme`, `favicon` and the
/// three separators — stays an ordinary value and is escaped by the environment's auto-escaping
/// (see [`environment`]), whatever the template is named, which is what a template therefore needs
/// no `|safe` filter of its own to get, and what keeps an unbundled theme name from injecting into
/// the attribute that names it.
///
/// `body` is embedded exactly as given — the template owns the `<textarea>` and its column zero —
/// because indentation added here would become part of the author's Markdown.
///
/// # Errors
///
/// Returns [`MkslidesError::Other`] if the reveal options cannot be serialised, which is the only
/// fallible step.
pub fn slide_context(
    settings: &DeckSettings,
    config: &Config,
    favicon: Option<String>,
    body: &str,
    live: bool,
) -> Result<Value, MkslidesError> {
    let mut context: BTreeMap<&'static str, Value> = BTreeMap::new();
    context.insert("title", Value::from(settings.title.clone()));
    context.insert("theme", Value::from(settings.theme.clone()));
    context.insert(
        "highlight_theme",
        Value::from(settings.highlight_theme.clone()),
    );
    // `()` is the template's `none`: falsy for `{% if favicon %}` under strict undefined, which an
    // absent key would not be.
    context.insert(
        "favicon",
        favicon.map_or_else(|| Value::from(()), Value::from),
    );
    context.insert("base", Value::from_safe_string(settings.base().to_owned()));
    context.insert("plugins", plugin_context(&config.plugins));
    context.insert(
        "revealjs_config",
        Value::from_safe_string(revealjs_config_json(&settings.revealjs)?),
    );
    context.insert("markdown", Value::from_safe_string(escape_textarea(body)));
    context.insert("separator", Value::from(settings.separator.clone()));
    context.insert(
        "separator_vertical",
        Value::from(settings.separator_vertical.clone()),
    );
    context.insert(
        "separator_notes",
        Value::from(settings.separator_notes.clone()),
    );
    context.insert("live", Value::from(live));

    Ok(Value::from_serialize(&context))
}

/// Renders a deck page from the resolved slide template (AAP 0.9.3).
///
/// # Errors
///
/// Returns the same D-12 diagnostics as [`render`].
pub fn render_deck(
    env: &Environment<'_>,
    templates: &Templates,
    ctx: &Value,
) -> Result<String, MkslidesError> {
    render(env, templates.name(TemplateKind::Slide), ctx)
}

/// Renders any registered template, mapping a `minijinja` failure to D-12 (AAP 0.4.7).
///
/// The template named in the diagnostic is the one `minijinja` reports — a user template's path, or
/// the embedded template's registered name — falling back to `template_name` for an error that
/// carries no name, and its line falls back to 1 when the engine reports none.
///
/// # Errors
///
/// Returns [`MkslidesError::TemplateError`] when the template is not registered, does not parse, or
/// fails to render — an undefined variable included, since the environment is strict.
pub fn render(
    env: &Environment<'_>,
    template_name: &str,
    ctx: &Value,
) -> Result<String, MkslidesError> {
    let template = env
        .get_template(template_name)
        .map_err(|error| template_error(&error, template_name))?;
    template
        .render(ctx)
        .map_err(|error| template_error(&error, template_name))
}

/// Turns a `minijinja` error into the D-12 diagnostic, keeping `fallback_name` when it names none.
///
/// The detail is the engine's own description where it has one, so D-12 states the template and the
/// line once — `minijinja`'s `Display` for an error repeats both, which would read twice — and the
/// error kind otherwise.
fn template_error(error: &MinijinjaError, fallback_name: &str) -> MkslidesError {
    MkslidesError::TemplateError {
        template: error.name().unwrap_or(fallback_name).to_owned(),
        line: error.line().unwrap_or(1),
        detail: error
            .detail()
            .map_or_else(|| error.kind().to_string(), str::to_owned),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tempfile::TempDir;

    use super::*;
    use crate::config::frontmatter::{resolve_deck_settings, FrontMatter};

    /// The settings of a one-deck build whose body opens with `body`.
    fn settings_for(config: &Config, body: &str) -> DeckSettings {
        resolve_deck_settings(config, &FrontMatter::default(), body, Path::new("deck.md"))
    }

    /// A configuration that points `slides.template` at `template`.
    fn config_with_slide_template(template: &Path) -> Config {
        let mut config = Config::default();
        config.slides.template = Some(template.to_path_buf());
        config
    }

    /// A configuration that points `index.template` at `template`.
    fn config_with_index_template(template: &Path) -> Config {
        let mut config = Config::default();
        config.index.template = Some(template.to_path_buf());
        config
    }

    /// Renders the embedded deck template with a context built from `body`.
    fn render_embedded_slide(
        config: &Config,
        settings: &DeckSettings,
        favicon: Option<String>,
        body: &str,
        live: bool,
    ) -> String {
        let templates = Templates::resolve(config, None).expect("the embedded templates resolve");
        let env = environment(&templates).expect("the embedded templates parse");
        let ctx = slide_context(settings, config, favicon, body, live).expect("the context builds");
        render_deck(&env, &templates, &ctx).expect("the deck page renders")
    }

    /// Renders a user-owned deck template called `name` with the deck context built from `body`.
    ///
    /// The template prints the two author-supplied values a deck page carries and nothing else, so
    /// every `<`, `&`, `"` or `'` in the output came from a value the template escaped.
    fn render_user_slide(dir: &TempDir, name: &str, config: &Config, body: &str) -> String {
        let template = dir.path().join(name);
        fs::write(
            &template,
            r#"<title>{{ title }}</title><body data-theme="{{ theme }}">"#,
        )
        .expect("the template is written");
        let mut config = config.clone();
        config.slides.template = Some(template.clone());
        let settings = settings_for(&config, body);
        // The template lives in `dir`, so that is the directory the configuration names it in: a
        // build passes the config file's own directory here, never `None`.
        let templates =
            Templates::resolve(&config, Some(dir.path())).expect("the user template resolves");
        let env = environment(&templates).expect("the user template parses");
        let ctx = slide_context(&settings, &config, None, body, false).expect("the context builds");
        render_deck(&env, &templates, &ctx).expect("the deck page renders")
    }

    #[test]
    fn a_body_without_the_closing_sequence_is_returned_unchanged() {
        for body in [
            "",
            "plain text",
            "# Deck\n\n---\n\na < b\r\n",
            "<div></DIV>",
            "</ textarea>",
            "< /textarea>",
            "textareax",
            "<",
        ] {
            assert_eq!(escape_textarea(body), body, "{body:?} was rewritten");
        }
    }

    #[test]
    fn only_the_angle_bracket_of_the_closing_sequence_is_replaced() {
        assert_eq!(escape_textarea("a</textarea>b"), "a&lt;/textarea>b");
        assert_eq!(escape_textarea("</textarea>"), "&lt;/textarea>");
        assert_eq!(
            escape_textarea("</textarea></textarea>"),
            "&lt;/textarea>&lt;/textarea>"
        );
    }

    #[test]
    fn the_closing_sequence_is_matched_case_insensitively_without_its_angle_bracket() {
        // The 10-byte prefix `</textarea` is what is matched (AAP 0.9.1), so anything that opens
        // with it is caught, whether or not a `>` follows and whatever its case.
        for body in ["</TEXTAREA>", "</TextArea>", "</textarea >", "</textareax"] {
            assert_eq!(
                escape_textarea(body),
                format!("&lt;{}", &body[1..]),
                "{body:?} was not escaped as a prefix"
            );
        }
    }

    #[test]
    fn every_line_ending_survives_the_escape() {
        let body = "one\r\ntwo </textarea> three\r\nfour\r\n";
        let escaped = escape_textarea(body);

        assert_eq!(escaped, "one\r\ntwo &lt;/textarea> three\r\nfour\r\n");
        assert_eq!(
            escaped.matches("\r\n").count(),
            body.matches("\r\n").count(),
            "the escape normalised a line ending"
        );
        assert_eq!(escaped.len(), body.len() + 3, "only `&lt;` was added");
    }

    #[test]
    fn base_is_one_parent_prefix_per_directory_level() {
        assert_eq!(base_for(0), "");
        assert_eq!(base_for(1), "../");
        assert_eq!(base_for(3), "../../../");
    }

    #[test]
    fn the_default_plugins_keep_their_order_and_need_no_support_files() {
        let views = plugin_views(&[
            PluginName::Markdown,
            PluginName::Highlight,
            PluginName::Notes,
        ]);

        let names: Vec<&str> = views.iter().map(|view| view.name.as_str()).collect();
        assert_eq!(names, ["RevealMarkdown", "RevealHighlight", "RevealNotes"]);
        assert_eq!(views[0].script, "revealjs/plugin/markdown/markdown.js");
        for view in &views {
            assert!(
                view.support_styles.is_empty() && view.support_scripts.is_empty(),
                "{view:?} carries support files"
            );
        }
    }

    #[test]
    fn math_registers_its_katex_typesetter_and_the_vendored_support_files() {
        let views = plugin_views(&[PluginName::Math]);

        assert_eq!(views.len(), 1);
        let view = &views[0];
        assert_eq!(view.name, "RevealMath.KaTeX");
        assert_eq!(view.script, "revealjs/plugin/math/math.js");
        assert_eq!(view.support_styles, ["revealjs/katex/katex.min.css"]);
        assert_eq!(view.support_scripts, ["revealjs/katex/katex.min.js"]);
    }

    #[test]
    fn a_mixed_plugin_list_keeps_the_configured_order() {
        let views = plugin_views(&[PluginName::Math, PluginName::Zoom, PluginName::Markdown]);

        let names: Vec<&str> = views.iter().map(|view| view.name.as_str()).collect();
        assert_eq!(names, ["RevealMath.KaTeX", "RevealZoom", "RevealMarkdown"]);
    }

    #[test]
    fn the_default_reveal_options_serialise_as_the_history_object() {
        let serialised =
            revealjs_config_json(&Config::default().revealjs).expect("the built-in map serialises");

        assert_eq!(serialised, r#"{"history":true}"#);
    }

    #[test]
    fn a_plugins_key_inside_the_reveal_options_is_dropped() {
        let mut map = RevealjsMap::new();
        map.insert("history".to_owned(), serde_json::Value::Bool(false));
        map.insert("plugins".to_owned(), json!(["x"]));

        let serialised = revealjs_config_json(&map).expect("the map serialises");

        assert_eq!(serialised, r#"{"history":false}"#);
    }

    #[test]
    fn the_embedded_templates_are_used_when_the_config_names_none() {
        let templates =
            Templates::resolve(&Config::default(), None).expect("the embedded templates resolve");

        assert_eq!(templates.name(TemplateKind::Slide), SLIDE_TEMPLATE_NAME);
        assert_eq!(templates.name(TemplateKind::Index), INDEX_TEMPLATE_NAME);
    }

    #[test]
    fn a_relative_user_template_resolves_against_the_config_directory() {
        let dir = TempDir::new().expect("a temporary directory");
        fs::write(dir.path().join("slide.html"), "{{ title }}").expect("the template is written");
        let mut config = Config::default();
        config.slides.template = Some(PathBuf::from("slide.html"));

        let templates =
            Templates::resolve(&config, Some(dir.path())).expect("the relative template resolves");

        assert_eq!(
            templates.name(TemplateKind::Slide),
            dir.path().join("slide.html").display().to_string()
        );
    }

    /// The `D-12` refusal of a configured template that resolves outside the directory the
    /// configuration names it in, asserting the base it escaped is named and no byte of the file
    /// reached the diagnostic.
    ///
    /// The refusal is what `Templates::resolve` returns, which is the step before any template is
    /// read or rendered, so a page built from `SENTINEL` cannot exist: the contents below never leave
    /// the file.
    fn assert_refused_outside(
        config: &Config,
        config_dir: &Path,
        requested: &Path,
        expected_template: &Path,
    ) {
        let error = Templates::resolve(config, Some(config_dir))
            .expect_err("a template outside the config directory must be refused");

        match error {
            MkslidesError::TemplateError {
                template,
                line,
                detail,
            } => {
                assert_eq!(
                    template,
                    expected_template.display().to_string(),
                    "the diagnostic must name the resolved path for `{}`",
                    requested.display()
                );
                assert_eq!(line, 1, "a path that is refused has no template line");
                assert!(
                    detail.starts_with(&format!("resolves outside {}", config_dir.display())),
                    "the detail must name the base that was escaped: {detail}"
                );
                assert!(
                    detail.contains("must stay inside the directory its path is relative to"),
                    "the detail must state the rule: {detail}"
                );
                assert!(
                    !detail.contains("SENTINEL") && !detail.contains("failed to read"),
                    "the refusal must precede the read: {detail}"
                );
            }
            other => panic!("expected D-12, got {other:?}"),
        }
    }

    #[test]
    fn a_deck_template_outside_the_config_directory_is_refused_with_the_d12_diagnostic() {
        let dir = TempDir::new().expect("a temporary directory");
        let config_dir = dir.path().join("config");
        fs::create_dir(&config_dir).expect("the config directory is created");
        let outside = dir.path().join("escaped.html");
        fs::write(&outside, "SENTINEL {{ title }}").expect("the outside template is written");

        // Both spellings of one escape: a `..` segment, and an absolute path that names the same
        // file. A build reads them from a config file in `config_dir`, which is what confines them.
        for requested in [PathBuf::from("../escaped.html"), outside.clone()] {
            let config = config_with_slide_template(&requested);
            let expected = if requested.is_absolute() {
                requested.clone()
            } else {
                config_dir.join(&requested)
            };

            assert_refused_outside(&config, &config_dir, &requested, &expected);
        }

        assert!(outside.exists(), "the refused template is left in place");
    }

    #[test]
    fn an_index_template_outside_the_config_directory_is_refused_the_same_way() {
        let dir = TempDir::new().expect("a temporary directory");
        let config_dir = dir.path().join("config");
        fs::create_dir(&config_dir).expect("the config directory is created");
        let outside = dir.path().join("escaped.html");
        fs::write(&outside, "SENTINEL {{ title }}").expect("the outside template is written");

        for requested in [PathBuf::from("../escaped.html"), outside.clone()] {
            let config = config_with_index_template(&requested);
            let expected = if requested.is_absolute() {
                requested.clone()
            } else {
                config_dir.join(&requested)
            };

            assert_refused_outside(&config, &config_dir, &requested, &expected);
        }

        assert!(outside.exists(), "the refused template is left in place");
    }

    #[test]
    fn an_in_tree_template_resolves_and_renders_however_its_path_is_spelled() {
        let dir = TempDir::new().expect("a temporary directory");
        let template = dir.path().join("deck.html");
        fs::write(&template, "<title>{{ title }}</title>").expect("the template is written");

        // The two spellings containment must not disturb: a path relative to the config file's
        // directory, and an absolute path inside it.
        for requested in [PathBuf::from("deck.html"), template.clone()] {
            let mut config = Config::default();
            config.slides.template = Some(requested.clone());

            let templates = Templates::resolve(&config, Some(dir.path()))
                .expect("a template inside the config directory resolves");
            assert_eq!(
                templates.name(TemplateKind::Slide),
                template.display().to_string(),
                "`{}` did not resolve to the file itself",
                requested.display()
            );

            let env = environment(&templates).expect("the in-tree template parses");
            let settings = settings_for(&config, "# Deck\n");
            let ctx = slide_context(&settings, &config, None, "# Deck\n", false)
                .expect("the context builds");
            assert_eq!(
                render_deck(&env, &templates, &ctx).expect("the deck page renders"),
                "<title>Deck</title>",
                "`{}` did not render its page",
                requested.display()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_inside_the_config_directory_that_points_outside_it_is_refused() {
        let dir = TempDir::new().expect("a temporary directory");
        let config_dir = dir.path().join("config");
        fs::create_dir(&config_dir).expect("the config directory is created");
        let outside = dir.path().join("escaped.html");
        fs::write(&outside, "SENTINEL {{ title }}").expect("the outside template is written");
        std::os::unix::fs::symlink(&outside, config_dir.join("deck.html"))
            .expect("the link is created");
        let config = config_with_slide_template(Path::new("deck.html"));

        assert_refused_outside(
            &config,
            &config_dir,
            Path::new("deck.html"),
            &config_dir.join("deck.html"),
        );
    }

    #[test]
    fn configured_templates_are_the_ones_a_build_would_resolve_and_only_those() {
        assert!(
            configured_template_paths(&Config::default(), None).is_empty(),
            "a configuration that names no template has none to report"
        );

        let dir = TempDir::new().expect("a temporary directory");
        let mut both = Config::default();
        both.slides.template = Some(PathBuf::from("tpl/slide.j2"));
        both.index.template = Some(PathBuf::from("tpl/index.j2"));
        assert_eq!(
            configured_template_paths(&both, Some(dir.path())),
            vec![
                dir.path().join("tpl/slide.j2"),
                dir.path().join("tpl/index.j2")
            ],
            "a relative template resolves against the config file's directory, deck template first"
        );

        let absolute = dir.path().join("elsewhere/slide.j2");
        let mut one = Config::default();
        one.slides.template = Some(absolute.clone());
        assert_eq!(
            configured_template_paths(&one, Some(dir.path())),
            vec![absolute],
            "an absolute path is used as given, and an unnamed template is not reported"
        );

        one.slides.template = Some(PathBuf::from("tpl/slide.j2"));
        assert_eq!(
            configured_template_paths(&one, None),
            vec![PathBuf::from("tpl/slide.j2")],
            "with no config file the path stays as the user wrote it"
        );
    }

    #[test]
    fn an_unreadable_user_template_is_reported_as_d12_at_line_one() {
        let dir = TempDir::new().expect("a temporary directory");
        let missing = dir.path().join("absent.html");
        let config = config_with_slide_template(&missing);

        // The file's own directory is the base, so containment holds and the read is what fails.
        let error = Templates::resolve(&config, Some(dir.path()))
            .expect_err("a missing template must fail");

        match error {
            MkslidesError::TemplateError {
                template,
                line,
                detail,
            } => {
                assert_eq!(template, missing.display().to_string());
                assert_eq!(line, 1);
                assert!(detail.contains("failed to read the template"), "{detail}");
            }
            other => panic!("expected D-12, got {other:?}"),
        }
    }

    #[test]
    fn a_user_template_escapes_plain_values_and_passes_safe_values_through() {
        let dir = TempDir::new().expect("a temporary directory");
        let template = dir.path().join("deck.html");
        fs::write(&template, "<p>{{ title }}</p><pre>{{ markdown }}</pre>")
            .expect("the template is written");
        let config = config_with_slide_template(&template);
        let templates =
            Templates::resolve(&config, Some(dir.path())).expect("the user template resolves");
        let env = environment(&templates).expect("the user template parses");

        let mut context: BTreeMap<&'static str, Value> = BTreeMap::new();
        context.insert("title", Value::from("<script>"));
        context.insert("markdown", Value::from_safe_string("<section>".to_owned()));
        let rendered = render(
            &env,
            templates.name(TemplateKind::Slide),
            &Value::from_serialize(&context),
        )
        .expect("the template renders");

        assert_eq!(rendered, "<p>&lt;script&gt;</p><pre><section></pre>");
    }

    #[test]
    fn a_user_template_escapes_the_author_supplied_values_whatever_its_name() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut config = Config::default();
        config.slides.theme = "a\"b'c&d".to_owned();
        // The deck title is the text of the first `# ` line, so third-party Markdown chooses it.
        let body = "# <script>alert(1)</script>\n";
        let escaped = "<title>&lt;script&gt;alert(1)&lt;&#x2f;script&gt;</title>\
                       <body data-theme=\"a&quot;b&#x27;c&amp;d\">";

        // `deck.tmpl` is the name the defect is reported through: not html-ish, so `minijinja`'s
        // default callback would escape nothing and the title would reach the page raw. The other
        // names prove the guarantee holds for any name the author picks, `deck` with none included.
        for name in [
            "deck.tmpl",
            "deck.j2",
            "deck.jinja2",
            "deck.html.j2",
            "deck",
        ] {
            let page = render_user_slide(&dir, name, &config, body);

            assert_eq!(page, escaped, "`{name}` did not escape the author's values");
            assert!(
                !page.contains("<script"),
                "an author value reached the page of `{name}` raw: {page}"
            );
        }
    }

    #[test]
    fn an_escaped_author_value_leaves_the_crate_composed_paths_unescaped() {
        let config = Config::default();
        let body = "# a<b>c & d\"e'f\n";
        let settings = settings_for(&config, body);

        let page = render_embedded_slide(&config, &settings, None, body, false);

        assert!(
            page.contains("<title>a&lt;b&gt;c &amp; d&quot;e&#x27;f</title>"),
            "the deck title must be escaped: {page}"
        );
        assert!(
            page.contains(r#"<script src="revealjs/plugin/markdown/markdown.js"></script>"#),
            "a crate-composed path must stay spelled with plain `/`: {page}"
        );
        assert!(
            !page.contains("&#x2f;"),
            "a safe value was escaped along with the author's: {page}"
        );
    }

    #[test]
    fn an_undefined_variable_is_a_template_error_naming_the_template_and_line() {
        let dir = TempDir::new().expect("a temporary directory");
        let template = dir.path().join("deck.html");
        fs::write(&template, "first line\n{{ missing }}\n").expect("the template is written");
        let config = config_with_slide_template(&template);
        let templates =
            Templates::resolve(&config, Some(dir.path())).expect("the user template resolves");
        let env = environment(&templates).expect("the user template parses");
        let empty: BTreeMap<&'static str, Value> = BTreeMap::new();

        let error = render(
            &env,
            templates.name(TemplateKind::Slide),
            &Value::from_serialize(&empty),
        )
        .expect_err("an undefined variable must fail");

        match error {
            MkslidesError::TemplateError {
                template: named,
                line,
                ..
            } => {
                assert_eq!(named, templates.name(TemplateKind::Slide));
                assert_eq!(line, 2, "the diagnostic points at the offending line");
            }
            other => panic!("expected D-12, got {other:?}"),
        }
    }

    #[test]
    fn a_template_that_does_not_parse_is_a_template_error_naming_the_template() {
        let dir = TempDir::new().expect("a temporary directory");
        let template = dir.path().join("deck.html");
        fs::write(&template, "first line\n{% endif %}\n").expect("the template is written");
        let config = config_with_slide_template(&template);
        let templates =
            Templates::resolve(&config, Some(dir.path())).expect("the user template resolves");

        let error = environment(&templates).expect_err("an unparsable template must fail");

        match error {
            MkslidesError::TemplateError {
                template: named,
                line,
                ..
            } => {
                assert_eq!(named, templates.name(TemplateKind::Slide));
                assert!(line >= 1, "a line is always reported, got {line}");
            }
            other => panic!("expected D-12, got {other:?}"),
        }
    }

    #[test]
    fn the_slide_context_carries_exactly_the_twelve_contract_variables() {
        let config = Config::default();
        let settings = settings_for(&config, "# Deck\n");
        let context =
            slide_context(&settings, &config, None, "# Deck\n", false).expect("the context builds");

        let mut keys: Vec<String> = context
            .try_iter()
            .expect("the context is a map")
            .map(|key| key.to_string())
            .collect();
        keys.sort();

        assert_eq!(
            keys,
            [
                "base",
                "favicon",
                "highlight_theme",
                "live",
                "markdown",
                "plugins",
                "revealjs_config",
                "separator",
                "separator_notes",
                "separator_vertical",
                "theme",
                "title",
            ]
        );
        assert_eq!(
            context
                .get_attr("markdown")
                .expect("markdown is present")
                .to_string(),
            "# Deck\n"
        );
        assert_eq!(
            context
                .get_attr("revealjs_config")
                .expect("the options are present")
                .to_string(),
            r#"{"history":true}"#
        );
    }

    #[test]
    fn the_embedded_deck_template_embeds_the_body_at_column_zero() {
        let config = Config::default();
        let settings = settings_for(&config, "# Deck\n");

        let page = render_embedded_slide(
            &config,
            &settings,
            None,
            "# Deck\n\nbody </textarea> tail\n",
            false,
        );

        assert!(page.starts_with("<!DOCTYPE html>"), "{page}");
        assert!(page.contains(r#"<html lang="en">"#), "{page}");
        assert!(page.contains("<title>Deck</title>"), "{page}");
        assert!(
            page.contains(
                "<textarea data-template># Deck\n\nbody &lt;/textarea> tail\n</textarea>"
            ),
            "the body is embedded unindented and escaped: {page}"
        );
        assert!(
            page.contains(r#"<link rel="stylesheet" href="revealjs/dist/theme/black.css">"#),
            "{page}"
        );
        assert!(
            page.contains(
                r#"<link rel="stylesheet" href="revealjs/plugin/highlight/monokai.css">"#
            ),
            "{page}"
        );
        assert!(
            page.contains(r#"data-separator="^\r?\n---\r?\n$""#),
            "{page}"
        );
        assert!(
            page.contains(r#"data-separator-vertical="^\r?\n--\r?\n$""#),
            "{page}"
        );
        assert!(
            page.contains(r#"data-separator-notes="^Notes?:""#),
            "{page}"
        );
        assert!(
            page.contains(r#""history":true"#),
            "the reveal options must reach the script unserialised as HTML: {page}"
        );
        assert!(page.contains("RevealMarkdown"), "{page}");
        assert!(page.contains("RevealHighlight"), "{page}");
        assert!(page.contains("RevealNotes"), "{page}");
        assert!(
            !page.contains("rel=\"icon\""),
            "no favicon is configured: {page}"
        );
        assert!(
            !page.contains("__mkslides/live.js"),
            "a build emits no live client: {page}"
        );
        assert!(
            !page.contains("katex.min"),
            "the default plugins load no typesetter: {page}"
        );
    }

    #[test]
    fn a_favicon_and_the_live_client_appear_only_when_the_context_carries_them() {
        let config = Config::default();
        let settings = settings_for(&config, "# Deck\n");

        let page = render_embedded_slide(
            &config,
            &settings,
            Some("favicon.png".to_owned()),
            "# Deck\n",
            true,
        );

        assert!(
            page.contains(r#"<link rel="icon" href="favicon.png">"#),
            "{page}"
        );
        assert!(
            page.contains(r#"<script src="__mkslides/live.js"></script>"#),
            "{page}"
        );
    }

    #[test]
    fn the_resolved_theme_and_base_reach_the_stylesheet_and_script_links() {
        let mut config = Config::default();
        config.slides.theme = "dracula".to_owned();
        let front_matter = FrontMatter {
            highlight_theme: Some("zenburn".to_owned()),
            ..FrontMatter::default()
        };
        let settings =
            resolve_deck_settings(&config, &front_matter, "# Deck\n", Path::new("a/b/deck.md"))
                .with_base(base_for(2));

        let page = render_embedded_slide(&config, &settings, None, "# Deck\n", false);

        assert!(
            page.contains(
                r#"<link rel="stylesheet" href="../../revealjs/dist/theme/dracula.css">"#
            ),
            "{page}"
        );
        assert!(
            page.contains(
                r#"<link rel="stylesheet" href="../../revealjs/plugin/highlight/zenburn.css">"#
            ),
            "{page}"
        );
        assert!(
            page.contains(r#"<script src="../../revealjs/dist/reveal.js"></script>"#),
            "{page}"
        );
        assert!(page.contains("<title>Deck</title>"), "{page}");
    }

    #[test]
    fn a_crate_composed_path_reaches_the_page_without_an_entity_reference() {
        let config = Config::default();
        let settings = settings_for(&config, "# Deck\n");

        let page = render_embedded_slide(&config, &settings, None, "# Deck\n", false);

        // The plugin bundles are paths this crate composed, so they arrive as safe strings and the
        // page carries them spelled with plain `/`: the bytes a reader greps are the bytes the
        // payload was written at, and no entity reference is left for a parser to decode.
        assert!(
            page.contains(r#"<script src="revealjs/dist/reveal.js"></script>"#),
            "{page}"
        );
        assert!(
            page.contains(r#"<script src="revealjs/plugin/notes/notes.js"></script>"#),
            "{page}"
        );
        assert_eq!(
            page.matches("revealjs/plugin/").count(),
            4,
            "the highlight theme link plus the three plugin bundles: {page}"
        );
        assert!(
            !page.contains("&#x2f;"),
            "a crate-composed path was escape-encoded: {page}"
        );
    }

    #[test]
    fn a_line_terminator_in_a_reveal_option_reaches_the_script_as_an_escape() {
        let mut config = Config::default();
        config
            .revealjs
            .insert("transition".to_owned(), json!("fade<\u{2028}>\u{2029}&"));
        let settings = settings_for(&config, "# Deck\n");

        let page = render_embedded_slide(&config, &settings, None, "# Deck\n", false);

        // The options ride in the script body as JSON, where `<` could close the element and
        // U+2028 and U+2029 are line terminators, so the guard the template applies writes each of
        // them as an escape a JSON parser reads back as the character the author wrote.
        assert!(
            page.contains(r#""transition":"fade\u003c\u2028\u003e\u2029\u0026""#),
            "{page}"
        );
        assert!(
            !page.contains('\u{2028}') && !page.contains('\u{2029}'),
            "a line terminator reached the script body raw: {page}"
        );
    }

    #[test]
    fn a_deck_configured_with_math_loads_katex_before_the_plugin() {
        let config = Config {
            plugins: vec![PluginName::Markdown, PluginName::Math],
            ..Config::default()
        };
        let settings = settings_for(&config, "# Deck\n");

        let page = render_embedded_slide(&config, &settings, None, "# Deck\n", false);

        let styles = page
            .find("revealjs/katex/katex.min.css")
            .expect("the KaTeX stylesheet is linked");
        let script = page
            .find("revealjs/katex/katex.min.js")
            .expect("the KaTeX script is linked");
        let plugin = page
            .find("revealjs/plugin/math/math.js")
            .expect("the math plugin is linked");
        assert!(
            styles < script && script < plugin,
            "the typesetter must precede the plugin: {styles} {script} {plugin}"
        );
        assert!(page.contains("RevealMath.KaTeX"), "{page}");
        assert!(
            !page.contains("RevealMath,"),
            "a bare RevealMath is the plugin factory: {page}"
        );
    }
}
