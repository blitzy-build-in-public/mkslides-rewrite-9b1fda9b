//! Typed, user-facing diagnostics for the `mkslides` crate.
//!
//! This module owns the wording of every diagnostic the tool prints. The text of each variant is
//! exactly the message of AAP 0.4.7 (`D-1` … `D-17`) without its `error: ` / `warning: ` prefix:
//! the emitter adds the prefix, which is what lets `--strict` turn a warning into an error line
//! without editing a single word of it (AAP 0.4.8, `FR-13`).
//!
//! Two rules hold for everything here:
//!
//! * Only `stderr` is written, and the process is never exited from this module. A successful run
//!   leaves `stdout` empty (AAP 0.4.2), and the only exit codes are [`MkslidesError::exit_code`]
//!   (`1`) and `clap`'s own `2` for an argument error, which never reaches these types.
//! * `--strict` is a single switch rather than a condition spread through the pipeline: every step
//!   reports a warning through [`Diagnostics::warn`] and applies `?`, so the first escalated
//!   warning aborts the run on the caller's one existing error path (AAP 0.16.1).

use std::path::PathBuf;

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

/// The theme names bundled under `revealjs/dist/theme/`, in the order `D-8` lists them.
pub const BUNDLED_THEMES: &str = "beige, black, black-contrast, blood, dracula, league, moon, \
night, serif, simple, sky, solarized, white, white-contrast, \
white_contrast_compact_verbatim_headers";

/// The highlight themes bundled under `revealjs/plugin/highlight/`, in the order `D-9` lists them.
pub const BUNDLED_HIGHLIGHT_THEMES: &str = "monokai, zenburn";

/// A fatal, user-facing error: one variant per error row of AAP 0.4.7.
///
/// Every variant prints on one line as `error: <Display>`, except
/// [`MkslidesError::NoWebviewRuntime`], whose second line is the platform guidance `hint: …`.
/// Paths render through `Path::display()`, so a path that is not valid UTF-8 is printed lossily
/// instead of failing the diagnostic.
#[derive(Debug, Error)]
pub enum MkslidesError {
    /// `D-1`: the `PATH` argument does not name an existing file or directory.
    #[error("path not found: {}", .path.display())]
    PathNotFound {
        /// The `PATH` as the user gave it.
        path: PathBuf,
    },

    /// `D-2`: `-f/--config-file` names a file that does not exist.
    ///
    /// An absent default `mkslides.yml` is not this error; it is silently replaced by the built-in
    /// defaults (AAP 0.4.3).
    #[error("config file not found: {}", .file.display())]
    ConfigFileNotFound {
        /// The config file as the user named it.
        file: PathBuf,
    },

    /// `D-3`: the config file is not valid YAML, or a key carries the wrong type.
    #[error("invalid YAML in {} at line {}: {detail}", .file.display(), .line)]
    InvalidConfigYaml {
        /// The config file that failed to parse.
        file: PathBuf,
        /// 1-based line the parser reported.
        line: usize,
        /// The parser's own description of the problem.
        detail: String,
    },

