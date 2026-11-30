//! Layer 1 of the acceptance suite: the compiled binary, driven exactly as a user drives it
//! (`AAP` 0.12.3, `SC-5`'s first clause).
//!
//! Every case spawns the `mkslides` binary through `assert_cmd` and asserts one row of the interface
//! contract: the command surface and its defaults (`AAP` 0.4.1), the exit-code and stream contract
//! (0.4.2), input selection (0.4.3), and the diagnostics `D-1` … `D-16` of 0.4.7. The diagnostic
//! text is pinned as a literal, so a message change fails this suite by design: that wording is the
//! product's contract with its user, not an implementation detail. `D-17` (0.4.7) is asserted in
//! `tests/webview_smoke.rs`, the display-bound ignored suite, because its trigger needs a display
//! and a real `serve` process.
//!
//! Three conventions hold throughout:
//!
//! * **Nothing is written into the repository.** Every build starts from a copy of the committed
//!   reference fixture (`tests/fixtures/reference`, `AAP` 0.12.5) inside a [`TempDir`], and every
//!   site dir is named inside that copy.
//! * **Every path in an assertion comes from the temp directory the run was given**, through
//!   [`shown`], so no case hard-codes a separator or depends on where `cargo test` was started.
//! * **A successful run leaves `stdout` empty** (`AAP` 0.4.2): every exit-0 case asserts that, and
//!   every diagnostic case asserts it too, because diagnostics go to `stderr` and nowhere else.
//!
//! No case is `#[ignore]`d: this suite runs in `cargo test --all` on Linux, macOS and Windows with no
//! display (`AAP` 0.12.8). `D-16` is reached through the debug-build hook the preview owns
//! (`MKSLIDES_NO_WEBVIEW`), and `D-13` through a `-d` path already occupied by a regular file rather
//! than through permission bits, which a container running as root would not honour.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use assert_cmd::prelude::*;
use predicates::prelude::*;
use tempfile::TempDir;

/// The committed reference fixture every build in this suite starts from (`AAP` 0.12.5).
const FIXTURE: &str = "tests/fixtures/reference";

/// The guidance sentence `D-16` ends with, per platform (`AAP` 0.6.1).
///
/// Written out here rather than imported from `mkslides::error` on purpose: a test that reused the
/// binary's own constant would keep passing if both copies drifted from the contract together.
#[cfg(target_os = "linux")]
const WEBVIEW_GUIDANCE: &str =
    "install libwebkit2gtk-4.1-0 and libgtk-3-0 (Debian/Ubuntu) or webkit2gtk4.1 and gtk3 (Fedora)";

/// macOS guidance for `D-16` (`AAP` 0.6.1).
#[cfg(target_os = "macos")]
const WEBVIEW_GUIDANCE: &str = "macOS 11 or newer is required";

/// Windows guidance for `D-16` (`AAP` 0.6.1).
#[cfg(target_os = "windows")]
const WEBVIEW_GUIDANCE: &str = "install the Microsoft Edge WebView2 Evergreen Runtime";

/// Guidance for a platform `NFR-5` does not name, where `wry` serves through WebKitGTK.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
const WEBVIEW_GUIDANCE: &str =
    "install libwebkit2gtk-4.1-0 and libgtk-3-0 (Debian/Ubuntu) or webkit2gtk4.1 and gtk3 (Fedora)";

/// The detail `D-16` carries when the preview's debug-build hook, not a runtime failure, is what
/// refused the window (`AAP` 0.9.1).
///
/// Written out here for the same reason `WEBVIEW_GUIDANCE` is: it is a literal of the contract this
/// case pins, not a value to take from the binary. It is also the case's discriminator — a genuine
/// runtime failure carries the runtime's own detail instead — so the case fails if the hook stops
/// being compiled in or stops being consulted.
const NO_WEBVIEW_HOOK_DETAIL: &str = "MKSLIDES_NO_WEBVIEW is set";

/// A `mkslides` invocation of the binary Cargo built for this test run.
///
/// `CARGO_BIN_EXE_mkslides` is Cargo's own handle on that binary, so the suite always drives the
/// artefact built from this tree rather than whatever happens to be on `PATH`.
fn mkslides() -> Command {
    Command::new(env!("CARGO_BIN_EXE_mkslides"))
}

/// `mkslides` run with `workspace` as its working directory.
///
/// The working directory is what decides which `mkslides.yml` a run without `-f` reads (`AAP`
/// 0.4.3), and it is where the default site dir `site` lands, so every case that cares about
/// either sets it explicitly instead of inheriting wherever `cargo test` was started.
fn in_workspace(workspace: &Path) -> Command {
    let mut command = mkslides();
    command.current_dir(workspace);
    command
}

/// The committed fixture's location on disk.
fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE)
}

/// A [`TempDir`] holding a copy of the reference fixture.
fn fixture_copy() -> TempDir {
    let workspace = TempDir::new().expect("a temporary directory for the fixture copy");
    copy_tree(&fixture_dir(), workspace.path());
    workspace
}

/// Copies `from` into `to` recursively, binary-safe.
///
/// Binary-safe matters: `img/pic.png` is a real PNG and the asset-copy step is under test, so a
/// text-only copy would corrupt the very file the build has to carry into the site dir.
fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to)
        .unwrap_or_else(|error| panic!("cannot create {}: {error}", to.display()));
    let entries = fs::read_dir(from)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", from.display()));
    for entry in entries {
        let entry = entry.unwrap_or_else(|error| panic!("cannot read {}: {error}", from.display()));
        let source = entry.path();
        let destination = to.join(entry.file_name());
        let kind = entry
            .file_type()
            .unwrap_or_else(|error| panic!("cannot stat {}: {error}", source.display()));
        if kind.is_dir() {
            copy_tree(&source, &destination);
        } else {
            fs::copy(&source, &destination).unwrap_or_else(|error| {
                panic!(
                    "cannot copy {} to {}: {error}",
                    source.display(),
                    destination.display()
                )
            });
        }
    }
}

/// Writes `contents` to `path`, creating its parent directories first.
fn write(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .unwrap_or_else(|error| panic!("cannot create {}: {error}", parent.display()));
    }
    fs::write(path, contents)
        .unwrap_or_else(|error| panic!("cannot write {}: {error}", path.display()));
}

/// Reads `path` as UTF-8, naming it if that fails.
fn read(path: &Path) -> String {
    fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()))
}

/// `path` spelled the way a diagnostic prints it.
///
/// Assertions compare against this rather than against a string built with `/`, so they hold on
/// every platform the tool ships to (`NFR-5`).
fn shown(path: &Path) -> String {
    path.display().to_string()
}

