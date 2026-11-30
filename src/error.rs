//! Typed, user-facing diagnostics for the `mkslides` crate.
//!
//! This module owns the wording of every diagnostic the tool prints. The text of each variant is
//! exactly the message of AAP 0.4.7 (`D-1` … `D-17`) without its `error: ` / `warning: ` prefix:
//! the emitter adds the prefix, which is what lets `--strict` turn a warning into an error line
//! without editing a single word of it (AAP 0.4.8, `FR-13`).
//!
//! Three rules hold for everything here:
//!
//! * Only `stderr` is written, and the process is never exited from this module. A successful run
//!   leaves `stdout` empty (AAP 0.4.2), and the only exit codes are [`MkslidesError::exit_code`]
//!   (`1`) and `clap`'s own `2` for an argument error, which never reaches these types.
//! * `--strict` is a single switch rather than a condition spread through the pipeline: every step
//!   reports a warning through [`Diagnostics::warn`] and applies `?`, so the first escalated
//!   warning aborts the run on the caller's one existing error path (AAP 0.16.1).
//! * Values taken from the user's files or command line are escaped as they are rendered, so a
//!   diagnostic always occupies one line (AAP 0.4.7, 0.4.2) and the user's own text cannot forge
//!   an `error: ` or `warning: ` line. The one diagnostic that covers two lines is `D-16`, whose
//!   second line is the platform guidance sentence of AAP 0.6.1, which the tool writes itself.

use std::borrow::Cow;
use std::fmt::{Display, Write as _};
use std::path::{Path, PathBuf};

use thiserror::Error;

/// Guidance printed after [`MkslidesError::NoWebviewRuntime`] on Linux (AAP 0.6.1).
pub const WEBVIEW_GUIDANCE_LINUX: &str =
    "install libwebkit2gtk-4.1-0 and libgtk-3-0 (Debian/Ubuntu) or webkit2gtk4.1 and gtk3 (Fedora)";

/// Guidance printed after [`MkslidesError::NoWebviewRuntime`] on macOS (AAP 0.6.1).
pub const WEBVIEW_GUIDANCE_MACOS: &str = "macOS 11 or newer is required";

/// Guidance printed after [`MkslidesError::NoWebviewRuntime`] on Windows (AAP 0.6.1).
pub const WEBVIEW_GUIDANCE_WINDOWS: &str = "install the Microsoft Edge WebView2 Evergreen Runtime";

/// The names `plugins` accepts, in the order `D-7` lists them.
pub const ALLOWED_PLUGINS: &str = "markdown, highlight, notes, search, zoom, math";

/// Renders a value taken from the user so the diagnostic carrying it stays on one line (AAP 0.4.7,
/// 0.4.2).
///
/// Every control character prints as an escape: `\n`, `\r` and `\t` as those two-character
/// sequences, every other one as `\u{<lowercase hex>}`, and likewise U+2028 and U+2029, which a
/// terminal or a log reader may treat as line breaks. Everything else is left exactly as the user
/// wrote it — non-ASCII text, the `\` of a Windows path, quotes and `/` all print unchanged, as
/// "paths appear as given by the user" requires. A value with nothing to escape is borrowed, so
/// the ordinary diagnostic allocates nothing. `preview::window` prints the one line it builds itself
/// — the rebuild-failure message — through this too, so every diagnostic the crate prints is escaped
/// by one rule.
pub(crate) fn escaped(value: &str) -> Cow<'_, str> {
    if !value.chars().any(splits_a_line) {
        return Cow::Borrowed(value);
    }
    let mut out = String::with_capacity(value.len() + 4);
    for ch in value.chars() {
        match ch {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other if splits_a_line(other) => {
                // Writing to a `String` cannot fail, so the result carries no error to report.
                let _ = write!(out, "\\u{{{:x}}}", u32::from(other));
            }
            other => out.push(other),
        }
    }
    Cow::Owned(out)
}

/// Whether `ch` ends a line, or is read as ending one, inside a diagnostic (AAP 0.4.7, 0.4.2).
fn splits_a_line(ch: char) -> bool {
    ch.is_control() || ch == '\u{2028}' || ch == '\u{2029}'
}

/// Renders a path the way `escaped` renders text, so a path the user named cannot split a
/// diagnostic either (AAP 0.4.7, 0.4.2).
///
/// The `to_str` fast path keeps the borrow; a path that is not valid UTF-8 falls back to
/// `Path::display()`, which prints it lossily rather than failing the diagnostic.
fn escaped_path(path: &Path) -> Cow<'_, str> {
    match path.to_str() {
        Some(text) => escaped(text),
        None => Cow::Owned(escaped(&path.display().to_string()).into_owned()),
    }
}

