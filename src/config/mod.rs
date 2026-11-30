//! Configuration: which config file a run reads, how it is loaded, and what it reports (FR-3).
//!
//! [`schema`] owns the eleven keys of AAP 0.4.4 and their built-in defaults, [`frontmatter`] owns
//! the per-deck YAML block that overrides them (FR-4), and this module root joins the two to the
//! filesystem: it decides which file a run reads, parses it, and returns the values the rest of the
//! pipeline consumes.
//!
//! # Which file is read (AAP 0.4.3)
//!
//! `-f/--config-file` names the file when it is given, and naming one that does not exist is D-2, an
//! error. Without `-f` the tool looks for [`DEFAULT_CONFIG_FILE`] — `mkslides.yml` — in the current
//! working directory and uses it **only when it exists**; when it does not, the built-in defaults
//! apply silently, because a project that needs no configuration should not be told about a file it
//! never wrote (AAP 0.4.9).
//!
//! # Unknown keys are data, then a diagnostic (D-5)
//!
//! [`load`] returns the keys a document sets that the contract does not define in
//! [`Config::unknown_keys`] and prints nothing itself, because AAP 0.9.1's signature for it takes no
//! [`Diagnostics`] handle. `report_unknown_keys` is the other half, for a caller that owns one:
//! the wording of D-5 belongs to `crate::error::Warning::UnknownConfigKey` and the decision to
//! escalate it under `--strict` belongs to `crate::error::Diagnostics`. Reporting the keys through
//! that helper is what a caller does as soon as it has loaded a file — once at the command line, and
//! once per rebuild in the preview, so an unknown key introduced while `serve` runs is reported too
//! (`FR-12`). A config shared with a newer upstream therefore stays usable (DR-17).
//!
//! # The diagnostics raised here
//!
//! * D-2 [`MkslidesError::ConfigFileNotFound`] — `-f` named a file that does not exist.
//! * D-3 [`MkslidesError::InvalidConfigYaml`] — the file is not valid YAML, a key carries the wrong
//!   type, or the file cannot be read as UTF-8 text.
//! * D-5 [`Warning::UnknownConfigKey`] — the document sets a key the contract does not define;
//!   `report_unknown_keys` raises one per key for the caller that holds the diagnostics.
//! * D-7 [`MkslidesError::UnknownPlugin`] — `plugins` names something outside the allowlist, or
//!   carries an entry that is not a name at all.
//!
//! Every message is [`MkslidesError`]'s to format, so nothing here composes an `error: …` line or
//! chooses an exit code.
//!
//! # The directory, not just the values
//!
//! [`load`] also returns the config file's directory, because `index.template`, `slides.template`
//! and `slides.favicon` are written relative to the config file rather than to the working
//! directory (AAP 0.4.1). A bare file name such as `mkslides.yml` has no parent, so that case
//! returns `.` and a relative template path still resolves where the user ran the tool.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_yaml_ng::Value;

use crate::error::{Diagnostics, MkslidesError, Warning};

pub mod frontmatter;
pub mod schema;

pub use frontmatter::{
    deck_title, effective_settings, resolve_deck_settings, split_front_matter,
    split_front_matter_in, DeckSettings, FrontMatter,
};
pub use schema::{Config, Index, PluginName, RevealjsMap, Slides};

/// The config file a run reads when `-f/--config-file` is not given (AAP 0.4.3).
///
/// It is looked for in the **current working directory** and used only when it exists: an absent
/// `mkslides.yml` is neither an error nor a warning, unlike a `-f` that names a missing file, which
/// is D-2.
pub const DEFAULT_CONFIG_FILE: &str = "mkslides.yml";

/// Decides which config file a run reads, before anything is loaded (AAP 0.4.3, D-2).
///
/// An explicit `-f/--config-file` is taken as given, and a path that is not an existing file is D-2.
/// Without one, the answer is the default [`DEFAULT_CONFIG_FILE`] of the current working directory
/// when that file exists, and `None` when it does not.
///
/// This is public so `crate::cli` and `crate::builder` can name the config file among
/// `BuildOutcome::watch_paths` — a config change must rebuild a served site (FR-12) — without
/// re-deriving the rule; [`load`] resolves through it too, so there is exactly one implementation
/// of it.
///
/// # Errors
///
/// Returns [`MkslidesError::ConfigFileNotFound`] when `-f` names something that is not an existing
/// file. An empty `-f ""` is that case rather than a silent default: the user named a file, and it
/// does not exist (AAP 0.4.3).
pub fn resolve_config_file(config_file: Option<&Path>) -> Result<Option<PathBuf>, MkslidesError> {
    match config_file {
        Some(path) if path.is_file() => Ok(Some(path.to_path_buf())),
        Some(path) => Err(MkslidesError::ConfigFileNotFound {
            file: path.to_path_buf(),
        }),
        None => {
            let default = Path::new(DEFAULT_CONFIG_FILE);
            Ok(default.is_file().then(|| default.to_path_buf()))
        }
    }
}