/// A status assertion written for a successful run: exit `0`, `stdout` empty, `stderr` empty.
fn happy_path(command: &mut Command) -> assert_cmd::assert::Assert {
    command
        .assert()
        .code(0)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::is_empty())
}

// ---------------------------------------------------------------------------------------------
// The command surface (`AAP` 0.4.1) and its streams and exit codes (0.4.2).
// ---------------------------------------------------------------------------------------------

/// `build --help` names the four inputs `AAP` 0.4.1 gives it and writes to `stdout` at exit `0`.
///
/// The help text is user-facing (`AAP` 0.4.2), so an internal deviation-register identifier must
/// never reach it: the register lives in `COMPATIBILITY.md` and in this crate's module docs, never
/// in what the binary prints.
#[test]
fn build_help_lists_options() {
    mkslides()
        .args(["build", "--help"])
        .assert()
        .code(0)
        .stdout(predicate::str::contains("--config-file"))
        .stdout(predicate::str::contains("--site-dir"))
        .stdout(predicate::str::contains("--strict"))
        .stdout(predicate::str::contains("PATH"))
        .stdout(predicate::str::contains("DR-").not())
        .stderr(predicate::str::is_empty());
}

/// `serve --help` names its own option set and none of the upstream options this tool drops.
///
/// `--dev-addr`, `--open` and `--debounce-interval` are absent because there is no HTTP server, no
/// browser to open and a fixed 200 ms debounce (`DR-9`); `--verbose` is absent from both
/// sub-commands (`DR-11`).
///
/// `DR-9` and `DR-11` are named here, in the source, not in the printed text: the help output is
/// user-facing (`AAP` 0.4.2), so no deviation-register identifier may reach it.
#[test]
fn serve_help_lists_options() {
    mkslides()
        .args(["serve", "--help"])
        .assert()
        .code(0)
        .stdout(predicate::str::contains("--config-file"))
        .stdout(predicate::str::contains("--strict"))
        .stdout(predicate::str::contains("--no-reload"))
        .stdout(predicate::str::contains("--dev-addr").not())
        .stdout(predicate::str::contains("--open").not())
        .stdout(predicate::str::contains("--debounce-interval").not())
        .stdout(predicate::str::contains("--verbose").not())
        .stdout(predicate::str::contains("DR-").not())
        .stderr(predicate::str::is_empty());
}

/// `--no-reload` is the one option `serve` has that `build` does not (`AAP` 0.4.1).
#[test]
fn serve_help_lists_no_reload() {
    mkslides()
        .args(["serve", "--help"])
        .assert()
        .code(0)
        .stdout(predicate::str::contains("--no-reload"))
        .stderr(predicate::str::is_empty());
}

/// `--version` prints one line — `mkslides <version>` — rather than upstream's three (`DR-12`).
#[test]
fn version_prints_single_line() {
    let expected = format!("mkslides {}\n", env!("CARGO_PKG_VERSION"));
    mkslides()
        .arg("--version")
        .assert()
        .code(0)
        .stdout(predicate::eq(expected))
        .stderr(predicate::str::is_empty());
}

/// `-V/--version` is a global option: both sub-commands answer it exactly as the top level does.
///
/// `AAP` 0.4.1 makes it apply to both sub-commands, and `DR-12` fixes the text as the single line
/// `mkslides <crate version>`, so the sub-command spellings are asserted against the same expected
/// bytes rather than merely against a non-empty `stdout`: a `clap`-default rendering would print the
/// sub-command's own display name here. Every case exits `0` with `stderr` empty (`AAP` 0.4.2).
#[test]
fn version_option_is_global() {
    let expected = format!("mkslides {}\n", env!("CARGO_PKG_VERSION"));
    let invocations: [&[&str]; 6] = [
        &["-V"],
        &["--version"],
        &["build", "-V"],
        &["build", "--version"],
        &["serve", "-V"],
        &["serve", "--version"],
    ];
    for argv in invocations {
        mkslides()
            .args(argv)
            .assert()
            .code(0)
            .stdout(predicate::eq(expected.clone()))
            .stderr(predicate::str::is_empty());
    }
}

/// An unknown option is a `clap` argument error: exit `2`, `stdout` empty, usage on `stderr`.
#[test]
fn unknown_argument_exits_2() {
    mkslides()
        .args(["build", "--no-such-flag"])
        .assert()
        .code(2)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("Usage:"));
}

/// An unknown sub-command is a `clap` argument error: exit `2`, `stdout` empty, usage on `stderr`.
#[test]
fn unknown_subcommand_exits_2() {
    mkslides()
        .arg("frobnicate")
        .assert()
        .code(2)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("Usage:"));
}

/// `help` is not a third verb: the two sub-commands of `AAP` 0.4.1 are the whole surface.
///
/// `clap` would otherwise synthesise its own `help` sub-command and advertise it under `Commands:`.
/// With that disabled, both spellings are the unknown-sub-command argument error of `AAP` 0.4.2 —
/// exit `2`, `stdout` empty, `clap`'s message and a usage line on `stderr` — while `--help` keeps
/// answering at exit `0` and lists only `build` and `serve`.
#[test]
fn help_is_not_a_subcommand() {
    for argv in [&["help"][..], &["help", "build"][..]] {
        mkslides()
            .args(argv)
            .assert()
            .code(2)
            .stdout(predicate::str::is_empty())
            .stderr(predicate::str::contains("Usage:"));
    }

    mkslides()
        .arg("--help")
        .assert()
        .code(0)
        .stdout(predicate::str::contains("build"))
        .stdout(predicate::str::contains("serve"))
        .stdout(
            predicate::str::contains("Print this message or the help of the given subcommand(s)")
                .not(),
        )
        .stderr(predicate::str::is_empty());
}

/// A missing option value is a `clap` argument error: exit `2`, `stdout` empty, complaint on `stderr`.
///
/// `clap` words this one as "a value is required for '--site-dir <DIR>' but none was supplied"
/// followed by "For more information, try '--help'.", without a usage block, so the assertion pins
/// the sentence `clap` actually emits for this row rather than the usage line the other two share.
#[test]
fn missing_option_value_exits_2() {
    mkslides()
        .args(["build", "-d"])
        .assert()
        .code(2)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(
            "a value is required for '--site-dir <DIR>'",
        ));
}

// ---------------------------------------------------------------------------------------------
// Input selection (`AAP` 0.4.1, 0.4.3) and the states of 0.4.9.
// ---------------------------------------------------------------------------------------------

/// With no `PATH`, `build` uses the current working directory (`AAP` 0.4.1) and writes `site/`.
#[test]
fn build_defaults_to_cwd() {
    let workspace = fixture_copy();
    happy_path(in_workspace(workspace.path()).arg("build"));

    let index = workspace.path().join("site").join("index.html");
    assert!(
        index.is_file(),
        "a build with no PATH must write {}, the site dir default",
        shown(&index)
    );
}

