//! The command line: the two sub-commands, their options, and the dispatch into the build pipeline
//! or the preview window (`FR-1`, `FR-13`).
//!
//! This module owns the whole surface of AAP 0.4.1–0.4.3: the option set and its defaults, the
//! resolution of `PATH` and of the config file, the `D-1`, `D-2`, `D-5` and `D-14` diagnostics that
//! belong to the command line, and the hand-off to [`crate::builder::build_site`] or
//! [`crate::preview::serve`]. Nothing else in the crate parses arguments, and nothing here builds,
//! renders or opens a window.
//!
//! # Exit codes and streams (AAP 0.4.2)
//!
//! [`run`] returns; it never exits the process. `src/main.rs` owns the mapping:
//!
//! * `0` — the command succeeded, with `stdout` empty and every warning already on `stderr`.
//! * `1` — a user or config error: every row of AAP 0.4.7.
//! * `2` — an argument error, which `clap` produces and [`run`] never sees.
//!
//! `-h/--help` and `-V/--version` are global options that apply to both sub-commands (AAP 0.4.1):
//! either one exits `0` before [`run`] is reached, at the top level and after `build` or `serve`
//! alike, and writes to `stdout` — the version as the one line `mkslides <crate version>` (DR-12)
//! wherever it is asked for. This module prints nothing itself: the wording of every diagnostic is
//! [`crate::error`]'s, and the only text it causes is the `warning: …` line [`Diagnostics::warn`]
//! writes for `D-5`.
//!
//! # Three readings this module fixes
//!
//! * `PATH` defaults to the current working directory rather than to upstream's
//!   `slides/`-then-`docs/` search (DR-1). A directory with no Markdown in it is then the ordinary
//!   "no Markdown files" case (`D-15`) instead of an error, which is what lets a project keep its
//!   decks and its `mkslides.yml` in the directory the user is already standing in.
//! * The default config file is `mkslides.yml` **in the current working directory**, used only when
//!   that file exists (PF-4). An absent default is silent and the built-in defaults apply; a missing
//!   `-f` target is `D-2`.
//! * `serve` has no site dir, no `--dev-addr`, no `--open` and no `--debounce-interval` (DR-9): it
//!   builds into a temporary directory [`crate::preview`] creates and removes, it reaches the window
//!   through the `mkslides` custom protocol instead of a socket, and its debounce is the fixed
//!   200 ms of AAP 0.4.1. `-v/--verbose` is absent from both sub-commands (DR-11).
//!
//! # Order of the checks
//!
//! `PATH` (`D-1`) is checked before the config file is read, so a mistyped directory is reported as
//! the missing path it is; the config file (`D-2`) before its keys (`D-5`); and the site-dir
//! relationship (`D-14`) last, immediately before the build that would empty it.

use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

use clap::builder::TypedValueParser;
use clap::{Args, Parser, Subcommand};

use crate::builder::{build_site, BuildOptions};
use crate::config::{load, resolve_config_file, Config};
use crate::error::{Diagnostics, MkslidesError, Warning};
use crate::preview::{serve, ServeOptions};

/// The parsed command line: exactly one of [`Command`]'s two sub-commands (AAP 0.4.1).
///
/// `clap` would add a third verb of its own — `help`, a synonym for `-h` — and AAP 0.4.1 fixes the
/// binary at two sub-commands and no others, so that affordance is disabled: `-h/--help` stays the
/// way to ask for help, and `mkslides help` is the unknown sub-command of AAP 0.4.2 like any other.
///
/// `clap` derives `-h/--help` and `-V/--version` here. Both are global (AAP 0.4.1, DR-12): every
/// sub-command answers `-h` on its own, and `propagate_version` carries the version into them so
/// `-V/--version` is accepted after `build` and after `serve` too — each writing to `stdout` and
/// exiting `0`, and the version always the one line `mkslides <crate version>`. With them come the
/// exit codes of AAP 0.4.2: `0` for either of those, `2` for an unknown sub-command, an unknown
/// option, a missing option value or an unexpected extra positional. None of those reach [`run`], so
/// nothing in this module has to reproduce them.
#[derive(Debug, Parser)]
#[command(
    name = "mkslides",
    version,
    propagate_version = true,
    disable_help_subcommand = true,
    about = "Render Markdown decks to a static reveal.js site, or preview them in a native window",
    long_about = None
)]
pub struct Cli {
    /// The sub-command to run: `build` or `serve`.
    #[command(subcommand)]
    pub command: Command,
}