/// Loads the configuration a run uses, with the directory its relative paths resolve against
/// (AAP 0.9.1, FR-3).
///
/// The steps run in the order AAP 0.9.1 fixes, because the first one that fails decides which
/// diagnostic the user sees:
///
/// 1. [`resolve_config_file`] — D-2 for a `-f` that does not exist.
/// 2. No config file at all — the built-in defaults, with `None` for the directory.
/// 3. Read the file as UTF-8.
/// 4. Parse it into a [`Value`]; a document that is not valid YAML is D-3 with its line.
/// 5. An empty or comment-only document is the defaults: there is no key to type-check.
/// 6. Collect unknown keys into [`Config::unknown_keys`]; D-5 stays the caller's to report.
/// 7. Reject a `plugins` entry that is not an allowlisted name — D-7 — before the typed parse can
///    reject the same entry as an unnamed type error and lose the list of what is allowed.
/// 8. Deserialise the text into [`Config`], where a key of the wrong type is D-3 with its line.
/// 9. Record the file on [`Config::source_file`] and return its directory.
///
/// The second element is `Some` whenever a config file was read, an empty one included, so a caller
/// that watches the configuration watches a file that really exists. It is the file's directory —
/// `.` when the file was named by a bare name — because `index.template`, `slides.template` and
/// `slides.favicon` resolve against it (AAP 0.4.1), and `None` only when the defaults apply.
///
/// # Errors
///
/// Returns D-2 for a `-f` that does not exist, D-3 for a config file that does not parse, holds a
/// key of the wrong type, or cannot be read, and D-7 for a plugin name outside the allowlist. The
/// error type is [`MkslidesError`] rather than `anyhow::Error` because every failure of this step is
/// one of those three rows, and `crate::error` owns their wording; a caller that works in `anyhow`
/// converts the same value with `?`.
pub fn load(config_file: Option<&Path>) -> Result<(Config, Option<PathBuf>), MkslidesError> {
    let Some(path) = resolve_config_file(config_file)? else {
        return Ok((Config::default(), None));
    };

    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        // The file existed a moment ago and is gone now. That is still the row that names a missing
        // config file, so the race keeps D-2 rather than being folded into the parse diagnostic.
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(MkslidesError::ConfigFileNotFound { file: path });
        }
        // Every other read failure — permissions, a directory that raced into place, bytes that are
        // not UTF-8 — has no row of its own in AAP 0.4.7. D-3 is the closest: it names the file and
        // carries the reader's own description of the problem, which is what the user must fix.
        Err(error) => {
            return Err(MkslidesError::InvalidConfigYaml {
                file: path,
                line: 1,
                detail: error.to_string(),
            })
        }
    };

    let document: Value =
        serde_yaml_ng::from_str(&text).map_err(|error| invalid_config_yaml(&path, &error))?;

    let mut config = if document.is_null() {
        // An empty file, a comment-only file and a bare `---` all parse to a null document: there
        // is no key to type-check, to reject or to merge, so the typed parse is skipped and the
        // built-in defaults stand (AAP 0.9.1).
        Config::default()
    } else {
        let unknown_keys = schema::unknown_config_keys(&document);
        reject_unknown_plugins(&document, &path)?;
        let mut config: Config =
            serde_yaml_ng::from_str(&text).map_err(|error| invalid_config_yaml(&path, &error))?;
        config.unknown_keys = unknown_keys;
        config
    };

    config.source_file = Some(path.clone());
    Ok((config, Some(config_directory(&path))))
}