/// `-d/--site-dir` moves the whole output tree and leaves no default `site/` behind.
#[test]
fn build_site_dir_option() {
    let workspace = fixture_copy();
    happy_path(in_workspace(workspace.path()).args(["build", "-d", "out"]));

    for page in ["index.html", "a.html"] {
        let page = workspace.path().join("out").join(page);
        assert!(page.is_file(), "-d out must write {}", shown(&page));
    }
    let default_site = workspace.path().join("site");
    assert!(
        !default_site.exists(),
        "no default site dir may appear when -d names another: {}",
        shown(&default_site)
    );
}

/// `-d/--site-dir` accepts a path that is a symbolic link to a directory: the site is written into
/// the directory the link names and the link itself survives (`AAP` 0.4.1, 0.4.3, `D-13`).
///
/// A linked output directory is how a user publishes into a directory that lives elsewhere, so the
/// run has to write through the link; replacing the link with a real directory would leave the
/// directory it named holding whatever was there before.
#[cfg(unix)]
#[test]
fn build_site_dir_symlink_to_a_directory_is_built_into() {
    use std::os::unix::fs::symlink;

    let workspace = fixture_copy();
    let published = TempDir::new().expect("the directory the link names");
    let link = workspace.path().join("alias");
    symlink(published.path(), &link).expect("a symlink to the published directory");

    happy_path(in_workspace(workspace.path()).args(["build", ".", "-d", "alias"]));

    for page in ["index.html", "a.html", "b.html", "sub/c.html"] {
        let page = published.path().join(page);
        assert!(page.is_file(), "-d alias must write {}", shown(&page));
    }
    assert!(
        fs::symlink_metadata(&link)
            .expect("the site dir is still there")
            .file_type()
            .is_symlink(),
        "-d alias must still be the link it was: {}",
        shown(&link)
    );
    let default_site = workspace.path().join("site");
    assert!(
        !default_site.exists(),
        "no default site dir may appear when -d names another: {}",
        shown(&default_site)
    );
}

/// `-f/--config-file` selects the config file, whose `index.title` reaches the index page.
#[test]
fn build_config_file_option() {
    let workspace = fixture_copy();
    write(
        &workspace.path().join("custom.yml"),
        r#"index:
  title: Custom
"#,
    );
    happy_path(in_workspace(workspace.path()).args(["build", "-f", "custom.yml", "-d", "out"]));

    let index = workspace.path().join("out").join("index.html");
    let page = read(&index);
    assert!(
        page.contains("<title>Custom</title>"),
        "{} must take its title from the -f config file",
        shown(&index)
    );
}