/// Renders the stylesheet names a `D-8` / `D-9` message offers, comma-separated with one space and
/// on the message's single line (AAP 0.4.7, 0.4.2).
///
/// The list is the one the caller probed from the embedded payload, so a warning never names a
/// stylesheet the tool cannot serve and the crate keeps one source of truth for it.
fn joined(names: &[&str]) -> String {
    names.join(", ")
}

/// A fatal, user-facing error: one variant per error row of AAP 0.4.7.
///
/// Every variant prints on one line as `error: <Display>`, except
/// [`MkslidesError::NoWebviewRuntime`], whose second line is the platform guidance sentence of
/// AAP 0.6.1.
/// Paths render through `escaped_path` and free text through `escaped`, so a path that is not
/// valid UTF-8 is printed lossily instead of failing the diagnostic, and no value the user
/// supplied can add a line of its own.
#[derive(Debug, Error)]
pub enum MkslidesError {
    /// `D-1`: the `PATH` argument does not name an existing file or directory.
    #[error("path not found: {}", escaped_path(.path))]
    PathNotFound {
        /// The `PATH` as the user gave it.
        path: PathBuf,
    },

    /// `D-2`: `-f/--config-file` names a file that does not exist.
    ///
    /// An absent default `mkslides.yml` is not this error; it is silently replaced by the built-in
    /// defaults (AAP 0.4.3).
    #[error("config file not found: {}", escaped_path(.file))]
    ConfigFileNotFound {
        /// The config file as the user named it.
        file: PathBuf,
    },

    /// `D-3`: the config file is not valid YAML, or a key carries the wrong type.
    #[error(
        "invalid YAML in {} at line {}: {}",
        escaped_path(.file),
        .line,
        escaped(.detail)
    )]
    InvalidConfigYaml {
        /// The config file that failed to parse.
        file: PathBuf,
        /// 1-based line the parser reported.
        line: usize,
        /// The parser's own description of the problem.
        detail: String,
    },

    /// `D-4`: a deck's front matter is not valid YAML, or a field carries the wrong type.
    #[error(
        "invalid YAML in {} at line {}: {}",
        escaped_path(.deck),
        .line,
        escaped(.detail)
    )]
    InvalidFrontMatterYaml {
        /// The deck whose front matter failed to parse.
        deck: PathBuf,
        /// 1-based line, absolute in the deck file.
        line: usize,
        /// The parser's own description of the problem.
        detail: String,
    },

    /// `D-7`: `plugins` names something outside the fixed allowlist.
    #[error(
        "unknown plugin '{}' in {}; allowed: {}",
        escaped(.name),
        escaped_path(.file),
        ALLOWED_PLUGINS
    )]
    UnknownPlugin {
        /// The rejected plugin name.
        name: String,
        /// The config file, or the deck whose front matter, supplied it.
        file: PathBuf,
    },

    /// `D-12`: a template failed to parse or render, or read an undefined variable.
    #[error(
        "template '{}' line {}: {}",
        escaped(.template),
        .line,
        escaped(.detail)
    )]
    TemplateError {
        /// The template's name as the renderer knows it: a path for a user template, the built-in
        /// template's name otherwise.
        template: String,
        /// 1-based line inside the template, or `0` when the renderer reports none.
        line: usize,
        /// The renderer's own description of the problem.
        detail: String,
    },

    /// `D-13`: the site dir cannot be created or emptied, or a file in it cannot be written.
    #[error("site dir not writable: {}", escaped_path(.dir))]
    SiteDirNotWritable {
        /// The site dir as the user named it, or the default `site`.
        dir: PathBuf,
    },

    /// `D-14`: `PATH` is the site dir or lies inside it, so emptying the site dir would delete the
    /// user's own sources.
    #[error(
        "input path {} is inside the site dir {}",
        escaped_path(.path),
        escaped_path(.dir)
    )]
    InputInsideSiteDir {
        /// The `PATH` argument.
        path: PathBuf,
        /// The site dir it falls inside.
        dir: PathBuf,
    },

    /// `D-16`: the Webview runtime could not be initialised.
    ///
    /// AAP 0.4.7 fixes the row as the `error:` line followed by the platform guidance sentence
    /// from AAP 0.6.1 on a line of its own, so the reader learns what to install rather than only
    /// what failed; the sentence carries no label of its own. The line break before it is the
    /// tool's own, which is why only `detail` is escaped here.
    #[error("no WebView runtime: {}\n{guidance}", escaped(.detail))]
    NoWebviewRuntime {
        /// The runtime's own failure description.
        detail: String,
        /// The platform guidance sentence: one of [`WEBVIEW_GUIDANCE_LINUX`],
        /// [`WEBVIEW_GUIDANCE_MACOS`] or [`WEBVIEW_GUIDANCE_WINDOWS`].
        guidance: &'static str,
    },

    /// A warning escalated by `--strict` (AAP 0.4.8).
    ///
    /// The payload is the warning's own text, unchanged, so the escalated line reads
    /// `error: <same words as the warning>`. Keeping the text here is what makes strict mode a
    /// prefix change plus a stop, with no second wording to maintain.
    #[error("{0}")]
    EscalatedWarning(String),

    /// An unexpected I/O or library failure with no row in AAP 0.4.7.
    ///
    /// The build pipeline carries `anyhow` context through its stages and converts at the
    /// boundary, so this variant is the seam between `anyhow` and the typed user-facing set. The
    /// user is the one who has to change something (`NFR-8`), so the description renders the whole
    /// context chain on one line: the alternate form joins the links with `: `, which states what
    /// the tool was doing and then why it stopped, and only the last link names the underlying OS
    /// or decoder error. A failure with no context attached renders exactly as its own message.
    ///
    /// The joined text is escaped like any other text the pipeline assembled from what it read on
    /// disk, so a multi-line cause cannot split the diagnostic either.
    #[error("{}", escaped(&format!("{:#}", .0)))]
    Other(#[from] anyhow::Error),
}