    /// `D-4`: a deck's front matter is not valid YAML, or a field carries the wrong type.
    #[error("invalid YAML in {} at line {}: {detail}", .deck.display(), .line)]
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
        "unknown plugin '{name}' in {}; allowed: {}",
        .file.display(),
        ALLOWED_PLUGINS
    )]
    UnknownPlugin {
        /// The rejected plugin name.
        name: String,
        /// The config file, or the deck whose front matter, supplied it.
        file: PathBuf,
    },

    /// `D-12`: a template failed to parse or render, or read an undefined variable.
    #[error("template '{template}' line {line}: {detail}")]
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
    #[error("site dir not writable: {}", .dir.display())]
    SiteDirNotWritable {
        /// The site dir as the user named it, or the default `site`.
        dir: PathBuf,
    },

    /// `D-14`: `PATH` is the site dir or lies inside it, so emptying the site dir would delete the
    /// user's own sources.
    #[error(
        "input path {} is inside the site dir {}",
        .path.display(),
        .dir.display()
    )]
    InputInsideSiteDir {
        /// The `PATH` argument.
        path: PathBuf,
        /// The site dir it falls inside.
        dir: PathBuf,
    },

    /// `D-16`: the Webview runtime could not be initialised.
    ///
    /// Printed as the `error:` line followed by the platform guidance sentence from AAP 0.6.1 on a
    /// `hint:` line, so the reader learns what to install rather than only what failed.
    #[error("no WebView runtime: {detail}\nhint: {guidance}")]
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
    /// boundary, so this variant is the seam between `anyhow` and the typed user-facing set.
    #[error(transparent)]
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
    #[error("unknown config key '{key}' in {}", .file.display())]
    UnknownConfigKey {
        /// The unrecognised key, as written in the file.
        key: String,
        /// The config file that carries it.
        file: PathBuf,
    },

    /// `D-6`: a deck's front matter carries a key the tool does not know.
    #[error("unknown front matter key '{key}' in {}", .deck.display())]
    UnknownFrontMatterKey {
        /// The unrecognised key, as written in the front matter.
        key: String,
        /// The deck that carries it.
        deck: PathBuf,
    },

    /// `D-8`: `slides.theme`, or a deck's `theme`, is not one of the bundled stylesheets.
    #[error("theme '{name}' is not bundled; available: {}", BUNDLED_THEMES)]
    ThemeNotBundled {
        /// The theme name as the config or front matter spelled it.
        name: String,
    },

    /// `D-9`: `slides.highlight_theme`, or a deck's `highlight_theme`, is not one of the bundled
    /// highlight.js stylesheets.
    #[error(
        "highlight theme '{name}' is not bundled; available: {}",
        BUNDLED_HIGHLIGHT_THEMES
    )]
    HighlightThemeNotBundled {
        /// The highlight theme name as the config or front matter spelled it.
        name: String,
    },

    /// `D-10`: a deck references a local asset that does not exist.
    #[error("missing asset '{asset}' referenced from {}", .deck.display())]
    MissingAsset {
        /// The reference exactly as the deck wrote it.
        asset: String,
        /// The deck that references it.
        deck: PathBuf,
    },

    /// `D-11`: a referenced asset resolves outside `PATH`, so copying it would write outside the
    /// site directory the tool owns. The asset is skipped.
    #[error(
        "asset '{asset}' referenced from {} resolves outside {} and was not copied",
        .deck.display(),
        .root.display()
    )]
    AssetOutsideRoot {
        /// The reference exactly as the deck wrote it.
        asset: String,
        /// The deck that references it.
        deck: PathBuf,
        /// The `PATH` argument the reference escapes.
        root: PathBuf,
    },

    /// `D-15`: no `*.md` file was found under `PATH`. `index.html` is still written, carrying its
    /// empty-state message.
    #[error("no Markdown files found under {}", .path.display())]
    NoMarkdown {
        /// The `PATH` argument that was searched.
        path: PathBuf,
    },

    /// `D-17`: the filesystem watcher could not start. `serve` prints this and continues without
    /// hot reload; it is exempt from `--strict` escalation (see [`Warning::is_strict_exempt`]).
    #[error("file watching unavailable: {detail}; continuing without hot reload")]
    WatcherUnavailable {
        /// The watcher's own failure description.
        detail: String,
    },

    /// The temporary site directory could not be removed while `serve` was shutting down.
    ///
    /// Not a row of AAP 0.4.7: it reports a cleanup that failed after the window closed, which the
    /// user may want to remove by hand.
    #[error("could not remove the temporary site dir {}: {detail}", .dir.display())]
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
    /// `serve` rebuilds reuse the count to tell the user how much was wrong (AAP 0.9.2's
    /// `BuildOutcome::warnings_emitted`).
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
        eprintln!("warning: {warning}");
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
                "no WebView runtime: cannot open display\nhint: install libwebkit2gtk-4.1-0 and libgtk-3-0 (Debian/Ubuntu) or webkit2gtk4.1 and gtk3 (Fedora)",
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
                },
                "theme 'nope' is not bundled; available: beige, black, black-contrast, blood, dracula, league, moon, night, serif, simple, sky, solarized, white, white-contrast, white_contrast_compact_verbatim_headers",
            ),
            (
                Warning::HighlightThemeNotBundled {
                    name: "nope".to_string(),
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
            Some("hint: install the Microsoft Edge WebView2 Evergreen Runtime")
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