/// Reports every key the config file sets that the contract does not define (`D-5`).
///
/// [`load`] collects those keys in [`Config::unknown_keys`] instead of printing them, because the
/// signature AAP 0.9.1 fixes for it takes no [`Diagnostics`]; this is the other half, for a caller
/// that owns one. Under `--strict` the first key aborts the run through [`Diagnostics::warn`]'s
/// `Err` with its text unchanged (AAP 0.4.8), before any output exists to be half-written.
///
/// A preview calls it on every rebuild as well as at startup, so an unknown key introduced while
/// `serve` runs is reported on the rebuild that reads it rather than only on the next restart
/// (`FR-12`, AAP 0.4.9). The wording stays `crate::error`'s; nothing here composes a line.
///
/// # Errors
///
/// Returns [`MkslidesError::EscalatedWarning`] for the first unknown key when the run is strict.
pub(crate) fn report_unknown_keys(
    diagnostics: &mut Diagnostics,
    config: &Config,
    config_file: Option<&Path>,
) -> Result<(), MkslidesError> {
    // The keys are only ever non-empty for a document that was read, so the file is present
    // whenever there is a key to report; with no file there is nothing a diagnostic could name.
    let Some(file) = config_file else {
        return Ok(());
    };
    for key in &config.unknown_keys {
        diagnostics.warn(Warning::UnknownConfigKey {
            key: key.clone(),
            file: file.to_path_buf(),
        })?;
    }
    Ok(())
}

/// Rejects the first `plugins` entry that is not an allowlisted name (D-7).
///
/// Runs before the typed parse so that `plugins: [bogus]` reports D-7 — which names the rejected
/// plugin and lists what is allowed — instead of the D-3 an unknown enum variant would produce. An
/// entry that is not a string at all is rejected here for the same reason, named by
/// [`schema::spell_value`]'s spelling of it: upstream 2.0.24's `{name, extra_css,
/// extra_javascript}` mapping (DR-5, DR-22) is the shape a user migrating from it is most likely to
/// carry over, its per-plugin asset hooks are not modelled (AAP 0.11.2), and the typed parse would
/// otherwise report it as `invalid type: map, expected a YAML tag starting with '!'`, which names
/// neither a plugin nor the allowlist. A `plugins` key that is not a sequence has no entry to name,
/// so it is left to the typed parse, which reports the wrong type as D-3.
///
/// `plugins` has no front matter override and no default other than `[markdown, highlight, notes]`
/// (AAP 0.4.5), so the config file is the only place a name can come from.
fn reject_unknown_plugins(document: &Value, file: &Path) -> Result<(), MkslidesError> {
    let Some(entries) = document.get("plugins").and_then(Value::as_sequence) else {
        return Ok(());
    };
    for entry in entries {
        let name = match entry.as_str() {
            Some(name) => name.to_owned(),
            None => schema::spell_value(entry),
        };
        if PluginName::from_name(&name).is_none() {
            return Err(MkslidesError::UnknownPlugin {
                name,
                file: file.to_path_buf(),
            });
        }
    }
    Ok(())
}

/// Builds D-3 from a parser error, with the line the parser reported (AAP 0.4.7).
///
/// The parser puts its own position in the message. D-3 states the line itself, so that position is
/// removed rather than repeated and the user reads `invalid YAML in <file> at line 3: <detail>`.
fn invalid_config_yaml(file: &Path, error: &serde_yaml_ng::Error) -> MkslidesError {
    let line = error.location().map_or(1, |location| location.line());
    MkslidesError::InvalidConfigYaml {
        file: file.to_path_buf(),
        line,
        detail: without_position(&error.to_string()),
    }
}

/// Removes the parser's own ` at line <n> column <m>` from a message (AAP 0.4.7).
///
/// A typed error ends with the position (`invalid type: …, expected … at line 1 column 8`), while a
/// scan error puts it in the middle (`found character … at line 2 column 10, while scanning …`).
/// D-3 states the line itself, so the position is removed from either place rather than repeated:
/// what the parser said about the fault is kept, and only where it happened is dropped. A message
/// whose ` at line ` is not followed by a position comes back unchanged.
fn without_position(message: &str) -> String {
    let Some(index) = message.find(" at line ") else {
        return message.to_owned();
    };
    let Some((line, rest)) = message[index + " at line ".len()..].split_once(" column ") else {
        return message.to_owned();
    };
    let line_digits = count_digits(line);
    let column_digits = count_digits(rest);
    if line_digits == 0 || line_digits != line.len() || column_digits == 0 {
        return message.to_owned();
    }

    let mut stripped = String::with_capacity(message.len());
    stripped.push_str(&message[..index]);
    stripped.push_str(&rest[column_digits..]);
    stripped.trim_end().to_owned()
}