impl MkslidesError {
    /// The process exit code this diagnostic produces.
    ///
    /// Always `1`: every row of AAP 0.4.7 is a user or config error (AAP 0.4.2). The tool's other
    /// code, `2`, belongs to `clap`'s argument errors and never reaches this type.
    pub fn exit_code(&self) -> i32 {
        1
    }

    /// Whether this error is a `--strict` escalation of a [`Warning`] rather than a hard failure.
    ///
    /// Lets a caller distinguish "the input was wrong" from "the input was fine but this run is
    /// strict", without inventing a second exit code.
    pub fn is_strict_warning(&self) -> bool {
        matches!(self, Self::EscalatedWarning(_))
    }
}

/// A non-fatal diagnostic: one variant per warning row of AAP 0.4.7, plus the teardown case
/// [`Warning::TempDirCleanup`].
///
/// The `Display` text carries no prefix — the emitter prepends `warning: `, or `error: ` when
/// `--strict` escalates it (AAP 0.4.8).
#[derive(Debug, Error)]
pub enum Warning {
    /// `D-5`: the config file carries a key the tool does not know, at the top level or inside
    /// `index` or `slides`.
    #[error("unknown config key '{}' in {}", escaped(.key), escaped_path(.file))]
    UnknownConfigKey {
        /// The unrecognised key, as written in the file.
        key: String,
        /// The config file that carries it.
        file: PathBuf,
    },