/// A missing `-f` target is `D-2`, while a missing *default* `mkslides.yml` is not an error.
///
/// The two halves are one test because they are one rule (`AAP` 0.4.3): only a file the user named
/// can be missing. The second half also pins the built-in `index.title` default of `Slides`
/// (`AAP` 0.4.4, `DR-2`), which is what a run with no config file at all produces.
#[test]
fn build_config_file_missing_exits_1() {
    let workspace = fixture_copy();
    in_workspace(workspace.path())
        .args(["build", "-f", "nope.yml", "-d", "out"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(
            "error: config file not found: nope.yml",
        ));

    fs::remove_file(workspace.path().join("mkslides.yml"))
        .expect("the fixture copy carries a mkslides.yml");
    happy_path(in_workspace(workspace.path()).args(["build", "-d", "out"]));

    let index = workspace.path().join("out").join("index.html");
    let page = read(&index);
    assert!(
        page.contains("<title>Slides</title>"),
        "{} must carry the built-in index.title default when no config file exists",
        shown(&index)
    );
}

/// A `PATH` that names nothing is `D-1`, reported exactly as the user spelled it.
#[test]
fn build_path_missing_exits_1() {
    let workspace = TempDir::new().expect("a temporary directory");
    in_workspace(workspace.path())
        .args(["build", "does-not-exist"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(
            "error: path not found: does-not-exist",
        ));
}

/// A `PATH` that is the site dir, or lies inside it, is `D-14` (`AAP` 0.4.8).
///
/// The guard exists because `build` empties the site dir before writing: an input inside it would
/// take the user's own sources with it. Both spellings are given relative to the working directory,
/// which is how a user writes them and how `D-14` prints them back, and the last case reaches the
/// two through a symlink, which gives one directory two names.
#[test]
fn build_input_inside_site_dir_exits_1() {
    let workspace = fixture_copy();
    fs::create_dir_all(workspace.path().join("site"))
        .expect("a site dir the guard can collide with");

    in_workspace(workspace.path())
        .args(["build", "site", "-d", "site"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(
            "error: input path site is inside the site dir site",
        ));

    fs::create_dir_all(workspace.path().join("site").join("slides"))
        .expect("a directory inside the site dir");
    in_workspace(workspace.path())
        .args(["build", "site/slides", "-d", "site"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(
            "error: input path site/slides is inside the site dir site",
        ));

    // A site dir that is a symlink to the input names the same directory, and the guard has to fire
    // before the build empties it. This is the class of the same defect on every platform; the
    // case-differing spelling of it needs a case-insensitive filesystem to name one directory twice.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        let linked = TempDir::new().expect("a temporary directory");
        let real = linked.path().join("real");
        fs::create_dir_all(real.join("sub")).expect("the deck directory the link points at");
        fs::write(real.join("a.md"), "# Deck A\n").expect("write the deck");
        fs::write(real.join("sub").join("b.md"), "# Deck B\n").expect("write the deck");
        symlink(&real, linked.path().join("alias")).expect("a symlink to the deck directory");

        let refusal = in_workspace(linked.path())
            .args(["build", "alias", "-d", "real"])
            .assert()
            .code(1)
            .stdout(predicate::str::is_empty())
            .stderr(predicate::str::contains(
                "error: input path alias is inside the site dir real",
            ));
        assert_eq!(
            String::from_utf8_lossy(&refusal.get_output().stderr),
            "error: input path alias is inside the site dir real\n",
            "D-14 is the only line the run prints"
        );

        assert!(
            real.join("a.md").is_file(),
            "the guard must leave {} where it is",
            shown(&real.join("a.md"))
        );
        assert!(
            real.join("sub").join("b.md").is_file(),
            "the guard must leave {} where it is",
            shown(&real.join("sub").join("b.md"))
        );
    }
}

/// `--strict` changes nothing on an input that produces no warning (`AAP` 0.4.8).
#[test]
fn build_strict_clean_input_exits_0() {
    let workspace = fixture_copy();
    happy_path(in_workspace(workspace.path()).args(["build", "--strict"]));

    let index = workspace.path().join("site").join("index.html");
    assert!(
        index.is_file(),
        "--strict on a clean input must still write {}",
        shown(&index)
    );
}

/// No Markdown anywhere is `D-15`: a warning, exit `0`, and an index page that explains itself.
#[test]
fn build_no_markdown_writes_empty_index_and_warns() {
    let workspace = TempDir::new().expect("a temporary directory with no decks");
    in_workspace(workspace.path())
        .args(["build", ".", "-d", "site"])
        .assert()
        .code(0)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::eq(concat!(
            "warning: no Markdown files found under .",
            "\n"
        )));

    let index = workspace.path().join("site").join("index.html");
    assert!(
        index.is_file(),
        "a deck-free build must still write {}",
        shown(&index)
    );
    let page = read(&index);
    assert!(
        page.contains("No slideshows found"),
        "{} must carry the empty-state message of D-15",
        shown(&index)
    );
}

/// Under `--strict` the `D-15` warning becomes the run's failure, with its text unchanged.
#[test]
fn build_no_markdown_strict_exits_1() {
    let workspace = TempDir::new().expect("a temporary directory with no decks");
    in_workspace(workspace.path())
        .args(["build", ".", "-d", "site", "--strict"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::eq(concat!(
            "error: no Markdown files found under .",
            "\n"
        )));
}

// ---------------------------------------------------------------------------------------------
// The diagnostics of `AAP` 0.4.7. Each case pins the row's exact wording, its exit code, and an
// empty `stdout`: the text is what tells a user which file, key or asset to change (`NFR-8`).
// ---------------------------------------------------------------------------------------------

/// `D-3`: a config file that does not parse, and one whose key carries the wrong type.
///
/// The line number is the parser's own and is pinned rather than ranged, because the whole point of
/// the row is that a reader can open the file at that line. The third case is the one a coerced
/// scalar would otherwise reach: `AAP` 0.4.4 declares `slides.theme` a `string`, so a number is the
/// wrong type and the row names the key as well as the line. The last case applies the same rule to
/// the `revealjs` map: a key present with a null is a wrong-typed `map` rather than an absent key,
/// so it is D-3 instead of a silent inheritance of the built-in default.
#[test]
fn build_invalid_config_yaml_reports_file_and_line() {
    let workspace = fixture_copy();
    let config = workspace.path().join("mkslides.yml");

    let cases = [
        (
            "index:\n  title: Reference\nslides: [unclosed\n",
            "error: invalid YAML in mkslides.yml at line 4: ",
        ),
        (
            "index: []\n",
            "error: invalid YAML in mkslides.yml at line 1: ",
        ),
        (
            "slides:\n  theme: 5\n",
            "error: invalid YAML in mkslides.yml at line 2: slides.theme: invalid type: integer \
             `5`, expected a string",
        ),
        (
            "revealjs: null\n",
            "error: invalid YAML in mkslides.yml at line 1: revealjs: invalid type: unit value, \
             expected a map",
        ),
    ];
    for (yaml, expected) in cases {
        write(&config, yaml);
        in_workspace(workspace.path())
            .args(["build", ".", "-d", "site"])
            .assert()
            .code(1)
            .stdout(predicate::str::is_empty())
            .stderr(predicate::str::contains(expected));
    }
}

/// `D-4`: a deck whose front matter is invalid, reported at the line's position **in the deck**.
///
/// The offending line is the fourth line of the file and the third line of the YAML block, so the
/// assertion on `4` is what holds `D-4` to an absolute line number (`AAP` 0.4.7) instead of one
/// relative to the block a reader would have to count out. The second case is a field of the wrong
/// type — `theme` is a `string` in `AAP` 0.4.4 — and pins the same absolute line for it. The third is
/// the `revealjs` field, typed a `map` by `AAP` 0.9.2: a null is a field of the wrong type there, the
/// same refusal the config file's key makes as `D-3`.
#[test]
fn build_invalid_front_matter_reports_deck_and_line() {
    let workspace = fixture_copy();
    let deck = workspace.path().join("bad.md");

    let cases = [
        (
            "---\ntheme: dracula\ntitle: Bad\nrevealjs: [unclosed\n---\n\n# Bad\n",
            format!("error: invalid YAML in {} at line 4: ", shown(&deck)),
        ),
        (
            "---\ntheme: 5\n---\n\n# Bad\n",
            format!(
                "error: invalid YAML in {} at line 2: theme: invalid type: integer `5`, expected \
                 a string or null",
                shown(&deck)
            ),
        ),
        (
            "---\nrevealjs: null\n---\n\n# Bad\n",
            format!(
                "error: invalid YAML in {} at line 2: revealjs: invalid type: unit value, expected \
                 a map",
                shown(&deck)
            ),
        ),
    ];
    for (text, expected) in cases {
        write(&deck, text);
        in_workspace(workspace.path())
            .arg("build")
            .arg(workspace.path())
            .args(["-d", "site"])
            .assert()
            .code(1)
            .stdout(predicate::str::is_empty())
            .stderr(predicate::str::contains(expected));
    }
}

/// The two layers agree on the `revealjs` map: a present null is refused in the config file and in a
/// deck's front matter alike (`AAP` 0.4.4, 0.4.5, `D-3`, `D-4`).
///
/// `AAP` 0.4.4 types the key and the field a `map`, so a null is a wrong-typed key in the config file
/// (`D-3`) and a wrong-typed field in front matter (`D-4`), both at exit 1 — neither layer may read it
/// as an absent key and inherit. A map is what both layers do admit, and it merges over the built-in
/// `{"history": true}` rather than replacing it, so the page always carries `history` (`0.4.5`).
#[test]
fn revealjs_null_is_refused_in_the_config_file_and_in_front_matter() {
    let workspace = fixture_copy();
    let config = workspace.path().join("mkslides.yml");

    write(&config, "revealjs: null\n");
    in_workspace(workspace.path())
        .args(["build", ".", "-d", "site"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(
            "error: invalid YAML in mkslides.yml at line 1: revealjs: invalid type: unit value, \
             expected a map",
        ));

    // The same null in a deck's front matter, with a config file that is valid so the deck is what
    // the run reports on.
    write(&config, "index:\n  title: Reference\n");
    let deck = workspace.path().join("nulls.md");
    write(&deck, "---\nrevealjs: null\n---\n\n# Nulls\n");
    in_workspace(workspace.path())
        .arg("build")
        .arg(workspace.path())
        .args(["-d", "site"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(format!(
            "error: invalid YAML in {} at line 2: revealjs: invalid type: unit value, expected a map",
            shown(&deck)
        )));

    // A map in the config file merges key by key over the built-in default.
    fs::remove_file(&deck).expect("the deck this test wrote should be removable");
    write(&config, "revealjs:\n  transition: none\n");
    happy_path(in_workspace(workspace.path()).args(["build", ".", "-d", "site"]));
    let page = read(&workspace.path().join("site").join("a.html"));
    assert!(
        page.contains(r#"var mkslidesConfig = {"history":true,"transition":"none"};"#),
        "a config map merges over the built-in default: {page}"
    );

    // With no config file at all, the built-in map alone is what the page carries.
    fs::remove_file(&config).expect("the fixture copy carries mkslides.yml");
    happy_path(in_workspace(workspace.path()).args(["build", ".", "-d", "site"]));
    let page = read(&workspace.path().join("site").join("a.html"));
    assert!(
        page.contains(r#"var mkslidesConfig = {"history":true};"#),
        "an absent config file leaves the built-in default alone: {page}"
    );
}

/// `D-5`: an unknown config key warns at every level the contract checks, and fails under `--strict`.
///
/// The first three cases are the top level, `index` and `slides`, which are the three sets `AAP`
/// 0.4.4 defines; the next three are keys the document does not spell as strings, which the walk
/// names by their own spelling because the typed parse ignores them silently. The `--strict` runs
/// show the same sentences becoming the run's failure with their text untouched (`0.4.8`, DR-17).
#[test]
fn build_unknown_config_key_warns() {
    let cases = [
        (
            "index:\n  title: Reference\nbogus: 1\n",
            "warning: unknown config key 'bogus' in mkslides.yml",
        ),
        (
            "index:\n  title: Reference\n  bogus: 1\n",
            "warning: unknown config key 'index.bogus' in mkslides.yml",
        ),
        (
            "index:\n  title: Reference\nslides:\n  bogus: 1\n",
            "warning: unknown config key 'slides.bogus' in mkslides.yml",
        ),
        (
            "index:\n  title: Reference\n1: x\n",
            "warning: unknown config key '1' in mkslides.yml",
        ),
        (
            "index:\n  title: Reference\n  1: x\n",
            "warning: unknown config key 'index.1' in mkslides.yml",
        ),
        (
            "index:\n  title: Reference\nslides:\n  true: y\n",
            "warning: unknown config key 'slides.true' in mkslides.yml",
        ),
    ];
    for (yaml, expected) in cases {
        let workspace = fixture_copy();
        write(&workspace.path().join("mkslides.yml"), yaml);
        in_workspace(workspace.path())
            .args(["build", ".", "-d", "site"])
            .assert()
            .code(0)
            .stdout(predicate::str::is_empty())
            .stderr(predicate::str::contains(expected));
    }

    for (yaml, expected) in [
        (
            "index:\n  title: Reference\nbogus: 1\n",
            "error: unknown config key 'bogus' in mkslides.yml",
        ),
        (
            "index:\n  title: Reference\n1: x\n",
            "error: unknown config key '1' in mkslides.yml",
        ),
    ] {
        let workspace = fixture_copy();
        write(&workspace.path().join("mkslides.yml"), yaml);
        in_workspace(workspace.path())
            .args(["build", ".", "-d", "site", "--strict"])
            .assert()
            .code(1)
            .stdout(predicate::str::is_empty())
            .stderr(predicate::str::contains(expected));
    }
}

/// `D-6`: an unknown front matter key warns and the deck is still built.
///
/// The second case is a key the block does not spell as a string: the typed parse takes it as an
/// unknown field without a word, so the block walk is the only place the row can name it, and it
/// names it by its own spelling (`AAP` 0.4.7, DR-17).
#[test]
fn build_unknown_front_matter_key_warns() {
    let workspace = fixture_copy();
    let deck = workspace.path().join("b.md");

    let cases = [
        ("theme: dracula\nnonsense: 1\n", "nonsense"),
        ("1: x\n", "1"),
    ];
    for (block, key) in cases {
        write(&deck, &format!("---\n{block}---\n\n# Deck B\n"));
        in_workspace(workspace.path())
            .arg("build")
            .arg(workspace.path())
            .args(["-d", "site"])
            .assert()
            .code(0)
            .stdout(predicate::str::is_empty())
            .stderr(predicate::str::contains(format!(
                "warning: unknown front matter key '{key}' in {}",
                shown(&deck)
            )));

        let page = workspace.path().join("site").join("b.html");
        assert!(
            page.is_file(),
            "an unknown front matter key must not stop the deck being built at {}",
            shown(&page)
        );
    }
}

/// `D-7`: a `plugins` entry that is not an allowlisted name is an error even without `--strict`.
///
/// The three inputs are the three shapes an entry reaches the loader in: an unknown name, a scalar
/// that is not a name, and upstream 2.0.24's `{name, extra_css, extra_javascript}` mapping (`DR-5`,
/// `DR-22`). The last one is why the row is reported before the typed parse: the parser's own
/// `invalid type: map` would name neither a plugin nor the allowlist (`AAP` 0.4.7, `0.11.2`).
#[test]
fn build_unknown_plugin_exits_1() {
    let cases = [
        ("plugins: [markdown, bogus]\n", "bogus"),
        ("plugins:\n  - markdown\n  - 1\n", "1"),
        (
            "plugins:\n  - name: markdown\n    extra_css: extra.css\n",
            "{name: markdown, extra_css: extra.css}",
        ),
    ];
    for (yaml, name) in cases {
        let workspace = fixture_copy();
        write(&workspace.path().join("mkslides.yml"), yaml);
        in_workspace(workspace.path())
            .args(["build", ".", "-d", "site"])
            .assert()
            .code(1)
            .stdout(predicate::str::is_empty())
            .stderr(predicate::str::contains(format!(
                "error: unknown plugin '{name}' in mkslides.yml; allowed: markdown, highlight, \
                 notes, search, zoom, math"
            )));
    }
}

/// `D-8`: a theme name that is not bundled warns and lists the bundled names.
#[test]
fn build_unknown_theme_warns() {
    let workspace = fixture_copy();
    write(
        &workspace.path().join("mkslides.yml"),
        r#"slides:
  theme: notatheme
"#,
    );
    in_workspace(workspace.path())
        .args(["build", ".", "-d", "site"])
        .assert()
        .code(0)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(
            "warning: theme 'notatheme' is not bundled; available: beige, black, black-contrast, \
             blood, dracula, league, moon, night, serif, simple, sky, solarized, white, \
             white-contrast, white_contrast_compact_verbatim_headers",
        ));

    let page = workspace.path().join("site").join("a.html");
    assert!(
        page.is_file(),
        "an unbundled theme name warns rather than failing the build at {}",
        shown(&page)
    );
    // The warning keeps the value the author wrote, and the page keeps a theme: it links the
    // built-in default, which the payload carries, instead of a stylesheet the build never writes
    // (AAP 0.2.2, 0.4.4, 0.4.7).
    let deck = read(&page);
    assert!(
        deck.contains(r#"href="revealjs/dist/theme/black.css""#),
        "an unbundled theme name still leaves the deck with a bundled theme: {deck}"
    );
    assert!(
        !deck.contains("notatheme.css"),
        "the deck links no stylesheet the tool did not write: {deck}"
    );
}

/// `D-9`: a highlight theme that is not bundled warns and lists the two that are.
#[test]
fn build_unknown_highlight_theme_warns() {
    let workspace = fixture_copy();
    write(
        &workspace.path().join("mkslides.yml"),
        r#"slides:
  highlight_theme: notahighlight
"#,
    );
    in_workspace(workspace.path())
        .args(["build", ".", "-d", "site"])
        .assert()
        .code(0)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(
            "warning: highlight theme 'notahighlight' is not bundled; available: monokai, zenburn",
        ));

    // As for the theme, the emitted link is the bundled default rather than the unbundled name.
    let deck = read(&workspace.path().join("site").join("a.html"));
    assert!(
        deck.contains(r#"href="revealjs/plugin/highlight/monokai.css""#),
        "an unbundled highlight theme still leaves the deck with a bundled highlight theme: {deck}"
    );
    assert!(
        !deck.contains("notahighlight.css"),
        "the deck links no stylesheet the tool did not write: {deck}"
    );
}

/// `D-8`/`D-9` for a path-shaped name: the warning still names the value as the author wrote it, and
/// the page links the bundled defaults instead of a stylesheet outside the vendored payload.
#[test]
fn build_path_shaped_theme_names_warn_and_link_the_bundled_defaults() {
    let workspace = fixture_copy();
    write(
        &workspace.path().join("mkslides.yml"),
        r#"slides:
  theme: ../../x
  highlight_theme: ../y
"#,
    );
    write(
        &workspace.path().join("themed.md"),
        "---\ntheme: ../../z\n---\n# Themed\n",
    );

    in_workspace(workspace.path())
        .args(["build", ".", "-d", "site"])
        .assert()
        .code(0)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(
            "warning: theme '../../x' is not bundled; available: beige, black, black-contrast, \
             blood, dracula, league, moon, night, serif, simple, sky, solarized, white, \
             white-contrast, white_contrast_compact_verbatim_headers",
        ))
        .stderr(predicate::str::contains(
            "warning: theme '../../z' is not bundled",
        ))
        .stderr(predicate::str::contains(
            "warning: highlight theme '../y' is not bundled; available: monokai, zenburn",
        ));

    // `themed.html` overrides the theme in its own front matter, `a.html` inherits the config value:
    // both pages must carry a link that stays inside the payload. The value's `/` is escaped as
    // `&#x2f;` in the emitted attribute — the template's own `revealjs/dist/theme/` is not — so an
    // escaped separator after the directory is a name that climbed out of it.
    for deck in ["themed.html", "a.html"] {
        let page = read(&workspace.path().join("site").join(deck));
        assert!(
            page.contains(r#"href="revealjs/dist/theme/black.css""#),
            "{deck} links the built-in theme rather than a path: {page}"
        );
        assert!(
            page.contains(r#"href="revealjs/plugin/highlight/monokai.css""#),
            "{deck} links the built-in highlight theme rather than a path: {page}"
        );
        assert!(
            !page.contains("theme/..&#x2f;") && !page.contains("highlight/..&#x2f;"),
            "{deck} carries no theme href that leaves the payload: {page}"
        );
    }
}

/// `D-10`: a referenced asset that does not exist warns, naming the asset and the deck.
#[test]
fn build_missing_asset_warns() {
    let workspace = fixture_copy();
    fs::remove_file(workspace.path().join("img").join("pic.png"))
        .expect("the fixture copy carries img/pic.png");

    in_workspace(workspace.path())
        .arg("build")
        .arg(workspace.path())
        .args(["-d", "site"])
        .assert()
        .code(0)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(format!(
            "warning: missing asset 'img/pic.png' referenced from {}",
            shown(&workspace.path().join("b.md"))
        )));
}

/// `D-11`: an asset that resolves outside `PATH` is skipped, and nothing is written outside the
/// site dir (`DR-23`).
#[test]
fn build_asset_outside_root_warns() {
    let root = TempDir::new().expect("a temporary directory");
    let source = root.path().join("source");
    copy_tree(&fixture_dir(), &source);

    let outside = root.path().join("outside.png");
    write(&outside, "outside-png");
    let deck = source.join("out.md");
    write(
        &deck,
        r#"# Outside

![Out](../outside.png)
"#,
    );

    let site = source.join("site");
    in_workspace(&source)
        .arg("build")
        .arg(&source)
        .args(["-d"])
        .arg(&site)
        .assert()
        .code(0)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(format!(
            "warning: asset '../outside.png' referenced from {} resolves outside {} and was not \
             copied",
            shown(&deck),
            shown(&source)
        )));

    assert_eq!(
        read(&outside),
        "outside-png",
        "{} must be left exactly as it was",
        shown(&outside)
    );
    for escaped in [site.join("outside.png"), source.join("outside.png")] {
        assert!(
            !escaped.exists(),
            "the skipped asset must not be copied to {}",
            shown(&escaped)
        );
    }
}

/// `D-11`: a referenced asset that is a symbolic link to a file outside `PATH`.
///
/// The link is the same escape as a lexical `../`, spelled the way the filesystem resolves it, so it
/// is refused in the same words, its target's bytes are never published into the site, and `--strict`
/// stops the run at that warning (`DR-23`, AAP 0.4.8). Unix only: creating a symbolic link needs a
/// privilege Windows does not grant an ordinary test process.
#[cfg(unix)]
#[test]
fn build_symlinked_asset_outside_root_warns() {
    use std::os::unix::fs::symlink;

    let root = TempDir::new().expect("a temporary directory");
    let source = root.path().join("source");
    copy_tree(&fixture_dir(), &source);

    let target = root.path().join("outside.txt");
    write(&target, "SYMLINK TARGET CONTENT OUTSIDE THE INPUT\n");
    symlink(&target, source.join("linked.png")).expect("a link out of the input root");
    let deck = source.join("link.md");
    write(
        &deck,
        r#"# Linked

![Linked](linked.png)
"#,
    );

    let refusal = format!(
        "asset 'linked.png' referenced from {} resolves outside {} and was not copied",
        shown(&deck),
        shown(&source)
    );

    in_workspace(&source)
        .arg("build")
        .arg(&source)
        .args(["-d", "site"])
        .assert()
        .code(0)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(format!("warning: {refusal}")));

    let copied = source.join("site/linked.png");
    assert!(
        !copied.exists(),
        "the link's target must not be published to {}",
        shown(&copied)
    );
    assert_eq!(
        read(&target),
        "SYMLINK TARGET CONTENT OUTSIDE THE INPUT\n",
        "{} must be left exactly as it was",
        shown(&target)
    );

    in_workspace(&source)
        .arg("build")
        .arg(&source)
        .args(["-d", "site", "-s"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(format!("error: {refusal}")));
}

/// `D-11`: `slides.favicon` naming a path outside the directory it resolves against.
///
/// The file is neither copied to the site root nor linked from any page, the warning names the config
/// file the user has to edit, and `--strict` turns that warning into the run's failure (`DR-23`).
#[test]
fn build_favicon_outside_root_warns_and_links_nothing() {
    let workspace = fixture_copy();
    let config = workspace.path().join("mkslides.yml");
    let outside = workspace.path().join("outside.png");
    write(&outside, "an icon from outside the input tree\n");
    write(&config, "slides:\n  favicon: ../outside.png\n");

    // Two fragments rather than one joined predicate: `AndPredicate` is not `Clone`, and both the
    // lenient and the strict run have to assert the same sentence.
    let asset = "asset '../outside.png' referenced from ";
    let rule = "resolves outside . and was not copied";

    in_workspace(workspace.path())
        .args(["build", ".", "-d", "site"])
        .assert()
        .code(0)
        .stdout(predicate::str::is_empty())
        .stderr(
            predicate::str::contains("warning: ")
                .and(predicate::str::contains(asset))
                .and(predicate::str::contains(rule)),
        );

    let site = workspace.path().join("site");
    let published = site.join("outside.png");
    assert!(
        !published.exists(),
        "a file from outside the config directory must not reach {}",
        shown(&published)
    );
    for page in ["index.html", "a.html"] {
        assert!(
            !read(&site.join(page)).contains("rel=\"icon\""),
            "{page} must link no icon"
        );
    }
    assert_eq!(
        read(&outside),
        "an icon from outside the input tree\n",
        "{} must be left exactly as it was",
        shown(&outside)
    );

    in_workspace(workspace.path())
        .args(["build", ".", "-d", "site", "-s"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(
            predicate::str::contains("error: ")
                .and(predicate::str::contains(asset))
                .and(predicate::str::contains(rule)),
        );
}

/// The control for the case above: a favicon inside the config file's own directory is still copied
/// to the site root under its own name and linked from every page (`FR-3`, AAP 0.4.4).
#[test]
fn build_favicon_inside_the_config_directory_is_copied_and_linked() {
    let workspace = fixture_copy();
    let config = workspace.path().join("mkslides.yml");
    write(&config, "slides:\n  favicon: icon.png\n");
    write(
        &workspace.path().join("icon.png"),
        "the author's own icon\n",
    );

    happy_path(in_workspace(workspace.path()).args(["build", ".", "-d", "site"]));

    let site = workspace.path().join("site");
    assert_eq!(
        read(&site.join("icon.png")),
        "the author's own icon\n",
        "the favicon is copied to the site root under its own name"
    );
    for page in ["index.html", "a.html"] {
        assert!(
            read(&site.join(page)).contains("<link rel=\"icon\" href=\"icon.png\">"),
            "{page} must link the copied favicon"
        );
    }
}

/// `D-12`: a custom template whose path leaves the directory the configuration names it in.
///
/// A template is read and then evaluated by `minijinja`, so an out-of-tree path is refused before
/// anything is read, in `D-12`'s wording, with exit 1 and no site dir written (`DR-23`, AAP 0.4.7).
#[test]
fn build_template_outside_root_is_refused() {
    let root = TempDir::new().expect("a temporary directory");
    let workspace = root.path().join("workspace");
    copy_tree(&fixture_dir(), &workspace);
    let escaped = root.path().join("escaped.j2");
    write(&escaped, "<title>{{ title }}</title>");
    write(
        &workspace.join("mkslides.yml"),
        "slides:\n  template: ../escaped.j2\n",
    );

    in_workspace(&workspace)
        .args(["build", ".", "-d", "site"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(
            predicate::str::contains("error: template '")
                .and(predicate::str::contains("line 1: "))
                .and(predicate::str::contains(
                    "resolves outside .; a template must stay inside the directory its path is \
                     relative to",
                )),
        );

    let site = workspace.join("site");
    assert!(
        !site.exists(),
        "a refused template must leave {} unwritten",
        shown(&site)
    );
    assert_eq!(
        read(&escaped),
        "<title>{{ title }}</title>",
        "{} must be left exactly as it was",
        shown(&escaped)
    );
}

/// `D-12`: a template that does not parse, and one that reads an undefined variable.
///
/// Both cases name the template and the line inside it. The config file is given with `-f` so the
/// template path in the message is the one built from this temp directory, whatever the platform.
#[test]
fn build_template_error_reports_template_and_line() {
    let workspace = fixture_copy();
    let config = workspace.path().join("mkslides.yml");

    let broken = workspace.path().join("broken.j2");
    write(
        &broken,
        r#"<!DOCTYPE html>
<html>
<head><title>{% if %}</title></head>
<body></body>
</html>
"#,
    );
    write(
        &config,
        r#"slides:
  template: broken.j2
"#,
    );
    in_workspace(workspace.path())
        .arg("build")
        .arg(workspace.path())
        .args(["-f"])
        .arg(&config)
        .args(["-d", "site"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(format!(
            "error: template '{}' line 3: ",
            shown(&broken)
        )));

    let undefined = workspace.path().join("undefined.j2");
    write(
        &undefined,
        r#"<html>
<title>{{ nope }}</title>
</html>
"#,
    );
    write(
        &config,
        r#"slides:
  template: undefined.j2
"#,
    );
    in_workspace(workspace.path())
        .arg("build")
        .arg(workspace.path())
        .args(["-f"])
        .arg(&config)
        .args(["-d", "site"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(format!(
            "error: template '{}' line 2: ",
            shown(&undefined)
        )));
}

/// `D-13`: a site dir that cannot be created is reported as such.
///
/// Both triggers are structural, never permission bits: a regular file standing where the site dir
/// would go, and a regular file standing where one of its parents would go. A container running as
/// root would grant a `chmod`-denied write anyway, so a permission-based case would flap.
#[test]
fn build_site_dir_unwritable_exits_1() {
    let workspace = fixture_copy();
    write(&workspace.path().join("blocker"), "not a directory");

    in_workspace(workspace.path())
        .args(["build", ".", "-d", "blocker"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(
            "error: site dir not writable: blocker",
        ));

    in_workspace(workspace.path())
        .args(["build", ".", "-d", "blocker/child"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(
            "error: site dir not writable: blocker/child",
        ));
}

/// `D-16`: without a Webview runtime, `serve` names the failure and what to install.
///
/// The row is reached through the preview's own debug-build hook, which makes it assertable on a
/// machine that has a runtime and needs no display. `build` is unaffected by the switch, which is
/// why this is the only case that sets it. `D-16` is the one diagnostic covering two lines, and
/// AAP 0.4.7 gives the second — the platform guidance sentence — no label of its own, so the shape
/// is pinned here too, at the binary boundary.
///
/// The hook's own detail, `NO_WEBVIEW_HOOK_DETAIL`, is what tells the hook apart from a genuine
/// runtime failure: on a display-less host, and in any build the hook is not compiled into,
/// `serve` exits 1 with the same `error: no WebView runtime: ` prefix, the same guidance line and
/// the same two-line shape, so a case asserting only those would still pass with the hook removed
/// or bypassed. A display-less host is what this suite runs on in CI, so asserting the marker is
/// what makes the case discriminating there; the header note above is why the row needs a hook to
/// be reachable at all.
#[test]
fn serve_no_webview_runtime_exits_1() {
    let workspace = fixture_copy();
    in_workspace(workspace.path())
        .arg("serve")
        .env("MKSLIDES_NO_WEBVIEW", "1")
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::starts_with("error: no WebView runtime: "))
        .stderr(predicate::str::contains(NO_WEBVIEW_HOOK_DETAIL))
        .stderr(predicate::str::contains(WEBVIEW_GUIDANCE))
        .stderr(predicate::function(|stderr: &str| {
            let mut lines = stderr.lines();
            let first = lines.next();
            let second = lines.next();
            first.is_some_and(|line| {
                line.starts_with("error: no WebView runtime: ")
                    && line.contains(NO_WEBVIEW_HOOK_DETAIL)
            }) && second == Some(WEBVIEW_GUIDANCE)
                && lines.next().is_none()
        }));
}

// ---------------------------------------------------------------------------------------------
// `serve`'s `-s/--strict` and its short alias, driven at the binary boundary as `SC-5` requires.
// The one `serve` row a display-free host cannot reach is `D-17`'s strict exemption (AAP 0.4.8),
// which `tests/webview_smoke.rs` asserts where a window and a real `serve` process exist.
// ---------------------------------------------------------------------------------------------

/// `serve --strict` escalates `D-5` and stops before any part of the preview begins.
///
/// Both spellings of the switch are run, because `AAP` 0.4.1 gives `--strict` the short alias `-s`
/// and `SC-5` requires every option to be covered by a run of the compiled binary. The escalation
/// happens in the command-line stage, before the preview creates its temporary site directory: that
/// directory would land in the child's own `std::env::temp_dir()`, which this case hands it as a
/// namespace nothing else writes into, so an empty namespace afterwards is the proof that neither
/// the `TempDir` nor the window was reached. `AAP` 0.4.2 is asserted with it: empty `stdout`, one
/// `error:` line, exit `1`.
#[test]
fn serve_strict_escalates_an_unknown_config_key_and_starts_no_window() {
    for flag in ["--strict", "-s"] {
        let workspace = fixture_copy();
        write(
            &workspace.path().join("mkslides.yml"),
            "index:\n  title: Reference\nbogus: 1\n",
        );
        let namespace = TempDir::new().expect("a temporary directory only this run can write into");

        in_workspace(workspace.path())
            .args(["serve", ".", flag])
            .env("TMPDIR", namespace.path())
            .env("TEMP", namespace.path())
            .env("TMP", namespace.path())
            .assert()
            .code(1)
            .stdout(predicate::str::is_empty())
            .stderr(predicate::eq(
                "error: unknown config key 'bogus' in mkslides.yml\n",
            ));

        let entries: Vec<String> = fs::read_dir(namespace.path())
            .expect("read the namespace the preview's temp dir would go in")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            entries.is_empty(),
            "`serve {flag}` must stop before the preview creates its site dir, but the child's temp \
             namespace holds {entries:?}"
        );
    }
}

/// Without the switch the same key stays a warning and the run reaches the preview's first check.
///
/// This is the discriminating contrast for the case above: one config file and one binary, with the
/// switch the only difference, so the `error:` prefix there is `--strict`'s doing (`AAP` 0.4.7)
/// rather than the row's own. `MKSLIDES_NO_WEBVIEW` is set so the run ends on a machine that does
/// have a display as well; only the `error: no WebView runtime: ` prefix is pinned, never the detail
/// that follows it, which is the platform's and changes with it.
#[test]
fn serve_without_strict_reports_the_config_warning_and_reaches_the_webview_probe() {
    let workspace = fixture_copy();
    write(
        &workspace.path().join("mkslides.yml"),
        "index:\n  title: Reference\nbogus: 1\n",
    );

    in_workspace(workspace.path())
        .arg("serve")
        .env("MKSLIDES_NO_WEBVIEW", "1")
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::starts_with(
            "warning: unknown config key 'bogus' in mkslides.yml\n",
        ))
        .stderr(predicate::str::contains("error: no WebView runtime: "))
        .stderr(predicate::str::contains(WEBVIEW_GUIDANCE))
        .stderr(predicate::str::contains("error: unknown config key").not());
}

/// `build`'s short alias escalates `D-6` exactly as the long spelling does.
///
/// `AAP` 0.4.1 lists `-s, --strict` for both sub-commands, and `SC-5` requires every option to be
/// covered by a run of the compiled binary, so both spellings are run here. The build plans every
/// page in memory and commits only once the plan succeeds (`AAP` 0.9.1), so a run that stops at the
/// first warning leaves no page of that deck in the site dir.
#[test]
fn build_short_alias_escalates_a_front_matter_warning() {
    for flag in ["--strict", "-s"] {
        let workspace = fixture_copy();
        let deck = workspace.path().join("b.md");
        write(&deck, "---\ntheme: dracula\nnonsense: 1\n---\n\n# Deck B\n");

        in_workspace(workspace.path())
            .arg("build")
            .arg(workspace.path())
            .args(["-d", "site", flag])
            .assert()
            .code(1)
            .stdout(predicate::str::is_empty())
            .stderr(predicate::eq(format!(
                "error: unknown front matter key 'nonsense' in {}\n",
                shown(&deck)
            )));

        let page = workspace.path().join("site").join("b.html");
        assert!(
            !page.exists(),
            "a build that stops at its first warning must write no page, but {} exists",
            shown(&page)
        );
    }
}