/// The two sub-commands and nothing else: the contract has no third verb and no aliases (AAP 0.4.1).
///
/// Each variant repeats the top-level display name, because `clap` renders a sub-command's
/// `--version` as `<display name> <version>` and would otherwise spell this one `mkslides-build`.
/// Repeating it is what makes the global `-V/--version` print the one line `mkslides <crate version>`
/// (DR-12) after either verb, and it changes nothing else: usage lines and error messages are built
/// from the command's name.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Render every Markdown deck under PATH into a static reveal.js site.
    #[command(display_name = "mkslides")]
    Build(BuildArgs),

    /// Build into a temporary site dir and preview it in a native window.
    #[command(display_name = "mkslides")]
    Serve(ServeArgs),
}

/// Accepts every `PATH`, config-file and site-dir value verbatim, the empty one included.
///
/// `clap`'s built-in `PathBuf` parser rejects an empty value as if none had been supplied, which
/// would turn the empty-string rows of AAP 0.4.3 into exit-2 argument errors instead of the
/// diagnostics they fix: `mkslides build ""` is `D-1`, `-f ""` is `D-2` and `-d ""` is `D-13`, each
/// exiting `1`. Reading the raw [`OsStr`] also keeps a path that is not valid UTF-8 usable on Unix,
/// where the diagnostic prints it lossily instead of refusing the argument.
#[derive(Clone, Debug)]
struct PathValueParser;

impl TypedValueParser for PathValueParser {
    type Value = PathBuf;

    fn parse_ref(
        &self,
        _cmd: &clap::Command,
        _arg: Option<&clap::Arg>,
        value: &OsStr,
    ) -> Result<Self::Value, clap::Error> {
        Ok(PathBuf::from(value))
    }
}

/// `mkslides build`: the deck source, the config file, the output root and the strict switch
/// (AAP 0.4.1).
#[derive(Debug, Clone, Args)]
pub struct BuildArgs {
    /// A directory of Markdown decks, or a single `.md` file.
    ///
    /// Defaults to the current working directory, which is where a project's `mkslides.yml` is
    /// looked for as well (DR-1).
    #[arg(value_name = "PATH", default_value = ".", value_parser = PathValueParser)]
    pub path: PathBuf,

    /// The YAML config file. Defaults to `mkslides.yml` in the current working directory, used only
    /// when that file exists.
    #[arg(
        short = 'f',
        long = "config-file",
        value_name = "FILE",
        value_parser = PathValueParser
    )]
    pub config_file: Option<PathBuf>,

    /// The output root: created if absent, emptied if present.
    #[arg(
        short = 'd',
        long = "site-dir",
        value_name = "DIR",
        default_value = "site",
        value_parser = PathValueParser
    )]
    pub site_dir: PathBuf,

    /// Turn the first warning into an error and stop.
    #[arg(short = 's', long)]
    pub strict: bool,
}

/// `mkslides serve`: everything [`BuildArgs`] takes except the site dir, plus `--no-reload`
/// (AAP 0.4.1, DR-9).
///
/// The site is a temporary directory [`crate::preview`] creates and removes, so there is nothing for
/// the user to name; there is no `--dev-addr` because no socket is opened, no `--open` because the
/// preview is the window the process itself opens, and no `--debounce-interval` because the
/// hot-reload debounce is fixed at 200 ms (`FR-12`).
#[derive(Debug, Clone, Args)]
pub struct ServeArgs {
    /// A directory of Markdown decks, or a single `.md` file.
    ///
    /// Defaults to the current working directory (DR-1).
    #[arg(value_name = "PATH", default_value = ".", value_parser = PathValueParser)]
    pub path: PathBuf,