    /// `D-6`: a deck's front matter carries a key the tool does not know.
    #[error(
        "unknown front matter key '{}' in {}",
        escaped(.key),
        escaped_path(.deck)
    )]
    UnknownFrontMatterKey {
        /// The unrecognised key, as written in the front matter.
        key: String,
        /// The deck that carries it.
        deck: PathBuf,
    },

    /// `D-8`: `slides.theme`, or a deck's `theme`, is not one of the bundled stylesheets.
    #[error(
        "theme '{}' is not bundled; available: {}",
        escaped(.name),
        joined(.available)
    )]
    ThemeNotBundled {
        /// The theme name as the config or front matter spelled it.
        name: String,
        /// The theme names the embedded payload actually carries, in `D-8`'s order, probed by
        /// `assets::available_themes`, so the message offers only stylesheets the tool can serve.
        available: Vec<&'static str>,
    },

    /// `D-9`: `slides.highlight_theme`, or a deck's `highlight_theme`, is not one of the bundled
    /// highlight.js stylesheets.
    #[error(
        "highlight theme '{}' is not bundled; available: {}",
        escaped(.name),
        joined(.available)
    )]
    HighlightThemeNotBundled {
        /// The highlight theme name as the config or front matter spelled it.
        name: String,
        /// The highlight theme names the embedded payload actually carries, in `D-9`'s order,
        /// probed by `assets::available_highlight_themes`.
        available: Vec<&'static str>,
    },

    /// `D-10`: a deck references a local asset that does not exist.
    #[error(
        "missing asset '{}' referenced from {}",
        escaped(.asset),
        escaped_path(.deck)
    )]
    MissingAsset {
        /// The reference exactly as the deck wrote it.
        asset: String,
        /// The deck that references it.
        deck: PathBuf,
    },

    /// `D-11`: a referenced asset resolves outside `PATH`, so copying it would write outside the
    /// site directory the tool owns. The asset is skipped.
    #[error(
        "asset '{}' referenced from {} resolves outside {} and was not copied",
        escaped(.asset),
        escaped_path(.deck),
        escaped_path(.root)
    )]
    AssetOutsideRoot {
        /// The reference exactly as the deck wrote it.
        asset: String,
        /// The deck that references it.
        deck: PathBuf,
        /// The `PATH` argument the reference escapes.
        root: PathBuf,
    },

    /// A referenced asset whose destination is a payload file, so the copy is skipped: the payload
    /// the site cannot work without keeps its own bytes (`FR-7`).
    ///
    /// Not a row of AAP 0.4.7 — the table has no asset-versus-payload case — so it carries no
    /// D-number. It is reported and skipped in the same shape as `D-11`: the payload is written on
    /// every build and no page could stand in for it, while the site renders without the user's copy
    /// at that path. `--strict` escalates it like any other warning.
    #[error(
        "asset '{}' referenced from {} collides with the payload file '{}' and was not copied",
        escaped(.asset),
        escaped_path(.deck),
        escaped(.payload)
    )]
    AssetOnPayloadPath {
        /// The asset's path relative to `PATH`, which is also the site path it would have taken.
        asset: String,
        /// The deck that references it.
        deck: PathBuf,
        /// The site-relative payload path it would have replaced.
        payload: String,
    },

    /// `D-15`: no `*.md` file was found under `PATH`. `index.html` is still written, carrying its
    /// empty-state message.
    #[error("no Markdown files found under {}", escaped_path(.path))]
    NoMarkdown {
        /// The `PATH` argument that was searched.
        path: PathBuf,
    },

    /// `D-17`: the filesystem watcher could not start. `serve` prints this and continues without
    /// hot reload; it is exempt from `--strict` escalation (see [`Warning::is_strict_exempt`]).
    #[error("file watching unavailable: {}; continuing without hot reload", escaped(.detail))]
    WatcherUnavailable {
        /// The watcher's own failure description.
        detail: String,
    },

    /// The temporary site directory could not be removed while `serve` was shutting down.
    ///
    /// Not a row of AAP 0.4.7: it reports a cleanup that failed after the window closed, which the
    /// user may want to remove by hand.
    #[error(
        "could not remove the temporary site dir {}: {}",
        escaped_path(.dir),
        escaped(.detail)
    )]
    TempDirCleanup {
        /// The temporary directory left behind.
        dir: PathBuf,
        /// Why the removal failed.
        detail: String,
    },
}

impl Warning {
    /// Whether this warning is exempt from `--strict` escalation.
    ///
    /// Only [`Warning::WatcherUnavailable`] is exempt (`D-17`). AAP 0.4.8 settles the conflict:
    /// `serve` still opens its window when the watcher cannot start, in strict mode too, because a
    /// preview without hot reload is still useful while a preview that refuses to open is not. The
    /// exemption lives in this one method — no caller repeats the condition.
    pub fn is_strict_exempt(&self) -> bool {
        matches!(self, Self::WatcherUnavailable { .. })
    }
}

/// Writes one `error: …` diagnostic line to `stderr` (AAP 0.4.2, 0.4.7).
///
/// The prefix belongs to this module, so every `error: ` line the tool prints is spelled once,
/// here and in [`report_warning`]; that is what lets `--strict` reuse a warning's own text
/// unchanged (AAP 0.4.8). A write that fails — a closed descriptor, a full disk, a broken pipe — is
/// ignored rather than fatal. No diagnostic is worth more than the run printing it: a panicking
/// macro here would turn a failed rebuild into an unwind out of the preview's event loop (`FR-12`,
/// AAP 0.4.9) and a `build` diagnostic into exit `101`, where AAP 0.4.2 fixes `1`.
pub fn report_error(message: impl Display) {
    emit("error: ", &message);
}

/// Writes one `warning: …` diagnostic line to `stderr` (AAP 0.4.2, 0.4.7).
///
/// The warning counterpart of [`report_error`], tolerating a failed write on the same terms. Which
/// warnings print and which escalate is [`Diagnostics::warn`]'s decision (AAP 0.4.8); this function
/// only writes the line it is handed.
pub fn report_warning(message: impl Display) {
    emit("warning: ", &message);
}