/// How many ASCII digits `text` opens with.
fn count_digits(text: &str) -> usize {
    text.bytes()
        .take_while(|byte| byte.is_ascii_digit())
        .count()
}

/// Returns the directory a config file's relative paths resolve against (AAP 0.4.1).
///
/// A path with a parent — `/etc/mkslides.yml`, `conf/mkslides.yml` — yields that parent. A bare file
/// name yields `.`, because [`Path::parent`] returns the empty path for it, and joining a template
/// name onto the empty path would leave it relative to the working directory by accident rather than
/// by decision.
fn config_directory(path: &Path) -> PathBuf {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;
    use tempfile::{tempdir, TempDir};

    use super::*;
    use crate::error::ALLOWED_PLUGINS;

    /// Writes `text` to `name` inside a fresh temporary directory, creating any parent directories
    /// the name asks for, and returns both so the directory outlives the test's use of the file.
    ///
    /// Every caller binds the directory, if only as `_dir`: binding it to `_` drops it at the end of
    /// the statement, and with it the file the test is about to load.
    fn config_file(name: &str, text: &str) -> (TempDir, PathBuf) {
        let dir = tempdir().expect("a temporary directory should be creatable");
        let path = dir.path().join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("the config file's directories should be creatable");
        }
        fs::write(&path, text).expect("the config file should be writable");
        (dir, path)
    }

    /// Loads the config file at `path`, expecting it to succeed.
    fn load_ok(path: &Path) -> (Config, Option<PathBuf>) {
        load(Some(path)).unwrap_or_else(|error| panic!("{} should load: {error}", path.display()))
    }

    #[test]
    fn no_config_file_yields_the_built_in_defaults_and_no_directory() {
        // `load(None)` looks for `mkslides.yml` in the current working directory, which is the crate
        // root for a unit test. Which branch that hits is not this test's to decide — and changing
        // the working directory here would race every other test in the binary — so the assertion
        // follows `resolve_config_file` instead. `tests/cli.rs::build_defaults_to_cwd` covers the
        // branch that depends on the working directory.
        let resolved = resolve_config_file(None).expect("resolving the default cannot fail");
        let (config, directory) = load(None).expect("loading without -f cannot fail");

        match resolved {
            None => {
                assert_eq!(directory, None);
                assert_eq!(config, Config::default());
            }
            Some(path) => {
                assert_eq!(config.source_file(), Some(path.as_path()));
                let expected = config_directory(&path);
                assert_eq!(directory.as_deref(), Some(expected.as_path()));
            }
        }
    }

    #[test]
    fn an_explicit_config_file_that_is_missing_is_d2() {
        let dir = tempdir().expect("a temporary directory should be creatable");
        let missing = dir.path().join("absent.yml");

        let error = load(Some(&missing)).expect_err("a missing -f is D-2");
        assert_eq!(
            error.to_string(),
            format!("config file not found: {}", missing.display())
        );
        assert!(matches!(error, MkslidesError::ConfigFileNotFound { .. }));
        assert_eq!(error.exit_code(), 1);

        // The resolver reports the same row on its own, so a caller that only needs the path to
        // watch gets the same diagnostic as a caller that loads the file.
        assert!(resolve_config_file(Some(&missing)).is_err());
    }

    #[test]
    fn an_explicit_config_file_that_is_a_directory_is_d2() {
        let dir = tempdir().expect("a temporary directory should be creatable");

        let error = load(Some(dir.path())).expect_err("a directory is not a config file");

        assert!(matches!(error, MkslidesError::ConfigFileNotFound { .. }));
    }

    #[test]
    fn a_valid_config_file_is_parsed_and_its_directory_returned() {
        let (dir, path) = config_file(
            "mkslides.yml",
            "index:\n  title: Reference\nslides:\n  theme: dracula\n  \
             highlight_theme: zenburn\nplugins:\n  - markdown\n  - math\n",
        );

        assert_eq!(
            resolve_config_file(Some(&path)).expect("the file exists"),
            Some(path.clone())
        );
        let (config, directory) = load_ok(&path);

        assert_eq!(config.index.title, "Reference");
        assert_eq!(config.slides.theme, "dracula");
        assert_eq!(config.slides.highlight_theme, "zenburn");
        assert_eq!(config.plugins, vec![PluginName::Markdown, PluginName::Math]);
        assert!(config.unknown_keys.is_empty());
        assert_eq!(config.source_file(), Some(path.as_path()));
        assert_eq!(directory, Some(dir.path().to_path_buf()));
    }

    #[test]
    fn the_directory_of_a_config_file_in_a_subdirectory_is_returned() {
        let (dir, path) = config_file(
            "conf/mkslides.yml",
            "index:\n  template: index.html.j2\nslides:\n  template: slide.html.j2\n",
        );

        let (config, directory) = load_ok(&path);

        assert_eq!(directory, Some(dir.path().join("conf")));
        // The templates stay as written: resolving them against the directory above is the
        // builder's job, and doing it here would lose the path the diagnostic has to name.
        assert_eq!(
            config.index.template.as_deref(),
            Some(Path::new("index.html.j2"))
        );
        assert_eq!(
            config.slides.template.as_deref(),
            Some(Path::new("slide.html.j2"))
        );
    }

    #[test]
    fn a_bare_config_file_name_resolves_against_the_current_directory() {
        assert_eq!(
            config_directory(Path::new(DEFAULT_CONFIG_FILE)),
            PathBuf::from(".")
        );
        assert_eq!(
            config_directory(Path::new("conf/mkslides.yml")),
            PathBuf::from("conf")
        );
        assert_eq!(
            config_directory(Path::new("/etc/mkslides.yml")),
            PathBuf::from("/etc")
        );
    }

    #[test]
    fn every_config_key_of_the_contract_is_read() {
        let (_dir, path) = config_file(
            "mkslides.yml",
            concat!(
                "index:\n",
                "  title: Reference\n",
                "  template: index.html.j2\n",
                "slides:\n",
                "  template: slide.html.j2\n",
                "  theme: dracula\n",
                "  highlight_theme: zenburn\n",
                "  favicon: favicon.ico\n",
                "  separator: '^\\s*---\\s*$'\n",
                "  separator_vertical: '^\\s*--\\s*$'\n",
                "  separator_notes: '^Note:'\n",
                "revealjs:\n",
                "  slideNumber: c/t\n",
                "plugins:\n",
                "  - highlight\n",
            ),
        );

        let (config, _) = load_ok(&path);

        assert_eq!(config.index.title, "Reference");
        assert_eq!(
            config.index.template.as_deref(),
            Some(Path::new("index.html.j2"))
        );
        assert_eq!(
            config.slides.template.as_deref(),
            Some(Path::new("slide.html.j2"))
        );
        assert_eq!(config.slides.theme, "dracula");
        assert_eq!(config.slides.highlight_theme, "zenburn");
        assert_eq!(
            config.slides.favicon.as_deref(),
            Some(Path::new("favicon.ico"))
        );
        assert_eq!(config.slides.separator, r"^\s*---\s*$");
        assert_eq!(config.slides.separator_vertical, r"^\s*--\s*$");
        assert_eq!(config.slides.separator_notes, "^Note:");
        assert_eq!(config.revealjs["history"], json!(true));
        assert_eq!(config.revealjs["slideNumber"], json!("c/t"));
        assert_eq!(config.plugins, vec![PluginName::Highlight]);
        assert!(config.unknown_keys.is_empty());
    }

    #[test]
    fn unknown_keys_are_reported_as_data_and_never_rejected() {
        let (_dir, path) = config_file(
            "mkslides.yml",
            concat!(
                "foo: 1\n",
                "index:\n",
                "  title: T\n",
                "  nav: true\n",
                "slides:\n",
                "  theme: black\n",
                "  title: Upstream\n",
                "revealjs:\n",
                "  transition: none\n",
            ),
        );

        let (config, _) = load_ok(&path);

        assert_eq!(config.unknown_keys, ["foo", "index.nav", "slides.title"]);
        // The keys the contract does define are still read: an unknown key is a warning (D-5), not
        // a failure, so nothing around it is lost (DR-17).
        assert_eq!(config.index.title, "T");
        assert_eq!(config.slides.theme, "black");
        // A key inside `revealjs` is never unknown: every reveal.js option passes through to
        // `Reveal.initialize` untouched (AAP 0.9.2).
        assert_eq!(config.revealjs["history"], json!(true));
        assert_eq!(config.revealjs["transition"], json!("none"));
    }

    #[test]
    fn a_syntax_error_reports_the_file_and_the_line() {
        let (_dir, on_line_one) = config_file("mkslides.yml", "@not yaml\n");
        let error = load(Some(&on_line_one)).expect_err("@ at line 1 is not valid YAML");
        let message = error.to_string();
        assert!(
            message.starts_with(&format!(
                "invalid YAML in {} at line 1: ",
                on_line_one.display()
            )),
            "{message}"
        );
        assert!(
            !message.contains("column"),
            "D-3 states the line itself, so the parser's position suffix should be gone: {message}"
        );

        // The same fault one line down proves the line is read from the parser rather than fixed.
        let (_dir, on_line_two) = config_file("mkslides.yml", "index:\n  title: @not yaml\n");
        match load(Some(&on_line_two)) {
            Err(MkslidesError::InvalidConfigYaml { file, line, detail }) => {
                assert_eq!(file, on_line_two);
                assert_eq!(line, 2);
                assert!(!detail.contains("column"), "{detail}");
                assert!(!detail.is_empty(), "D-3 carries the parser's description");
            }
            other => panic!("expected D-3 for a syntax error on line 2, got {other:?}"),
        }
    }

    #[test]
    fn a_key_of_the_wrong_type_reports_the_line_of_that_key() {
        // `index` must be a mapping.
        let (_dir, scalar_section) = config_file("mkslides.yml", "index: 3\n");
        match load(Some(&scalar_section)) {
            Err(MkslidesError::InvalidConfigYaml { file, line, .. }) => {
                assert_eq!(file, scalar_section);
                assert_eq!(line, 1);
            }
            other => panic!("expected D-3 for `index: 3`, got {other:?}"),
        }

        // `slides.theme` must be a string, and the fault is reported where the key is written.
        let (_dir, bad_theme) = config_file("mkslides.yml", "slides:\n  theme: [a]\n");
        match load(Some(&bad_theme)) {
            Err(MkslidesError::InvalidConfigYaml { line, .. }) => assert_eq!(line, 2),
            other => panic!("expected D-3 for a sequence theme, got {other:?}"),
        }

        // A scalar of another kind is the same row, and keeps the line: serde_yaml_ng would coerce
        // `theme: 5` into "5", so the schema's strict deserialiser refuses it (AAP 0.4.4, 0.4.7).
        let (_dir, numeric_theme) =
            config_file("mkslides.yml", "index:\n  title: T\nslides:\n  theme: 5\n");
        match load(Some(&numeric_theme)) {
            Err(MkslidesError::InvalidConfigYaml { line, detail, .. }) => {
                assert_eq!(line, 4);
                assert_eq!(
                    detail,
                    "slides.theme: invalid type: integer `5`, expected a string"
                );
            }
            other => panic!("expected D-3 for a numeric theme, got {other:?}"),
        }
    }

    #[test]
    fn a_config_file_that_is_not_utf8_is_d3() {
        // A read that fails on the file's bytes has no row of its own in AAP 0.4.7; D-3 names the
        // file and the reader's description, which is what the user has to fix.
        let dir = tempdir().expect("a temporary directory should be creatable");
        let path = dir.path().join("mkslides.yml");
        fs::write(&path, b"index:\n  title: \xff\n").expect("the config file should be writable");

        match load(Some(&path)) {
            Err(MkslidesError::InvalidConfigYaml { line, detail, .. }) => {
                assert_eq!(line, 1);
                assert!(!detail.is_empty(), "D-3 carries the reader's description");
            }
            other => panic!("expected D-3 for a file that is not UTF-8, got {other:?}"),
        }
    }

    #[test]
    fn every_allowed_plugin_name_is_accepted_in_the_order_written() {
        let (_dir, path) = config_file(
            "mkslides.yml",
            "plugins:\n  - zoom\n  - math\n  - markdown\n  - notes\n  - search\n  - highlight\n",
        );

        let (config, _) = load_ok(&path);

        assert_eq!(
            config.plugins,
            vec![
                PluginName::Zoom,
                PluginName::Math,
                PluginName::Markdown,
                PluginName::Notes,
                PluginName::Search,
                PluginName::Highlight,
            ]
        );
    }

    #[test]
    fn the_advertised_plugin_list_is_the_allowlist_the_schema_accepts() {
        // D-7's message prints `crate::error::ALLOWED_PLUGINS`; this pins that list to the set the
        // schema accepts, so a plugin added to one and not the other fails here rather than in a
        // user's terminal.
        assert_eq!(schema::allowed_plugin_names().join(", "), ALLOWED_PLUGINS);
    }

    #[test]
    fn a_plugin_name_outside_the_allowlist_is_d7() {
        let (_dir, path) = config_file("mkslides.yml", "plugins:\n  - markdown\n  - bogus\n");

        let error = load(Some(&path)).expect_err("an unknown plugin name is D-7");

        assert_eq!(
            error.to_string(),
            format!(
                "unknown plugin 'bogus' in {}; allowed: {ALLOWED_PLUGINS}",
                path.display()
            )
        );
        assert!(matches!(error, MkslidesError::UnknownPlugin { .. }));
        assert_eq!(error.exit_code(), 1);
    }

    #[test]
    fn a_plugins_entry_that_is_not_a_string_is_d7() {
        // A mapping entry is upstream 2.0.24's `{name, extra_css, extra_javascript}` shape (DR-5,
        // DR-22), which a migrating user carries over. Its asset hooks are not modelled (AAP
        // 0.11.2), so it cannot become a plugin name; D-7 names the entry as written and lists the
        // allowlist, where the typed parse would say only `invalid type: map` (AAP 0.4.7).
        let (_dir, mapping) = config_file(
            "mkslides.yml",
            "plugins:\n  - name: markdown\n    extra_css: extra.css\n",
        );

        let error = load(Some(&mapping)).expect_err("a mapping plugin entry is D-7");

        assert_eq!(
            error.to_string(),
            format!(
                "unknown plugin '{{name: markdown, extra_css: extra.css}}' in {}; allowed: \
                 {ALLOWED_PLUGINS}",
                mapping.display()
            )
        );
        assert!(matches!(error, MkslidesError::UnknownPlugin { .. }));
        assert_eq!(error.exit_code(), 1);

        // A scalar that is not a name is named the same way, by its own spelling.
        let (_dir, number) = config_file("mkslides.yml", "plugins:\n  - markdown\n  - 1\n");
        let error = load(Some(&number)).expect_err("a numeric plugin entry is D-7");
        assert_eq!(
            error.to_string(),
            format!(
                "unknown plugin '1' in {}; allowed: {ALLOWED_PLUGINS}",
                number.display()
            )
        );

        // A `plugins` value that is not a sequence has no entry to name, so the typed parse still
        // reports the wrong type as D-3.
        let (_dir, scalar) = config_file("mkslides.yml", "plugins: 5\n");
        assert!(matches!(
            load(Some(&scalar)).expect_err("a scalar plugins value is D-3"),
            MkslidesError::InvalidConfigYaml { .. }
        ));
    }

    #[test]
    fn an_empty_or_comment_only_file_yields_the_defaults() {
        for text in ["", "# only a comment\n", "---\n"] {
            let (dir, path) = config_file("mkslides.yml", text);

            let (config, directory) = load_ok(&path);

            let expected = Config {
                source_file: Some(path.clone()),
                ..Config::default()
            };
            assert_eq!(config, expected, "{text:?} should load as the defaults");
            // The file was read, so it is a watched path even though it carries nothing (FR-12).
            assert_eq!(directory, Some(dir.path().to_path_buf()));
        }
    }

    #[test]
    fn revealjs_options_merge_over_the_built_in_default() {
        let (_dir, path) = config_file("mkslides.yml", "revealjs:\n  transition: none\n");

        let (config, _) = load_ok(&path);

        assert_eq!(config.revealjs.len(), 2);
        assert_eq!(config.revealjs["history"], json!(true));
        assert_eq!(config.revealjs["transition"], json!("none"));

        // A `revealjs` key that is present with a null value is a wrong-typed `map` key, not an
        // absent one: AAP 0.4.4 declares the key a `map` and D-3 makes a key of the wrong type an
        // error carrying the parser's line, which is what the front-matter layer already reports for
        // the same null as D-4 (AAP 0.4.7). Both spellings of a null are refused.
        for yaml in ["revealjs:\n", "revealjs: null\n"] {
            let (_dir, null_key) = config_file("mkslides.yml", yaml);
            match load(Some(&null_key)) {
                Err(MkslidesError::InvalidConfigYaml { line, detail, .. }) => {
                    assert_eq!(line, 1, "{yaml:?} is reported where the key is written");
                    assert_eq!(
                        detail, "revealjs: invalid type: unit value, expected a map",
                        "{yaml:?}"
                    );
                }
                other => panic!("expected D-3 for {yaml:?}, got {other:?}"),
            }
        }
    }
}