    /// The YAML config file. Defaults to `mkslides.yml` in the current working directory, used only
    /// when that file exists.
    #[arg(
        short = 'f',
        long = "config-file",
        value_name = "FILE",
        value_parser = PathValueParser
    )]
    pub config_file: Option<PathBuf>,

    /// Turn the first warning into an error and stop.
    #[arg(short = 's', long)]
    pub strict: bool,

    /// Build without the live client and watch nothing: no reload script, no error overlay, and the
    /// window still opens and still exits `0` when it is closed.
    #[arg(long = "no-reload")]
    pub no_reload: bool,
}

/// Runs the sub-command the user named (`FR-1`, `FR-13`).
///
/// Both arms resolve and check the command line the same way up to the point where they diverge —
/// `PATH` (`D-1`), the config file (`D-2`, `D-3`, `D-7`), the config keys (`D-5`) — and then hand
/// off to the pipeline that does the work. The value returned is the outcome of that hand-off, so a
/// successful run returns `Ok(())` with nothing printed.
///
/// # Errors
///
/// Returns the diagnostic of the first check or stage that failed: `D-1` for a `PATH` that names
/// nothing, `D-2` for a `-f` target that does not exist, `D-3` and `D-7` from the config loader,
/// `D-5` when `--strict` escalates an unknown config key, `D-14` for a `PATH` inside the site dir,
/// and any diagnostic the build or the preview raises afterwards. Every one of them exits `1`.
pub fn run(cli: Cli) -> Result<(), MkslidesError> {
    match cli.command {
        Command::Build(args) => run_build(&args),
        Command::Serve(args) => run_serve(&args),
    }
}

/// `mkslides build`: render every deck under `PATH` into the site dir (`FR-1`).
///
/// The site-dir relationship is checked here with [`input_inside_site_dir`] and re-checked by
/// [`crate::builder::build_site`], which is also called from [`crate::preview`] and from the
/// integration tests; an empty `-d ''` is left to the builder, which answers it with `D-13`.
///
/// # Errors
///
/// `D-1`, `D-2`, `D-3`, `D-5` (escalated), `D-7` and `D-14` from the command line, then the build's
/// own rows.
fn run_build(args: &BuildArgs) -> Result<(), MkslidesError> {
    checked_input(&args.path)?;

    let config_file = resolve_config_file(args.config_file.as_deref())?;
    let (config, config_dir) = load(config_file.as_deref())?;

    let mut diagnostics = Diagnostics::new(args.strict);
    report_unknown_keys(&mut diagnostics, &config, config_file.as_deref())?;

    if input_inside_site_dir(&args.path, &args.site_dir) {
        return Err(MkslidesError::InputInsideSiteDir {
            path: args.path.clone(),
            dir: args.site_dir.clone(),
        });
    }

    build_site(
        &BuildOptions {
            input: args.path.clone(),
            site_dir: args.site_dir.clone(),
            config,
            config_file,
            config_dir,
            live: false,
        },
        &mut diagnostics,
    )?;
    Ok(())
}

/// `mkslides serve`: build into a temporary site and preview it in a native window (`FR-2`).
///
/// The same command-line checks as [`run_build`], without the site-dir ones: there is no site dir
/// to name, so nothing can be inside it. [`serve`] creates its own [`Diagnostics`] for the initial
/// build and every rebuild, which is why the `D-5` keys are reported here with this run's switch.
///
/// # Errors
///
/// `D-1`, `D-2`, `D-3`, `D-5` (escalated) and `D-7` from the command line, then `serve`'s own rows —
/// `D-16` when no Webview runtime can be initialised — and `Ok(())` once the window has been closed.
fn run_serve(args: &ServeArgs) -> Result<(), MkslidesError> {
    checked_input(&args.path)?;

    let config_file = resolve_config_file(args.config_file.as_deref())?;
    let (config, config_dir) = load(config_file.as_deref())?;

    let mut diagnostics = Diagnostics::new(args.strict);
    report_unknown_keys(&mut diagnostics, &config, config_file.as_deref())?;

    serve(&ServeOptions {
        input: args.path.clone(),
        config,
        config_file,
        config_dir,
        strict: args.strict,
        no_reload: args.no_reload,
    })
}