/// Writes `prefix` and one diagnostic to `stderr`, ignoring a write that fails (AAP 0.4.2, `FR-12`).
///
/// [`report_error`] and [`report_warning`] differ only in their prefix, so the write itself lives
/// here once. A failed write has nowhere left to be reported: the stream that would carry the
/// report is the one that failed. It degrades to a silent no-op, which is all the callers need —
/// the overlay and the exit code are set beside this call, never by it.
fn emit(prefix: &str, message: &dyn Display) {
    // Imported here rather than at module scope: `std::fmt::Write` above is for building strings,
    // and this is the one place the module writes to a stream.
    use std::io::Write as _;
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "{prefix}{message}");
}

/// The strict-mode switch and the warning counter for a single run.
///
/// Every pipeline stage reports through [`Diagnostics::warn`] and applies `?` to its result, so
/// `--strict` is decided here and nowhere else (AAP 0.16.1). The type never exits the process,
/// never writes to `stdout`, and never chooses an exit code: the caller's single error path prints
/// the returned [`MkslidesError`] and maps it through [`MkslidesError::exit_code`].
#[derive(Debug, Clone)]
pub struct Diagnostics {
    strict: bool,
    warnings_emitted: usize,
}

impl Diagnostics {
    /// A fresh counter for a run, strict or lenient.
    pub const fn new(strict: bool) -> Self {
        Self {
            strict,
            warnings_emitted: 0,
        }
    }

    /// How many warnings the run has reported, escalated ones included.
    ///
    /// The count reaches the caller as `BuildOutcome::warnings_emitted` (AAP 0.9.2), which
    /// records how many warnings one build raised; nothing prints it.
    pub const fn warnings_emitted(&self) -> usize {
        self.warnings_emitted
    }

    /// Whether this run escalates warnings to errors.
    pub const fn is_strict(&self) -> bool {
        self.strict
    }

    /// Reports one warning.
    ///
    /// In lenient mode the text goes to `stderr` as a single `warning: …` line and the run
    /// continues. Under `--strict`, a warning that is not exempt prints nothing and returns
    /// [`MkslidesError::EscalatedWarning`] carrying the identical text, so the caller's existing
    /// error path emits one `error: …` line and the run stops at that diagnostic (AAP 0.4.8).
    ///
    /// # Errors
    ///
    /// Returns [`MkslidesError::EscalatedWarning`] for a non-exempt warning under `--strict`.
    pub fn warn(&mut self, warning: Warning) -> Result<(), MkslidesError> {
        self.warnings_emitted += 1;
        if self.strict && !warning.is_strict_exempt() {
            return Err(MkslidesError::EscalatedWarning(warning.to_string()));
        }
        report_warning(&warning);
        Ok(())
    }
}