/// Checks that `PATH` names something, mapping an empty or absent path to `D-1` (AAP 0.4.3).
///
/// An empty spelling is its own case rather than a synonym for the current directory: falling back
/// would make `mkslides build ""` build the working directory by accident and
/// `mkslides build "" -d site` empty a directory the user never named.
///
/// Whether the target is a directory of decks or a single `.md` file is
/// [`crate::builder::discover`]'s decision, not this check's.
///
/// # Errors
///
/// Returns [`MkslidesError::PathNotFound`] for an empty path or a path that does not exist.
fn checked_input(path: &Path) -> Result<(), MkslidesError> {
    if path.as_os_str().is_empty() || !path.exists() {
        return Err(MkslidesError::PathNotFound {
            path: path.to_path_buf(),
        });
    }
    Ok(())
}

/// Reports every key the config file sets that the contract does not define (`D-5`).
///
/// [`load`] collects those keys instead of printing them, because it takes no [`Diagnostics`]; the
/// command line is where the two halves meet, since it is the only place that knows which file was
/// read. Under `--strict` the first key aborts the run through [`Diagnostics::warn`]'s `Err` with
/// its text unchanged (AAP 0.4.8), before any output exists to be half-written.
///
/// # Errors
///
/// Returns [`MkslidesError::EscalatedWarning`] for the first unknown key when the run is strict.
fn report_unknown_keys(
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

/// Whether this build's input and site dir collide (`D-14`), with both spellings made absolute.
///
/// An empty `-d ''` is left to [`crate::builder::build_site`], which answers it with `D-13`: made
/// absolute, an empty spelling would name the working directory itself, and the input would then be
/// reported as "inside the site dir" — a directory the user never spelled. Only a site dir the user
/// actually named can be collided with.
fn input_inside_site_dir(input: &Path, site_dir: &Path) -> bool {
    !site_dir.as_os_str().is_empty() && is_inside(&absolute(input), &absolute(site_dir))
}

/// Whether `input` is the site dir itself or lies inside it (`D-14`).
///
/// The row exists because `build` empties the site dir before it writes: an input inside it would
/// take the user's own sources with it. Both sides are folded lexically first, so `site/../site`
/// and `site` compare equal without the filesystem being touched — the site dir usually does not
/// exist on a first build, so canonicalising would fail exactly where the answer is needed.
/// Comparison is component-wise ([`Path::starts_with`]) rather than by string prefix, so
/// `site-archive` is a sibling and not a child. A site dir that is merely *inside* the input is
/// allowed: discovery skips it (AAP 0.4.8).
///
/// The two paths are compared as given, so callers pass the results of [`absolute`]. An empty site
/// dir names nothing and therefore contains nothing: `-d ''` is `D-13`, which the builder raises,
/// not this guard ([`input_inside_site_dir`] keeps that spelling away from it).
fn is_inside(input: &Path, site_dir: &Path) -> bool {
    if site_dir.as_os_str().is_empty() {
        return false;
    }
    let site_dir = fold(site_dir);
    // `..` alone folds to the empty path, which `starts_with` treats as a prefix of everything.
    !site_dir.as_os_str().is_empty() && fold(input).starts_with(&site_dir)
}

/// Resolves `path` against the current directory and folds its `.` and `..` components.
///
/// Not `fs::canonicalize`: the site dir usually does not exist yet, and following links would
/// compare a path as resolved against an entry as spelled. Folding puts two spellings of one
/// location into one shape without touching the filesystem. If the current directory cannot be
/// read, the path is folded as given, which still compares two relative paths correctly.
fn absolute(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(current) => current.join(path),
            Err(_) => path.to_path_buf(),
        }
    };
    fold(&joined)
}

/// Folds `.` and `..` out of `path` component by component, leaving the filesystem alone.
fn fold(path: &Path) -> PathBuf {
    let mut folded = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => folded.push(prefix.as_os_str()),
            Component::RootDir => folded.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            // A `..` that climbs above the root names the root itself, so a failed pop is the
            // correct result: it keeps `/..` folded to `/`.
            Component::ParentDir => {
                folded.pop();
            }
            Component::Normal(part) => folded.push(part),
        }
    }
    folded
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::{CommandFactory, Parser};

    /// The sub-command `name` as `clap` sees it, so the assertions read the surface the binary
    /// exposes rather than the struct definitions behind it.
    fn subcommand(name: &str) -> clap::Command {
        Cli::command()
            .get_subcommands()
            .find(|command| command.get_name() == name)
            .cloned()
            .unwrap_or_else(|| panic!("sub-command '{name}' is missing"))
    }

    /// The argument named `name`, matched by its long option or by its derive-assigned id, so a
    /// test can name `config-file` (the option the user types) or `path` (a positional).
    fn argument<'a>(command: &'a clap::Command, name: &str) -> &'a clap::Arg {
        command
            .get_arguments()
            .find(|argument| {
                argument.get_id().as_str() == name || argument.get_long() == Some(name)
            })
            .unwrap_or_else(|| panic!("argument '{name}' is missing"))
    }

    /// Every long option a command accepts, sorted. `clap` adds `--help` (and `--version` at the
    /// root) lazily, so those are asserted through a parse instead of through this list.
    fn long_names(command: &clap::Command) -> Vec<String> {
        let mut names: Vec<String> = command
            .get_arguments()
            .filter_map(|argument| argument.get_long())
            .map(str::to_owned)
            .collect();
        names.sort();
        names
    }

    /// An argument's default values, as the text clap would apply.
    fn default_values(argument: &clap::Arg) -> Vec<String> {
        argument
            .get_default_values()
            .iter()
            .map(|value| value.to_string_lossy().into_owned())
            .collect()
    }

    /// An argument's value names, as the help text spells them.
    fn value_names(argument: &clap::Arg) -> Vec<String> {
        argument
            .get_value_names()
            .unwrap_or_default()
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn there_are_exactly_two_sub_commands() {
        let names: Vec<String> = Cli::command()
            .get_subcommands()
            .map(|command| command.get_name().to_owned())
            .collect();
        assert_eq!(names, ["build", "serve"]);
    }

    #[test]
    fn build_exposes_its_option_set() {
        let build = subcommand("build");
        assert_eq!(long_names(&build), ["config-file", "site-dir", "strict"]);
        assert_eq!(argument(&build, "config-file").get_short(), Some('f'));
        assert_eq!(argument(&build, "site-dir").get_short(), Some('d'));
        assert_eq!(argument(&build, "strict").get_short(), Some('s'));
        assert_eq!(default_values(argument(&build, "site-dir")), ["site"]);
        assert_eq!(value_names(argument(&build, "config-file")), ["FILE"]);
        assert_eq!(value_names(argument(&build, "site-dir")), ["DIR"]);
    }

    #[test]
    fn serve_exposes_its_option_set() {
        let serve = subcommand("serve");
        assert_eq!(long_names(&serve), ["config-file", "no-reload", "strict"]);
        assert_eq!(argument(&serve, "config-file").get_short(), Some('f'));
        assert_eq!(argument(&serve, "strict").get_short(), Some('s'));
        // `--no-reload` has no short form: `-n` would be an invention of this tool, not a contract.
        assert_eq!(argument(&serve, "no-reload").get_short(), None);
        assert_eq!(value_names(argument(&serve, "config-file")), ["FILE"]);
    }

    #[test]
    fn serve_has_no_site_dir_and_no_http_server_options() {
        let serve = subcommand("serve");
        for absent in [
            "site-dir",
            "dev-addr",
            "open",
            "debounce-interval",
            "verbose",
        ] {
            assert!(
                !long_names(&serve).iter().any(|long| long == absent),
                "serve must not accept --{absent} (DR-9, DR-11)"
            );
        }
        assert!(!long_names(&subcommand("build"))
            .iter()
            .any(|long| long == "verbose"));
        assert!(!long_names(&Cli::command())
            .iter()
            .any(|long| long == "verbose"));
    }

    #[test]
    fn path_positional_defaults_to_the_current_directory() {
        for name in ["build", "serve"] {
            let command = subcommand(name);
            let path = argument(&command, "path");
            assert_eq!(default_values(path), ["."], "{name} PATH default");
            assert_eq!(value_names(path), ["PATH"], "{name} PATH value name");
            // One positional only: an unexpected second one would change which argument `clap`
            // treats as `PATH` and is rejected by `argument_errors_exit_with_two`.
            assert_eq!(command.get_positionals().count(), 1, "{name} positionals");
        }
    }

    #[test]
    fn build_and_serve_parse_their_own_option_sets() {
        match Cli::try_parse_from([
            "mkslides", "build", "slides", "-f", "conf.yml", "-d", "out", "-s",
        ])
        .expect("build parses its own options")
        .command
        {
            Command::Build(args) => {
                assert_eq!(args.path, Path::new("slides"));
                assert_eq!(args.config_file.as_deref(), Some(Path::new("conf.yml")));
                assert_eq!(args.site_dir, Path::new("out"));
                assert!(args.strict);
            }
            other => panic!("expected build, got {other:?}"),
        }

        match Cli::try_parse_from(["mkslides", "serve", "--no-reload"])
            .expect("serve parses its own options")
            .command
        {
            Command::Serve(args) => {
                assert_eq!(args.path, Path::new("."));
                assert_eq!(args.config_file, None);
                assert!(!args.strict);
                assert!(args.no_reload);
            }
            other => panic!("expected serve, got {other:?}"),
        }
    }

    #[test]
    fn serve_rejects_the_site_dir_option() {
        assert!(Cli::try_parse_from(["mkslides", "serve", "-d", "out"]).is_err());
        assert!(Cli::try_parse_from(["mkslides", "build"]).is_ok());
    }

    #[test]
    fn empty_path_values_reach_the_diagnostics_instead_of_clap() {
        match Cli::try_parse_from(["mkslides", "build", ""])
            .expect("an empty PATH parses")
            .command
        {
            Command::Build(args) => {
                assert_eq!(args.path, Path::new(""));
                assert_eq!(args.site_dir, Path::new("site"));
            }
            other => panic!("expected build, got {other:?}"),
        }
        match Cli::try_parse_from(["mkslides", "build", "-f", "", "-d", ""])
            .expect("empty option values parse")
            .command
        {
            Command::Build(args) => {
                assert_eq!(args.config_file.as_deref(), Some(Path::new("")));
                assert_eq!(args.site_dir, Path::new(""));
            }
            other => panic!("expected build, got {other:?}"),
        }
        assert!(Cli::try_parse_from(["mkslides", "serve", "-f", ""]).is_ok());
    }

    #[test]
    fn run_maps_an_empty_path_to_d1() {
        let error = run(Cli {
            command: Command::Build(BuildArgs {
                path: PathBuf::new(),
                config_file: None,
                site_dir: PathBuf::from("site"),
                strict: false,
            }),
        })
        .expect_err("an empty PATH is D-1");
        assert!(
            matches!(error, MkslidesError::PathNotFound { .. }),
            "{error}"
        );
    }

    #[test]
    fn run_maps_a_missing_config_file_to_d2() {
        let error = run(Cli {
            command: Command::Serve(ServeArgs {
                path: PathBuf::from("Cargo.toml"),
                config_file: Some(PathBuf::from("mkslides-no-such-config.yml")),
                strict: false,
                no_reload: true,
            }),
        })
        .expect_err("a missing -f target is D-2");
        assert!(
            matches!(error, MkslidesError::ConfigFileNotFound { .. }),
            "{error}"
        );
    }

    #[test]
    fn run_refuses_an_input_inside_the_site_dir() {
        // `Cargo.toml` exists in the crate root, which is where the test binary runs, and the
        // fixture config keeps the check hermetic: nothing here depends on the user's own files.
        let error = run(Cli {
            command: Command::Build(BuildArgs {
                path: PathBuf::from("Cargo.toml"),
                config_file: Some(PathBuf::from("tests/fixtures/reference/mkslides.yml")),
                site_dir: PathBuf::from("."),
                strict: false,
            }),
        })
        .expect_err("a PATH inside the site dir is D-14");
        assert!(
            matches!(error, MkslidesError::InputInsideSiteDir { .. }),
            "{error}"
        );
    }

    #[test]
    fn version_prints_one_line() {
        // Global per AAP 0.4.1: the same one line wherever the option is spelled, at the top level
        // and after either sub-command.
        let invocations: [&[&str]; 6] = [
            &["mkslides", "-V"],
            &["mkslides", "--version"],
            &["mkslides", "build", "-V"],
            &["mkslides", "build", "--version"],
            &["mkslides", "serve", "-V"],
            &["mkslides", "serve", "--version"],
        ];
        for argv in invocations {
            let error = Cli::command()
                .try_get_matches_from(argv)
                .expect_err("--version is not a run");
            assert_eq!(
                error.kind(),
                clap::error::ErrorKind::DisplayVersion,
                "{argv:?}"
            );
            assert_eq!(error.exit_code(), 0, "{argv:?}");
            let text = error.to_string();
            assert_eq!(text.lines().count(), 1, "{argv:?}: {text}");
            assert_eq!(
                text.trim_end(),
                concat!("mkslides ", env!("CARGO_PKG_VERSION")),
                "DR-12: one line, `<binary> <crate version>`, after the sub-commands too"
            );
        }
    }

    #[test]
    fn help_prints_to_stdout_and_exits_zero() {
        let invocations: [&[&str]; 3] = [
            &["mkslides", "--help"],
            &["mkslides", "build", "--help"],
            &["mkslides", "serve", "--help"],
        ];
        for argv in invocations {
            let error = Cli::command()
                .try_get_matches_from(argv)
                .expect_err("--help is not a run");
            assert_eq!(
                error.kind(),
                clap::error::ErrorKind::DisplayHelp,
                "{argv:?}"
            );
            assert_eq!(error.exit_code(), 0, "{argv:?}");
            assert!(!error.use_stderr(), "{argv:?} prints to stdout");
        }
    }

    #[test]
    fn help_is_not_a_subcommand() {
        // `clap`'s built-in `help` verb would be a third command beside the two AAP 0.4.1 fixes, so
        // it is disabled and both spellings become the argument error of AAP 0.4.2.
        for argv in [
            &["mkslides", "help"][..],
            &["mkslides", "help", "build"][..],
        ] {
            let error = Cli::try_parse_from(argv).expect_err("this is not a sub-command");
            assert_eq!(error.exit_code(), 2, "{argv:?}: {error}");
            assert_eq!(
                error.kind(),
                clap::error::ErrorKind::InvalidSubcommand,
                "{argv:?}"
            );
            assert!(error.to_string().contains("Usage:"), "{argv:?}: {error}");
        }
        // The surviving help affordance is `-h`/`--help`, covered by
        // `help_prints_to_stdout_and_exits_zero` at the top level and on both sub-commands.
    }

    #[test]
    fn argument_errors_exit_with_two() {
        let invocations: [&[&str]; 5] = [
            &["mkslides", "nope"],
            &["mkslides", "build", "--nope"],
            &["mkslides", "build", "--config-file"],
            &["mkslides", "build", "a", "b"],
            &["mkslides"],
        ];
        for argv in invocations {
            let error = Cli::command()
                .try_get_matches_from(argv)
                .expect_err("this invocation is an argument error");
            assert_eq!(error.exit_code(), 2, "{argv:?}: {error}");
        }
    }

    #[test]
    fn is_inside_matches_the_d14_table() {
        let cases = [
            // The site dir itself, and the two spellings of a child of it.
            ("/work/site", "/work/site", true),
            ("/work/site/deck.md", "/work/site", true),
            ("/work/site/deck.md", "/work/site/", true),
            // A sibling, the parent, and the site dir nested inside the input: all allowed.
            ("/work/other/deck.md", "/work/site", false),
            ("/work", "/work/site", false),
            ("/work", "/work/site/deck.md", false),
            // A shared string prefix is not a shared path component.
            ("/work/site-archive/deck.md", "/work/site", false),
            // `.` and `..` are folded before the comparison.
            ("/work/site/./a/deck.md", "/work/site", true),
            ("/work/site/a/../deck.md", "/work/site", true),
            // An empty site dir names nothing, so nothing is inside it (`-d ''` is D-13).
            ("/work/anything.md", "", false),
        ];
        for (input, site_dir, expected) in cases {
            assert_eq!(
                is_inside(Path::new(input), Path::new(site_dir)),
                expected,
                "input {input}, site dir {site_dir}"
            );
        }
    }

    #[test]
    fn an_empty_site_dir_is_left_to_the_builders_d13() {
        // `-d ''` must not be reported as "inside the site dir": made absolute it would name the
        // working directory, and the row AAP 0.4.3 fixes for it is D-13.
        assert!(!input_inside_site_dir(Path::new("input"), Path::new("")));
        assert!(input_inside_site_dir(
            Path::new("site/decks"),
            Path::new("site")
        ));
        assert!(!input_inside_site_dir(
            Path::new("input"),
            Path::new("site")
        ));
    }

    #[test]
    fn a_path_that_names_nothing_is_d1() {
        for path in [
            Path::new(""),
            Path::new("mkslides-cli-test-no-such-path/decks"),
        ] {
            match checked_input(path) {
                Err(MkslidesError::PathNotFound { path: reported }) => {
                    assert_eq!(reported, path);
                }
                other => panic!("expected D-1 for {path:?}, got {other:?}"),
            }
        }
        // The current directory always exists, so the check passes and the build decides the rest.
        assert!(checked_input(Path::new(".")).is_ok());
    }

    #[test]
    fn an_unknown_config_key_is_reported_once_per_key() {
        let config = Config {
            unknown_keys: vec!["index.favicon".to_string(), "slides.title".to_string()],
            ..Config::default()
        };
        let file = Path::new("mkslides.yml");

        let mut lenient = Diagnostics::new(false);
        assert!(report_unknown_keys(&mut lenient, &config, Some(file)).is_ok());
        assert_eq!(lenient.warnings_emitted(), 2);

        let mut strict = Diagnostics::new(true);
        match report_unknown_keys(&mut strict, &config, Some(file)) {
            Err(MkslidesError::EscalatedWarning(text)) => {
                assert_eq!(text, "unknown config key 'index.favicon' in mkslides.yml");
                assert_eq!(
                    strict.warnings_emitted(),
                    1,
                    "strict stops at the first key"
                );
            }
            other => panic!("expected an escalated warning, got {other:?}"),
        }
    }

    #[test]
    fn the_default_config_reports_no_unknown_keys() {
        let mut diagnostics = Diagnostics::new(true);
        assert!(report_unknown_keys(&mut diagnostics, &Config::default(), None).is_ok());
        assert_eq!(diagnostics.warnings_emitted(), 0);
    }
}