impl Default for Diagnostics {
    /// A lenient run, matching the `--strict` default of off (AAP 0.4.1).
    fn default() -> Self {
        Self::new(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every fatal variant with the exact sentence AAP 0.4.7 fixes for it. The expected texts are
    /// literals rather than the constants above so that the test pins the wording independently of
    /// the implementation.
    fn error_cases() -> Vec<(MkslidesError, &'static str)> {
        vec![
            (
                MkslidesError::PathNotFound {
                    path: PathBuf::from("slides"),
                },
                "path not found: slides",
            ),
            (
                MkslidesError::ConfigFileNotFound {
                    file: PathBuf::from("custom.yml"),
                },
                "config file not found: custom.yml",
            ),
            (
                MkslidesError::InvalidConfigYaml {
                    file: PathBuf::from("mkslides.yml"),
                    line: 4,
                    detail: "expected a string".to_string(),
                },
                "invalid YAML in mkslides.yml at line 4: expected a string",
            ),
            (
                MkslidesError::InvalidFrontMatterYaml {
                    deck: PathBuf::from("sub/c.md"),
                    line: 2,
                    detail: "did not find expected key".to_string(),
                },
                "invalid YAML in sub/c.md at line 2: did not find expected key",
            ),
            (
                MkslidesError::UnknownPlugin {
                    name: "mermaid".to_string(),
                    file: PathBuf::from("mkslides.yml"),
                },
                "unknown plugin 'mermaid' in mkslides.yml; allowed: markdown, highlight, notes, search, zoom, math",
            ),
            (
                MkslidesError::TemplateError {
                    template: "slides.html.j2".to_string(),
                    line: 12,
                    detail: "undefined value".to_string(),
                },
                "template 'slides.html.j2' line 12: undefined value",
            ),
            (
                MkslidesError::SiteDirNotWritable {
                    dir: PathBuf::from("site"),
                },
                "site dir not writable: site",
            ),
            (
                MkslidesError::InputInsideSiteDir {
                    path: PathBuf::from("site/deck.md"),
                    dir: PathBuf::from("site"),
                },
                "input path site/deck.md is inside the site dir site",
            ),
            (
                MkslidesError::NoWebviewRuntime {
                    detail: "cannot open display".to_string(),
                    guidance: WEBVIEW_GUIDANCE_LINUX,
                },
                "no WebView runtime: cannot open display\ninstall libwebkit2gtk-4.1-0 and libgtk-3-0 (Debian/Ubuntu) or webkit2gtk4.1 and gtk3 (Fedora)",
            ),
            (
                MkslidesError::EscalatedWarning("theme 'nope' is not bundled".to_string()),
                "theme 'nope' is not bundled",
            ),
        ]
    }

    /// Every warning variant with the exact sentence AAP 0.4.7 fixes for it.
    fn warning_cases() -> Vec<(Warning, &'static str)> {
        vec![
            (
                Warning::UnknownConfigKey {
                    key: "slides.charset".to_string(),
                    file: PathBuf::from("mkslides.yml"),
                },
                "unknown config key 'slides.charset' in mkslides.yml",
            ),
            (
                Warning::UnknownFrontMatterKey {
                    key: "slides".to_string(),
                    deck: PathBuf::from("b.md"),
                },
                "unknown front matter key 'slides' in b.md",
            ),
            (
                Warning::ThemeNotBundled {
                    name: "nope".to_string(),
                    available: vec!["beige", "black"],
                },
                "theme 'nope' is not bundled; available: beige, black",
            ),
            (
                Warning::HighlightThemeNotBundled {
                    name: "nope".to_string(),
                    available: vec!["monokai", "zenburn"],
                },
                "highlight theme 'nope' is not bundled; available: monokai, zenburn",
            ),
            (
                Warning::MissingAsset {
                    asset: "img/pic.png".to_string(),
                    deck: PathBuf::from("b.md"),
                },
                "missing asset 'img/pic.png' referenced from b.md",
            ),
            (
                Warning::AssetOutsideRoot {
                    asset: "../shared/logo.png".to_string(),
                    deck: PathBuf::from("b.md"),
                    root: PathBuf::from("slides"),
                },
                "asset '../shared/logo.png' referenced from b.md resolves outside slides and was not copied",
            ),
            (
                Warning::AssetOnPayloadPath {
                    asset: "revealjs/dist/reveal.js".to_string(),
                    deck: PathBuf::from("b.md"),
                    payload: "revealjs/dist/reveal.js".to_string(),
                },
                "asset 'revealjs/dist/reveal.js' referenced from b.md collides with the payload file 'revealjs/dist/reveal.js' and was not copied",
            ),
            (
                Warning::NoMarkdown {
                    path: PathBuf::from("empty"),
                },
                "no Markdown files found under empty",
            ),
            (
                Warning::WatcherUnavailable {
                    detail: "inotify watch limit reached".to_string(),
                },
                "file watching unavailable: inotify watch limit reached; continuing without hot reload",
            ),
            (
                Warning::TempDirCleanup {
                    dir: PathBuf::from("/tmp/mkslides-abcd1234"),
                    detail: "Directory not empty".to_string(),
                },
                "could not remove the temporary site dir /tmp/mkslides-abcd1234: Directory not empty",
            ),
        ]
    }

    #[test]
    fn error_text_matches_contract_table() {
        for (error, expected) in error_cases() {
            assert_eq!(error.to_string(), expected);
        }
    }

    #[test]
    fn warning_text_matches_contract_table() {
        for (warning, expected) in warning_cases() {
            assert_eq!(warning.to_string(), expected);
        }
    }

    #[test]
    fn every_error_exits_with_one() {
        for (error, _) in error_cases() {
            assert_eq!(error.exit_code(), 1, "{error} should exit 1");
        }
        let other = MkslidesError::from(anyhow::anyhow!("disk on fire"));
        assert_eq!(other.exit_code(), 1);
    }

    #[test]
    fn unexpected_failure_keeps_the_inner_description() {
        let other = MkslidesError::from(anyhow::anyhow!("disk on fire"));
        assert_eq!(other.to_string(), "disk on fire");
        assert!(!other.is_strict_warning());
    }

    /// The catch-all is the diagnostic AAP 0.4.7 has no row for, so it has to carry the cause the
    /// pipeline attached: a chain renders every link on its one line, ending in the OS or decoder
    /// error the user must act on (`NFR-8`, AAP 0.4.7).
    #[test]
    fn unexpected_failure_renders_the_whole_context_chain_on_one_line() {
        // The shape the builder produces for a deck it cannot read
        // (`builder::read_deck`): the operation as `anyhow` context, the OS error as its cause.
        let unreadable =
            std::io::Error::new(std::io::ErrorKind::PermissionDenied, "permission denied");
        let other = MkslidesError::from(
            anyhow::Error::new(unreadable).context("cannot read the deck a.md"),
        );
        let text = other.to_string();
        assert_eq!(text.lines().count(), 1, "{text:?}");
        assert_eq!(text, "cannot read the deck a.md: permission denied");

        // A cause that carries line breaks of its own is escaped like every other user-facing
        // value, so the chain still occupies one line and forges no `error: ` line (AAP 0.4.2).
        let multi_line = std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "stream did not contain valid UTF-8\nerror: forged line",
        );
        let other = MkslidesError::from(
            anyhow::Error::new(multi_line).context("the deck b.md\ncannot be decoded"),
        );
        let text = other.to_string();
        assert_eq!(text.lines().count(), 1, "{text:?}");
        assert_eq!(
            text,
            "the deck b.md\\ncannot be decoded: stream did not contain valid UTF-8\\nerror: forged line"
        );
    }

    #[test]
    fn no_webview_runtime_puts_guidance_on_its_second_line() {
        let error = MkslidesError::NoWebviewRuntime {
            detail: "not found".to_string(),
            guidance: WEBVIEW_GUIDANCE_WINDOWS,
        };
        let text = error.to_string();
        let mut lines = text.lines();
        assert_eq!(lines.next(), Some("no WebView runtime: not found"));
        assert_eq!(
            lines.next(),
            Some("install the Microsoft Edge WebView2 Evergreen Runtime")
        );
        assert_eq!(lines.next(), None);
    }

    #[test]
    fn only_an_escalation_is_a_strict_warning() {
        let escalated = MkslidesError::EscalatedWarning("theme 'nope' is not bundled".to_string());
        assert!(escalated.is_strict_warning());
        for (error, _) in error_cases() {
            if !matches!(error, MkslidesError::EscalatedWarning(_)) {
                assert!(!error.is_strict_warning(), "{error} is not an escalation");
            }
        }
    }

    #[test]
    fn only_watcher_unavailable_is_strict_exempt() {
        for (warning, _) in warning_cases() {
            let exempt = matches!(warning, Warning::WatcherUnavailable { .. });
            assert_eq!(warning.is_strict_exempt(), exempt, "{warning}");
        }
    }

    #[test]
    fn lenient_run_reports_a_warning_and_keeps_going() {
        let mut diagnostics = Diagnostics::new(false);
        assert!(!diagnostics.is_strict());
        assert_eq!(diagnostics.warnings_emitted(), 0);

        let warning = Warning::NoMarkdown {
            path: PathBuf::from("empty"),
        };
        assert!(diagnostics.warn(warning).is_ok());
        assert_eq!(diagnostics.warnings_emitted(), 1);
    }

    #[test]
    fn strict_run_escalates_a_warning_with_its_text_unchanged() {
        let mut diagnostics = Diagnostics::new(true);
        assert!(diagnostics.is_strict());

        let warning = Warning::MissingAsset {
            asset: "img/pic.png".to_string(),
            deck: PathBuf::from("b.md"),
        };
        let expected = warning.to_string();
        match diagnostics.warn(warning) {
            Err(MkslidesError::EscalatedWarning(text)) => {
                assert_eq!(text, expected);
                assert_eq!(text, "missing asset 'img/pic.png' referenced from b.md");
            }
            other => panic!("expected an escalated warning, got {other:?}"),
        }
        assert_eq!(diagnostics.warnings_emitted(), 1);
    }

    #[test]
    fn strict_run_keeps_watcher_unavailable_non_fatal() {
        let mut diagnostics = Diagnostics::new(true);
        let warning = Warning::WatcherUnavailable {
            detail: "no inotify".to_string(),
        };
        assert!(diagnostics.warn(warning).is_ok());
        assert_eq!(diagnostics.warnings_emitted(), 1);
    }

    #[test]
    fn default_diagnostics_is_lenient() {
        let diagnostics = Diagnostics::default();
        assert!(!diagnostics.is_strict());
        assert_eq!(diagnostics.warnings_emitted(), 0);
    }

    #[test]
    fn a_warning_can_be_applied_with_try_inside_an_anyhow_pipeline() {
        fn stage(diagnostics: &mut Diagnostics) -> anyhow::Result<()> {
            diagnostics.warn(Warning::NoMarkdown {
                path: PathBuf::from("empty"),
            })?;
            Ok(())
        }

        assert!(stage(&mut Diagnostics::new(false)).is_ok());
        assert!(stage(&mut Diagnostics::new(true)).is_err());
    }

    #[test]
    fn the_diagnostic_types_cross_thread_boundaries() {
        // The serve loop hands a rebuild outcome back from a worker thread, so every type that
        // travels with it must be `Send + Sync + 'static`.
        fn assert_send_sync_static<T: Send + Sync + 'static>() {}

        assert_send_sync_static::<MkslidesError>();
        assert_send_sync_static::<Warning>();
        assert_send_sync_static::<Diagnostics>();
    }

    /// A value the user supplied never adds a line of its own: its line breaks print as escapes, so
    /// the diagnostic stays one line and cannot forge an `error: ` or `warning: ` prefix of its own
    /// (AAP 0.4.7, 0.4.2).
    #[test]
    fn user_supplied_values_cannot_split_or_forge_a_diagnostic() {
        let warning = Warning::UnknownConfigKey {
            key: "bogus\nwarning: forged line".to_string(),
            file: PathBuf::from("mkslides.yml"),
        };
        let warning_text = warning.to_string();
        assert_eq!(warning_text.lines().count(), 1, "{warning_text:?}");
        assert!(!warning_text.contains('\n'), "{warning_text:?}");
        assert_eq!(
            warning_text,
            "unknown config key 'bogus\\nwarning: forged line' in mkslides.yml"
        );

        // The asset-versus-payload warning carries three user-supplied values — the reference, the
        // deck and the payload path — and escapes all three on the same terms as `D-11`.
        let collision = Warning::AssetOnPayloadPath {
            asset: "revealjs/\nwarning: forged line".to_string(),
            deck: PathBuf::from("b.md\nwarning: forged line"),
            payload: "revealjs/x\nwarning: forged line".to_string(),
        };
        let collision_text = collision.to_string();
        assert_eq!(collision_text.lines().count(), 1, "{collision_text:?}");
        assert_eq!(
            collision_text,
            "asset 'revealjs/\\nwarning: forged line' referenced from b.md\\nwarning: forged line collides with the payload file 'revealjs/x\\nwarning: forged line' and was not copied"
        );

        let error = MkslidesError::PathNotFound {
            path: PathBuf::from("nope\nerror: forged"),
        };
        let text = error.to_string();
        assert_eq!(text.lines().count(), 1, "{text:?}");
        assert_eq!(text, "path not found: nope\\nerror: forged");

        // The `anyhow` seam assembles its description from paths the pipeline read, so it is escaped
        // on the same terms as the typed variants.
        let other = MkslidesError::from(anyhow::anyhow!(
            "cannot read nope\nerror: forged: not found"
        ));
        let text = other.to_string();
        assert_eq!(text.lines().count(), 1, "{text:?}");
        assert_eq!(text, "cannot read nope\\nerror: forged: not found");

        // `--strict` changes the prefix and nothing else (AAP 0.4.8), so the escalated line carries
        // the same escaped text on one line.
        let mut diagnostics = Diagnostics::new(true);
        let escalated = diagnostics
            .warn(Warning::UnknownConfigKey {
                key: "bogus\nwarning: forged line".to_string(),
                file: PathBuf::from("mkslides.yml"),
            })
            .expect_err("--strict escalates a non-exempt warning");
        assert_eq!(escalated.to_string(), warning_text);
        assert_eq!(escalated.to_string().lines().count(), 1);
    }

    /// Every other control character prints as an escape, while ordinary text — non-ASCII, the `\`
    /// of a Windows path, spaces — prints exactly as the user wrote it (AAP 0.4.7).
    #[test]
    fn control_characters_are_escaped_and_ordinary_text_is_left_alone() {
        let warning = Warning::WatcherUnavailable {
            detail: "carriage\rreturn\ttab\u{1b}escape\u{2028}line\u{2029}paragraph".to_string(),
        };
        assert_eq!(
            warning.to_string(),
            "file watching unavailable: carriage\\rreturn\\ttab\\u{1b}escape\\u{2028}line\\u{2029}paragraph; continuing without hot reload"
        );

        let windows = MkslidesError::PathNotFound {
            path: PathBuf::from(r"C:\slides\deck.md"),
        };
        assert_eq!(windows.to_string(), r"path not found: C:\slides\deck.md");

        let not_ascii = Warning::NoMarkdown {
            path: PathBuf::from("Ünïcode/naïve deck"),
        };
        assert_eq!(
            not_ascii.to_string(),
            "no Markdown files found under Ünïcode/naïve deck"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_path_that_is_not_utf8_is_printed_lossily() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let path = PathBuf::from(OsStr::from_bytes(b"bad\xffname.md"));
        let text = MkslidesError::PathNotFound { path }.to_string();
        assert!(text.starts_with("path not found: bad"), "{text}");
        assert!(text.contains('\u{fffd}'), "{text}");
    }
}
