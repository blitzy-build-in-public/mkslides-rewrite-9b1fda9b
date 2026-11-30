#!/bin/sh
#
# The SC-7 / FR-14 parity harness.
#
# Builds the upstream Python `mkslides` reference implementation from the committed
# reference fixture, so tests/parity.rs can compare this product's build of
# tests/fixtures/reference/ against it. This script is the only code in the repository
# that knows the Python tool's schema: it moves a deck's flat front matter (title,
# theme, highlight_theme, separator, separator_vertical, separator_notes) under
# upstream's `slides:` block and leaves `revealjs` at the top level, because upstream
# accepts only `slides`, `revealjs` and `plugins` there. A key the translator does not
# know is a hard failure naming the key and its line, never a silent drop.
#
# It also re-checks the upstream column of COMPATIBILITY.md's deviation register against
# the release it has just installed, so a pinned upstream that renamed a constant, moved
# a default or changed a template fails the parity run instead of leaving the register
# silently stale. A row that no read of that release can settle is declared rather than
# pretended to be settled, and every other row is settled in the stage.
#
# It installs nothing globally and leaves nothing behind outside target/parity/: pip's
# download cache is disabled for both pip calls, and the single temporary directory the
# default-PATH check creates is removed before that check returns. The pinned release is
# installed from a wheel whose sha256 tests/parity/UPSTREAM_SHA256 records, because
# tests/parity/UPSTREAM_VERSION is a file a pull request can edit: on its own an edited
# version would choose which code CI runs, while a wheel the record does not match fails
# the run instead. Under target/parity/ it holds the venv, the translated input, the
# upstream build, and the lock directory (`target/parity/lock`) that makes a second
# simultaneous run fail instead of removing the first run's trees. Stdout stays empty, and
# nothing is ever skipped: a missing or too-old interpreter, a failed download, digest
# check or install, and a failed upstream build are all exit 1 with a diagnostic on stderr.
#
# Requirements: none of the three is optional, and a run that lacks one is exit 1 rather
# than a skip.
#   - a POSIX `sh` and the POSIX utilities this script drives; dash is /bin/sh here, and
#     the script is kept clean under `dash -n`;
#   - CPython 3.13 or newer — upstream 2.0.24's `requires-python` — taken from
#     PARITY_PYTHON, or `python3` from PATH when that variable is unset;
#   - network access: the pinned release is downloaded, checked against the digest
#     recorded for it and installed from that wheel, and its dependencies come from PyPI.
#
# Usage: tests/parity/generate_upstream.sh      (no arguments; any are ignored)
#
# Environment: PARITY_PYTHON, the interpreter used to create target/parity/venv.
# It is the only variable this script reads.

set -eu

# Every failure leaves through here, so that a command which dies for a reason the
# shell cannot describe still produces one actionable line. `set -e` alone would abort
# a failed `pip` with no diagnostic at all.
fail() { printf 'generate_upstream.sh: error: %s\n' "$*" >&2; exit 1; }

is_number() {
    case "$1" in
        '' | *[!0-9]*) return 1 ;;
        *) return 0 ;;
    esac
}

# $1 is a "major.minor" pair as printed by sys.version_info below; succeeds when it
# names CPython 3.13 or newer, which is what the pinned upstream release declares.
at_least_3_13() {
    mm_major=${1%%.*}
    mm_minor=${1#*.}
    is_number "$mm_major" && is_number "$mm_minor" || return 1
    [ "$mm_major" -gt 3 ] && return 0
    [ "$mm_major" -eq 3 ] && [ "$mm_minor" -ge 13 ] && return 0
    return 1
}

# The paths are derived from the script's own location rather than from the current
# directory: tests/parity.rs runs this script from the repository root and may invoke
# it as `sh <path>` or directly as `<path>`, and both forms must work from any cwd.
SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd) ||
    fail "cannot resolve the directory holding the script ('$0')"
REPO_ROOT=$(CDPATH= cd -- "$SCRIPT_DIR/../.." && pwd) ||
    fail "cannot resolve the repository root from '$SCRIPT_DIR'"

PARITY_DIR="$REPO_ROOT/target/parity"
VENV="$PARITY_DIR/venv"
ARTIFACT_DIR="$PARITY_DIR/artifact"
INPUT_DIR="$PARITY_DIR/input"
UPSTREAM_OUT="$PARITY_DIR/upstream"
FIXTURE="$REPO_ROOT/tests/fixtures/reference"
VERSION_FILE="$SCRIPT_DIR/UPSTREAM_VERSION"
HASH_FILE="$SCRIPT_DIR/UPSTREAM_SHA256"

# Every removal goes through this guard, so a mistake in the path arithmetic above can
# never delete anything outside target/parity/.
guard_removal_target() {
    [ -n "$REPO_ROOT" ] ||
        fail "the repository root resolved to an empty path; refusing to remove anything"
    case "$PARITY_DIR" in
        "$REPO_ROOT"/target/parity) : ;;
        *) fail "internal error: refusing to remove '$PARITY_DIR', which is not <repo>/target/parity" ;;
    esac
}

# --- Interpreter gate ------------------------------------------------------------
#
# PARITY_PYTHON exists so CI can hand over the 3.13 that actions/setup-python
# provisioned, since ubuntu-22.04's own python3 is older. No interpreter is installed,
# downloaded or searched for here: an unusable one is a failure, never a skip.

PY=${PARITY_PYTHON:-python3}

command -v "$PY" >/dev/null 2>&1 ||
    fail "parity requires CPython 3.13 or newer; found no interpreter at '$PY'"

PY_MM=$("$PY" -c 'import sys; print("%d.%d" % sys.version_info[:2])') ||
    fail "could not determine the version of the interpreter at '$PY'"

at_least_3_13 "$PY_MM" || {
    PY_FULL=$("$PY" -c 'import sys; print(sys.version.split()[0])') || PY_FULL=$PY_MM
    fail "parity requires CPython 3.13 or newer; found $PY_FULL"
}

printf 'generate_upstream.sh: using %s (CPython %s)\n' "$PY" "$PY_MM" >&2

# --- Run lock --------------------------------------------------------------------
#
# One run at a time. A second run would remove target/parity/input and
# target/parity/upstream from under the first one mid-build, after which the first run
# would compare a site it no longer owns. The lock is a directory rather than a file
# because `mkdir` is the one create-if-absent primitive POSIX gives a shell: `flock` is
# not POSIX and is absent on macOS. It is taken before the first removal below, and the
# traps release it however the run ends.

mkdir -p "$PARITY_DIR" || fail "could not create $PARITY_DIR"

LOCK_DIR="$PARITY_DIR/lock"
LOCK_HELD=0

release_lock() {
    [ "${LOCK_HELD:-0}" -eq 1 ] || return 0
    LOCK_HELD=0
    rmdir "$LOCK_DIR" 2>/dev/null ||
        printf 'generate_upstream.sh: note: could not remove the run lock %s\n' "$LOCK_DIR" >&2
}

trap release_lock EXIT
trap 'release_lock; exit 1' HUP INT TERM

mkdir "$LOCK_DIR" 2>/dev/null || fail "another parity run holds the lock at $LOCK_DIR. Two runs would \
remove each other's target/parity/input and target/parity/upstream trees; wait for the other run to \
finish, or remove $LOCK_DIR if no run is active."
LOCK_HELD=1

# --- target/parity/venv ----------------------------------------------------------

venv_is_current() {
    [ -x "$VENV/bin/python" ] || return 1
    venv_mm=$("$VENV/bin/python" -c 'import sys; print("%d.%d" % sys.version_info[:2])' 2>/dev/null) ||
        return 1
    at_least_3_13 "$venv_mm"
}

if [ -d "$VENV" ] && ! venv_is_current; then
    printf 'generate_upstream.sh: note: recreating %s, it has no usable CPython 3.13 interpreter\n' \
        "target/parity/venv" >&2
    guard_removal_target
    rm -rf "$VENV" || fail "could not remove the unusable virtualenv at $VENV"
fi

if [ ! -d "$VENV" ]; then
    "$PY" -m venv "$VENV" ||
        fail "could not create the virtualenv at target/parity/venv with the interpreter at '$PY'"
fi

# The venv is never activated: both binaries are called by absolute path, so a missing
# console script shows up as a missing file rather than as a different program on PATH.

# --- Install the pinned upstream -------------------------------------------------
#
# The pin lives in tests/parity/UPSTREAM_VERSION so the version has one source of
# truth; it is never written into this script. Network access is needed here only. The
# release is downloaded into target/parity/artifact and installed from that file rather
# than by name, so the bytes the recorded digest verifies are the bytes that reach the
# venv; that directory is removed once the install succeeds, and left in place — named in
# the diagnostic — when the download, the digest check or the install fails.

[ -r "$VERSION_FILE" ] || fail "cannot read $VERSION_FILE"
[ -r "$HASH_FILE" ] || fail "cannot read $HASH_FILE"

# awk takes the first field of the first non-blank line and drops the CR a CRLF
# checkout would leave behind, so trailing spaces, blank lines or a stray \r in the pin
# file cannot leak into the pip requirement.
UPSTREAM_VERSION=$(awk '{ sub(/\r$/, ""); if (NF) { print $1; exit } }' "$VERSION_FILE") ||
    fail "could not read the pinned upstream version from $VERSION_FILE"

[ -n "$UPSTREAM_VERSION" ] || fail "tests/parity/UPSTREAM_VERSION is empty"

case "$UPSTREAM_VERSION" in
    *[!0-9A-Za-z.+-]*)
        fail "tests/parity/UPSTREAM_VERSION holds an unexpected value: '$UPSTREAM_VERSION'"
        ;;
esac

guard_removal_target
rm -rf "$ARTIFACT_DIR" || fail "could not remove $ARTIFACT_DIR"
mkdir -p "$ARTIFACT_DIR" || fail "could not create $ARTIFACT_DIR"

# pip's output is captured into a variable rather than a log file, and its download cache
# is disabled, so nothing lands in pip's own cache directory outside target/parity/; a
# failure still quotes the tail of what pip said, which is what makes a version or network
# problem actionable. `--no-deps` keeps the directory to the one wheel this record pins,
# because the dependencies are resolved by the install below from the local wheel exactly
# as they were when the release was installed by name.
PIP_OUTPUT=""
if ! PIP_OUTPUT=$(PIP_DISABLE_PIP_VERSION_CHECK=1 "$VENV/bin/python" -m pip download \
    --disable-pip-version-check --no-cache-dir --no-input --quiet --no-deps \
    --dest "$ARTIFACT_DIR" "mkslides==$UPSTREAM_VERSION" 2>&1); then
    if [ -n "$PIP_OUTPUT" ]; then
        printf 'generate_upstream.sh: note: pip output follows\n' >&2
        printf '%s\n' "$PIP_OUTPUT" | tail -n 40 >&2
    fi
    fail "pip download of mkslides==$UPSTREAM_VERSION into $ARTIFACT_DIR failed; the directory is left in place to inspect"
fi

# One wheel, and a real file: `--no-deps` makes the first true for a release that ships a
# wheel, and a glob that matches nothing stays literal in the shell, so the `-f` test is
# what turns a release that ships only an sdist into a diagnostic here instead of a
# surprise later.
set -- "$ARTIFACT_DIR"/*.whl
[ "$#" -eq 1 ] ||
    fail "expected exactly one .whl in $ARTIFACT_DIR after downloading mkslides==$UPSTREAM_VERSION, found $#; the directory is kept for inspection"
ARTIFACT=$1
[ -f "$ARTIFACT" ] ||
    fail "$ARTIFACT_DIR holds no .whl for mkslides==$UPSTREAM_VERSION, and tests/parity/UPSTREAM_SHA256 records the wheel pip installs; the directory is kept for inspection"

# The digest is checked by the venv interpreter rather than by `sha256sum` or `shasum`:
# neither exists on every host this script supports, and CPython 3.13 is a requirement
# here anyway. The check prints one line of its own only when it refuses the file.
if ! DIGEST_DETAIL=$("$VENV/bin/python" - "$HASH_FILE" "$ARTIFACT" 2>&1 <<'PY'
"""Refuse an upstream wheel whose sha256 is not the one recorded for it.

The record is `tests/parity/UPSTREAM_SHA256` in `sha256sum` form — a digest, a run of
whitespace and a file name per row, with blank lines and `#` comments ignored — and this
check is what keeps the verified wheel the only file the run can install.

Every failure writes one line to stderr, without a terminating newline because the script
reprints it through its own `fail`, and exits 1: a record with no row for this file, a
row whose digest is not this file's, and a record or artifact that cannot be read or
parsed are all refusals, never a silent pass.
"""

import hashlib
import pathlib
import string
import sys

RECORD_NAME = "tests/parity/UPSTREAM_SHA256"


def refuse(detail):
    """Write the one-line reason the artifact cannot be installed, and stop the script."""
    sys.stderr.write(detail)
    raise SystemExit(1)


def recorded_digests(record):
    """Map each file name `record` states to its lowercase sha256."""
    digests = {}
    for number, line in enumerate(record.splitlines(), start=1):
        fields = line.split(None, 1)
        if not fields or fields[0].startswith("#"):
            continue
        if len(fields) != 2:
            refuse(
                "%s line %d is neither a '#' comment nor a '<sha256> <file name>' row"
                % (RECORD_NAME, number)
            )
        digest, name = fields[0].lower(), fields[1].strip()
        if len(digest) != 64 or any(char not in string.hexdigits for char in digest):
            refuse(
                "%s line %d records '%s' as the digest of %s, and that is not a sha256"
                % (RECORD_NAME, number, fields[0], name)
            )
        if name in digests:
            refuse(
                "%s records two digests for %s, so there is no telling which one is the "
                "pinned wheel" % (RECORD_NAME, name)
            )
        digests[name] = digest
    return digests


def main(argv):
    if len(argv) != 3:
        refuse("the digest check expects the record and the downloaded artifact as its two arguments")
    record_path = pathlib.Path(argv[1])
    artifact = pathlib.Path(argv[2])
    try:
        record = record_path.read_text(encoding="utf-8")
    except OSError as exc:
        refuse("cannot read the sha256 record %s: %s" % (record_path, exc))
    digests = recorded_digests(record)
    try:
        with artifact.open("rb") as handle:
            actual = hashlib.file_digest(handle, "sha256").hexdigest()
    except OSError as exc:
        refuse("cannot read the downloaded artifact %s: %s" % (artifact, exc))
    name = artifact.name
    if name not in digests:
        refuse(
            "%s records no sha256 for %s, so the release cannot be verified and is not "
            "installed. A new upstream release needs its wheel's digest recorded there in "
            "the same change that moves tests/parity/UPSTREAM_VERSION." % (RECORD_NAME, name)
        )
    if digests[name] != actual:
        refuse(
            "the downloaded %s has sha256 %s, but %s records %s, so the artifact does not "
            "match the pinned digest and the install is refused."
            % (name, actual, RECORD_NAME, digests[name])
        )


main(sys.argv)
PY
); then
    fail "$DIGEST_DETAIL The downloaded file is left at $ARTIFACT_DIR to inspect."
fi

printf 'generate_upstream.sh: verified sha256 of %s against tests/parity/UPSTREAM_SHA256\n' \
    "${ARTIFACT##*/}" >&2

# The verified file is what gets installed; only a wheel whose digest the record above
# matched can reach the venv.
PIP_OUTPUT=""
if ! PIP_OUTPUT=$(PIP_DISABLE_PIP_VERSION_CHECK=1 "$VENV/bin/python" -m pip install \
    --disable-pip-version-check --no-cache-dir --no-input --quiet \
    "$ARTIFACT" 2>&1); then
    if [ -n "$PIP_OUTPUT" ]; then
        printf 'generate_upstream.sh: note: pip output follows\n' >&2
        printf '%s\n' "$PIP_OUTPUT" | tail -n 40 >&2
    fi
    fail "pip install of the verified ${ARTIFACT##*/} failed; the artifact is left at $ARTIFACT_DIR to inspect"
fi

# The artifact directory exists only while it is needed, so a successful run still leaves
# target/parity/ holding nothing but the venv, the input, the upstream build and the lock.
guard_removal_target
rm -rf "$ARTIFACT_DIR" || fail "could not remove $ARTIFACT_DIR after installing ${ARTIFACT##*/}"

[ -x "$VENV/bin/mkslides" ] ||
    fail "the virtualenv has no mkslides entry point after installing $UPSTREAM_VERSION"

"$VENV/bin/mkslides" --version >&2 ||
    fail "the mkslides $UPSTREAM_VERSION entry point failed to report its version"

# --- Deviation register claims ---------------------------------------------------
#
# Each check here reads one register row's claim back out of the release just installed
# and prints one line on stderr naming that row; a contradiction names the row, quotes the
# value the register records and the value the installed package gives, and exits 1. The
# stage writes nothing to disk and nothing to stdout, so target/parity/ still holds only
# venv, input, upstream and the run lock.
#
# A row no read of the installed release settles is declared here rather than claimed:
# UNREADABLE_ROWS is the single list of them, each with the check that settles it
# elsewhere. The last check reads COMPATIBILITY.md's row list back, so a row that is
# neither settled above nor declared unreadable — a new row landing without its check
# included — fails the run naming that row.

"$VENV/bin/python" - "$UPSTREAM_VERSION" "$REPO_ROOT" <<'PY' || fail "the deviation register claims do not hold for mkslides $UPSTREAM_VERSION"
"""Re-read COMPATIBILITY.md's deviation register out of the installed upstream release.

`COMPATIBILITY.md` records what upstream `mkslides` 2.0.24 does; this stage reads the
same facts back out of the release the harness has just installed, so a pinned release
that renamed a constant, moved a default or changed its templates fails the parity run
instead of leaving the register's upstream column silently stale. Every check prints
one line on stderr naming its register row; a contradiction quotes the row, the value
the register records and the value the installed package gives, and leaves the
maintainer to decide whether the row or the check that reads it is wrong. The last check
compares the rows settled above with COMPATIBILITY.md's own row list. Nothing is written
to disk and stdout stays empty.
"""

import ast
import dataclasses
import importlib.resources as resources
import inspect
import jinja2
import json
import os
import re
import sys
import tempfile
from pathlib import Path

from click.testing import CliRunner
from omegaconf import OmegaConf

import mkslides.__main__ as upstream_main
import mkslides.config as upstream_config
import mkslides.constants as upstream_constants
import mkslides.markupgenerator as upstream_markupgenerator
import mkslides.serve as upstream_serve

PLUGIN_NAMES = ("highlight", "markdown", "math", "notes", "search", "zoom")

INDEX_TEMPLATE_VARIABLES = (
    "favicon",
    "theme",
    "title",
    "navtree",
    "build_datetime",
    "enable_footer",
)

DECK_TEMPLATE_VARIABLES = (
    "favicon",
    "theme",
    "highlight_theme",
    "title",
    "revealjs_path",
    "markdown_data_options",
    "markdown",
    "revealjs_config",
    "plugins",
)

INDEX_LINK_SUFFIXES = (
    "?showNotes=true",
    "?print-pdf",
    "?print-pdf&showNotes=separate-page",
)

# DR-25's own subject: a `<link>` element, the attribute that makes it a stylesheet
# element, the href it points at, and the theme variable the deck template interpolates
# into it. The element is matched rather than one literal attribute string, so a template
# that reorders `rel` and `href`, re-spaces them or prefixes the theme's own path still
# settles the row, and the variable is matched as an expression rather than as one literal
# spelling, so a template that filters it (`{{ theme|e }}`) still settles it, exactly as
# MARKDOWN_VARIABLE below settles A3 for a filtered `markdown`. The `\b` keeps the
# highlight stylesheet's `{{ highlight_theme }}` from being read as the theme's own link.
LINK_ELEMENT = re.compile(r"<link\b[^>]*>", re.IGNORECASE)
LINK_REL = re.compile(r"""rel\s*=\s*["']([^"']*)["']""", re.IGNORECASE)
LINK_HREF = re.compile(r"""href\s*=\s*["']([^"']*)["']""", re.IGNORECASE)
THEME_VARIABLE = re.compile(r"\{\{\s*theme\b[^}]*\}\}")

# A3's subject: the `markdown` variable inside a Jinja expression. The expression is
# matched rather than one literal spelling, so a template that filters the value
# (`{{ markdown|e }}`) still settles the row.
MARKDOWN_VARIABLE = re.compile(r"\{\{\s*markdown\b[^}]*\}\}")

# A row of COMPATIBILITY.md's deviation register, `| DR-<n> | ...`, which the coverage
# check parses so the register's row list is read from the document rather than repeated.
REGISTER_ROW = re.compile(r"^\|\s*(DR-[0-9]+)\s*\|", re.MULTILINE)

# DR-4's subject: a `<script>` element and the `src` it carries. The element is matched
# rather than one literal path string, because the row records the paths upstream links
# and not the spelling it links them with.
SCRIPT_ELEMENT = re.compile(r"<script\b[^>]*>", re.IGNORECASE)
SCRIPT_SRC = re.compile(r"""src\s*=\s*["']([^"']*)["']""", re.IGNORECASE)

# DR-14 and DR-15 read a packaged Jinja template. A construct is an expression or a
# statement, and a `{# ... #}` comment is stripped first because it names no variable.
JINJA_CONSTRUCT = re.compile(r"\{\{.*?\}\}|\{%.*?%\}", re.DOTALL)
JINJA_COMMENT = re.compile(r"\{#.*?#\}", re.DOTALL)

# DR-23's subject: an asset-copy destination under the output directory, built from the
# source root. The receiver of `relative_to` is matched rather than spelled, because the
# row records where the copy lands, not the loop variable upstream reaches it through.
ASSET_DESTINATION = re.compile(
    r"^self\.output_directory_path / [A-Za-z_][A-Za-z0-9_]*"
    r"\.relative_to\(self\.md_root_path\)$"
)

# DR-29's subject: an `@import` rule and the location it names. The target is captured
# whether the rule writes it quoted, through `url()` or bare, and the capture stops at the
# quote, parenthesis, whitespace or semicolon that ends it, so a trailing media query is
# not read as part of the target.
IMPORT_RULE = re.compile(
    r"@import\s+(?:url\(\s*)?[\"']?(?P<target>[^\"')\s;]+)", re.IGNORECASE
)

# What makes an `@import` target a network location: a scheme, or the protocol-relative
# form a browser resolves against the page's own scheme. A local target such as
# `./fonts/league-gothic/league-gothic.css` is neither, which is what tells DR-29's eleven
# remote rules apart from a local import a stylesheet also carries.
NETWORK_TARGET_PREFIXES = ("http://", "https://", "//")

# DR-29's upstream column: how many theme stylesheets the installed release ships, which
# of them carry a remote `@import`, how many such rules the whole theme directory holds,
# and the one host every target names.
THEME_STYLESHEETS = 14
REMOTE_IMPORT_THEMES = (
    "beige",
    "blood",
    "league",
    "moon",
    "night",
    "simple",
    "sky",
    "solarized",
)
REMOTE_IMPORT_RULES = 11
REMOTE_IMPORT_HOST = "fonts.googleapis.com"

# DR-30's subject: the document's `<html>` start tag and the language attribute that would
# make it declare one. The two packaged page templates are both read, because the row
# records that neither declares a language. The start tag is matched as an element rather
# than one literal spelling, so a template that re-spaces it or carries another attribute
# still settles the row, and the attribute is matched as a whole name, so an author's
# `data-lang` is not read as a declaration the row says upstream does not make.
PAGE_TEMPLATES = ("slideshow.html.jinja", "index.html.jinja")
HTML_START_TAG = re.compile(r"<html\b[^>]*>", re.IGNORECASE)
LANGUAGE_ATTRIBUTE = re.compile(r"(?<![A-Za-z0-9_-])lang(?![A-Za-z0-9_-])", re.IGNORECASE)

UPSTREAM_ONLY_KEYS = (
    ("index", upstream_config.Index, ("favicon", "theme", "nav", "enable_footer")),
    ("slides", upstream_config.Slides, ("charset", "preprocess_script", "title")),
)

# Every register row a check below has settled, collected from the row label each check
# hands to `confirm`, together with the rows no read of the installed package can settle.
# `check_register_coverage` compares both against COMPATIBILITY.md's own row list, so a
# row added to the register without its check fails the run instead of drifting.
SETTLED_ROWS = set()

UNREADABLE_ROWS = {
    "DR-20": "the pin this project holds for its own MSRV, checked by "
    "`cargo +1.85.0 build --locked`",
    "DR-24": "what upstream's own build does with two producers of one site-relative "
    "path, checked from this side by the collision cases in src/builder/mod.rs and "
    "tests/builder.rs",
}


def contradict(row, recorded, installed):
    """Report the register row the installed release contradicts, and stop the harness."""
    sys.stderr.write(
        "generate_upstream.sh: error: register check %s contradicts COMPATIBILITY.md: "
        "the register records %s; the installed mkslides %s gives %s. "
        "The installed release no longer matches that row, so decide whether the row's "
        "upstream column or the check that reads it is the one to change.\n"
        % (row, recorded, upstream_constants.VERSION, installed)
    )
    raise SystemExit(1)


def confirm(row, recorded):
    """Report the one register row this check settled, and record it as settled."""
    SETTLED_ROWS.update(re.findall(r"DR-[0-9]+", row))
    sys.stderr.write("generate_upstream.sh: register check %s holds: %s\n" % (row, recorded))


def same(row, recorded, expected, actual):
    """Fail the row unless the installed release gives `expected`."""
    if actual != expected:
        contradict(row, recorded, repr(actual))


def packaged_text(*parts):
    """Read a file the installed package ships, as UTF-8 text."""
    return resources.files("mkslides").joinpath(*parts).read_text(encoding="utf-8")


def css_stems(*parts):
    """Return the sorted stems of the `.css` files in a directory the package ships."""
    directory = resources.files("mkslides").joinpath(*parts)
    return sorted(
        Path(entry.name).stem
        for entry in directory.iterdir()
        if entry.name.endswith(".css")
    )


def theme_stylesheets():
    """Return the theme stylesheets the package ships as `{stem: text}`.

    The reveal.js theme directory is where upstream keeps the stylesheets a deck's theme
    names, so every `.css` entry under it is one of them, whatever the entry order is.
    """
    directory = resources.files("mkslides").joinpath(
        "assets", "reveal.js", "dist", "theme"
    )
    return {
        Path(entry.name).stem: entry.read_text(encoding="utf-8")
        for entry in directory.iterdir()
        if entry.name.endswith(".css")
    }


def remote_import_targets(stylesheet):
    """Return the targets of `stylesheet`'s `@import` rules that are network locations."""
    return [
        match.group("target")
        for match in IMPORT_RULE.finditer(stylesheet)
        if match.group("target").startswith(NETWORK_TARGET_PREFIXES)
    ]


def import_host(target):
    """Return the host an `@import` target names, without its scheme or protocol slashes."""
    return target.split("//", 1)[-1].split("/", 1)[0]


def collapsed(source):
    """Return `source` with every run of whitespace reduced to one space.

    A check that reads a statement out of a module's source and one that reads a start tag
    out of a template are its callers: collapsing the whitespace lets either match a value
    across the line breaks a formatter or a template's author inserts.
    """
    return " ".join(source.split())


def stylesheet_hrefs(template):
    """Return the `href` of every `<link rel="stylesheet">` in `template`, in document order."""
    hrefs = []
    for element in LINK_ELEMENT.finditer(template):
        rel = LINK_REL.search(element.group(0))
        if rel is None or "stylesheet" not in rel.group(1).lower().split():
            continue
        href = LINK_HREF.search(element.group(0))
        if href is not None:
            hrefs.append(href.group(1).strip())
    return hrefs


def expression(source):
    """Return `source` in the canonical form `ast.unparse` gives the same expression.

    Comparing two parsed forms rather than two spellings keeps a check free of quoting and
    spacing: `"index.html"` and `'index.html'` are one value, and `ast.unparse` writes both
    the way it writes any other string constant.
    """
    return ast.unparse(ast.parse(source, mode="eval").body)


def assigned_values(module_source):
    """Return every `(target, value)` pair an assignment in `module_source` states.

    The source is parsed rather than searched, because a register row records what an
    assignment does and not how it is spelled: a reflowed, re-spaced or otherwise
    reformatted assignment has to settle the row exactly as a one-line one does.
    """
    pairs = []
    for node in ast.walk(ast.parse(module_source)):
        if isinstance(node, ast.Assign):
            targets, value = node.targets, node.value
        elif isinstance(node, ast.AnnAssign) and node.value is not None:
            targets, value = [node.target], node.value
        else:
            continue
        for target in targets:
            pairs.append((ast.unparse(target), ast.unparse(value)))
    return pairs


def script_sources(template):
    """Return the `src` of every `<script>` element in `template`, in document order."""
    sources = []
    for element in SCRIPT_ELEMENT.finditer(template):
        src = SCRIPT_SRC.search(element.group(0))
        if src is not None:
            sources.append(src.group(1).strip())
    return sources


def plugin_script(source, name):
    """Return True when a script's `src` names `dist/plugin/` and the plugin `name`.

    DR-4 records the paths upstream ships and links, not the spelling it links them with:
    a template that builds the name from a loop variable (`dist/plugin/{{ name }}.js`)
    links the same asset, and the `.js` suffix is not required because the `.mjs` module
    build is the same plugin. Only the path segment immediately after `dist/plugin/` can
    name that asset, so a construct there — `{%` or `{{` — is the name itself, and every
    other spelling falls through to the whole-word name match on that same segment. A
    construct later in the `src` names no plugin, which keeps a cache-busting query such
    as `dist/plugin/static.js?v={{ stamp }}` from satisfying the row for all six names.
    """
    marker = "dist/plugin/"
    position = source.find(marker)
    if position < 0:
        return False
    segment = re.split(r"[/?#]", source[position + len(marker):], maxsplit=1)[0]
    if segment.startswith("{{") or segment.startswith("{%"):
        return True
    return (
        re.search(r"(?<![A-Za-z0-9_])%s(?![A-Za-z0-9_])" % re.escape(name), segment)
        is not None
    )


def jinja_named(template, name):
    """Return True when `template` names `name` inside a Jinja expression or statement.

    A bare substring test would pass on `title` inside a `<title>` element and inside a
    `title="..."` attribute of a template that no longer interpolates it, so the check
    would pass on exactly the drift it exists to catch. Requiring a `{{ name` prefix
    would be too strict in the other direction — the pinned 2.0.24 names `plugins`,
    `revealjs_config` and `markdown_data_options` only inside `{% if %}` and `{% for %}`
    statements — so the name is matched as a whole word inside any Jinja construct.
    """
    body = JINJA_COMMENT.sub("", template)
    pattern = re.compile(r"\b%s\b" % re.escape(name))
    return any(pattern.search(construct) for construct in JINJA_CONSTRUCT.findall(body))


def field_names(dataclass_type):
    """Return the dataclass field names of `dataclass_type`, in declaration order."""
    return [field.name for field in dataclasses.fields(dataclass_type)]


def option_declaring(command, declaration):
    """Return the click option of `command` that declares `declaration`, or None."""
    for parameter in command.params:
        if declaration in getattr(parameter, "opts", ()):
            return parameter
    return None


def help_text(row, *args):
    """Return the text of `mkslides <args> --help`, run in process, failing the row otherwise."""
    result = CliRunner().invoke(upstream_main.cli, list(args) + ["--help"])
    if result.exit_code != 0:
        contradict(
            row,
            "the sub-command prints its help and exits 0",
            "exit %d from '%s'" % (result.exit_code, " ".join(("mkslides",) + args)),
        )
    return result.output


def check_default_path():
    """DR-1 / PA-2: the default PATH is `slides/`, then `docs/`, else an error."""
    row = "DR-1 / PA-2"
    recorded = "the default PATH is slides/, then docs/, else an error"
    with tempfile.TemporaryDirectory() as root:
        slides = Path(root) / "slides"
        docs = Path(root) / "docs"
        slides.mkdir()
        docs.mkdir()
        previous = os.getcwd()
        os.chdir(root)
        try:
            # Both sides are resolved, so the row is settled by which directory upstream
            # picks and not by whether it returns it relative or absolute.
            same(
                row,
                recorded,
                slides.resolve(),
                Path(upstream_main.get_input_path(None)).resolve(),
            )
            slides.rmdir()
            same(
                row,
                recorded,
                docs.resolve(),
                Path(upstream_main.get_input_path(None)).resolve(),
            )
            docs.rmdir()
            try:
                upstream_main.get_input_path(None)
            except FileNotFoundError:
                pass
            else:
                contradict(row, recorded, "a path although neither directory exists")
        finally:
            os.chdir(previous)
    if "default to 'slides', or 'docs'" not in help_text(row, "build"):
        contradict(row, recorded, "a build --help that names no such default")
    confirm(row, recorded)


def check_index_title():
    """DR-2: the `index.title` default is `Index`."""
    row = "DR-2"
    recorded = "the index.title default is Index"
    same(row, recorded, "Index", upstream_config.Index().title)
    confirm(row, recorded)


def check_payload():
    """DR-3: reveal.js 6.0.2 with the full highlight.js 11.12.0 theme set."""
    row = "DR-3"
    recorded = "reveal.js 6.0.2 with the full highlight.js 11.12.0 theme set"
    reveal_package = json.loads(packaged_text("assets", "reveal.js", "package.json"))
    highlight_package = json.loads(
        packaged_text("assets", "highlight.js", "build", "package.json")
    )
    same(
        row,
        recorded,
        upstream_constants.REVEALJS_VERSION,
        reveal_package.get("version", "no version field"),
    )
    same(
        row,
        recorded,
        upstream_constants.HIGHLIGHTJS_THEMES_VERSION,
        highlight_package.get("version", "no version field"),
    )
    same(row, recorded, "6.0.2", upstream_constants.REVEALJS_VERSION)
    same(row, recorded, "11.12.0", upstream_constants.HIGHLIGHTJS_THEMES_VERSION)
    highlight_count = len(upstream_constants.HIGHLIGHTJS_THEMES_LIST)
    reveal_count = len(upstream_constants.REVEALJS_THEMES_LIST)
    if highlight_count <= reveal_count:
        contradict(
            row,
            recorded,
            "a highlight theme set of %d, no larger than the %d reveal.js themes"
            % (highlight_count, reveal_count),
        )
    confirm(row, recorded)


def check_plugin_layout():
    """DR-4: `dist/plugin/<name>.js` and `.mjs` for the six plugins, linked by the deck template."""
    row = "DR-4"
    recorded = (
        "dist/plugin/<name>.js and dist/plugin/<name>.mjs for the six plugins, "
        "with the deck template linking dist/plugin/<name>.js"
    )
    shipped = {
        entry.name
        for entry in resources.files("mkslides")
        .joinpath("assets", "reveal.js", "dist", "plugin")
        .iterdir()
    }
    for name in PLUGIN_NAMES:
        for suffix in (".js", ".mjs"):
            if name + suffix not in shipped:
                contradict(row, recorded, "no dist/plugin/%s%s" % (name, suffix))
    linked = script_sources(packaged_text("assets", "templates", "slideshow.html.jinja"))
    for name in PLUGIN_NAMES:
        if not any(plugin_script(source, name) for source in linked):
            contradict(
                row,
                recorded,
                "a deck template with no script element linking dist/plugin for %s" % name,
            )
    confirm(row, recorded)


def check_plugin_config():
    """DR-5 / PA-6 / DR-22: `Plugin`'s three fields and the empty `plugins` default."""
    row = "DR-5 / PA-6 / DR-22"
    recorded = (
        "Plugin holds exactly name, extra_css and extra_javascript, "
        "and the plugins default is an empty list"
    )
    same(
        row,
        recorded,
        ["name", "extra_css", "extra_javascript"],
        field_names(upstream_config.Plugin),
    )
    same(row, recorded, [], upstream_config.Config().plugins)
    confirm(row, recorded)


def check_separator_defaults():
    """DR-6: all three separator defaults are null."""
    row = "DR-6"
    recorded = "all three separator defaults are null"
    slides = upstream_config.Slides()
    for name in ("separator", "separator_vertical", "separator_notes"):
        same(row, recorded, None, getattr(slides, name))
    confirm(row, recorded)


def check_front_matter_keys():
    """DR-7 / PA-1: `FRONTMATTER_ALLOWED_KEYS` is the three upstream keys."""
    row = "DR-7 / PA-1"
    recorded = 'FRONTMATTER_ALLOWED_KEYS is ["slides", "revealjs", "plugins"]'
    same(
        row,
        recorded,
        ["slides", "revealjs", "plugins"],
        list(upstream_config.FRONTMATTER_ALLOWED_KEYS),
    )
    confirm(row, recorded)


def check_single_file_output():
    """DR-8 / PA-5: a single-file PATH is always written to `index.html`."""
    row = "DR-8 / PA-5"
    recorded = "a single-file PATH is always written to index.html"
    index_page = expression('self.output_directory_path / "index.html"')
    pairs = assigned_values(inspect.getsource(upstream_markupgenerator))
    for target in ("destination_path", "md_files[0].destination_path"):
        if (target, index_page) not in pairs:
            contradict(
                row,
                recorded,
                'no assignment of self.output_directory_path / "index.html" to %s'
                % target,
            )
    confirm(row, recorded)


def check_serve_options():
    """DR-9: `build`'s site dir and `serve`'s three options, with their defaults."""
    row = "DR-9"
    recorded = (
        "build's -d/--site-dir defaults to site, and serve has -a/--dev-addr defaulting "
        "to localhost:8000, -o/--open and --debounce-interval defaulting to 1.0"
    )
    build = upstream_main.cli.commands["build"]
    serve = upstream_main.cli.commands["serve"]
    site_dir = option_declaring(build, "--site-dir")
    if site_dir is None:
        contradict(row, recorded, "a build command without -d/--site-dir")
    same(row, recorded, "site", site_dir.default)
    dev_addr = option_declaring(serve, "--dev-addr")
    if dev_addr is None:
        contradict(row, recorded, "a serve command without -a/--dev-addr")
    same(row, recorded, "localhost:8000", dev_addr.default)
    if option_declaring(serve, "--open") is None:
        contradict(row, recorded, "a serve command without -o/--open")
    debounce = option_declaring(serve, "--debounce-interval")
    if debounce is None:
        contradict(row, recorded, "a serve command without --debounce-interval")
    same(row, recorded, 1.0, debounce.default)

    build_help = help_text(row, "build")
    serve_help = help_text(row, "serve")
    if "[default: site]" not in build_help:
        contradict(row, recorded, "a build --help without the site default")
    for declaration in ("-a, --dev-addr", "-o, --open", "--debounce-interval"):
        if declaration not in serve_help:
            contradict(row, recorded, "a serve --help without %s" % declaration)
    if "[default: localhost:8000]" not in serve_help:
        contradict(row, recorded, "a serve --help without the dev-addr default")
    confirm(row, recorded)


def check_preview_transport():
    """DR-10: `serve` is a local HTTP server, built on `livereload`."""
    row = "DR-10"
    recorded = "the preview transport is a local HTTP server (livereload)"
    if "livereload" not in inspect.getsource(upstream_serve):
        contradict(row, recorded, "a serve module that does not use livereload")
    confirm(row, recorded)


def check_global_options():
    """DR-11: `-v/--verbose` in addition to `-V/--version` and `-h/--help`."""
    row = "DR-11"
    recorded = "the group carries -v/--verbose in addition to -V/--version and -h/--help"
    if option_declaring(upstream_main.cli, "--verbose") is None:
        contradict(row, recorded, "a group without -v/--verbose")
    group_help = help_text(row)
    for declaration in ("-v, --verbose", "-V, --version", "-h, --help"):
        if declaration not in group_help:
            contradict(row, recorded, "a group --help without %s" % declaration)
    confirm(row, recorded)


def check_version_output(pinned):
    """DR-12: `--version` prints three lines carrying the three version constants."""
    row = "DR-12"
    recorded = (
        "--version prints three lines carrying the mkslides, reveal.js and "
        "highlight.js themes versions"
    )
    same(row, recorded, pinned, upstream_constants.VERSION)
    result = CliRunner().invoke(upstream_main.cli, ["--version"])
    if result.exit_code != 0:
        contradict(row, recorded, "exit %d from --version" % result.exit_code)
    lines = result.output.splitlines()
    if len(lines) != 3:
        contradict(row, recorded, "%d lines from --version" % len(lines))
    for version in (
        upstream_constants.VERSION,
        upstream_constants.REVEALJS_VERSION,
        upstream_constants.HIGHLIGHTJS_THEMES_VERSION,
    ):
        if version not in result.output:
            contradict(row, recorded, "a --version output without %s" % version)
    confirm(row, recorded)


def check_asset_paths():
    """DR-13 / PA-3: assets under `mkslides-assets/` with the two child directories."""
    row = "DR-13 / PA-3"
    recorded = (
        "assets are written under mkslides-assets/, reveal.js into a reveal-js child "
        "and the highlight themes into a highlight-js-themes child"
    )
    same(row, recorded, "mkslides-assets", upstream_constants.OUTPUT_ASSETS_DIRNAME)
    pairs = assigned_values(inspect.getsource(upstream_markupgenerator))
    for child in ("reveal-js", "highlight-js-themes"):
        wanted = expression('self.output_assets_path / "%s"' % child)
        if not any(value == wanted for _, value in pairs):
            contradict(
                row,
                recorded,
                "no assignment of self.output_assets_path / %r in markupgenerator" % child,
            )
    confirm(row, recorded)


def check_index_template():
    """DR-14: the index template's variable set."""
    row = "DR-14"
    recorded = "the index template carries %s" % ", ".join(INDEX_TEMPLATE_VARIABLES)
    template = packaged_text("assets", "templates", "index.html.jinja")
    missing = [
        name for name in INDEX_TEMPLATE_VARIABLES if not jinja_named(template, name)
    ]
    if missing:
        contradict(
            row,
            recorded,
            "an index template that never names %s in a Jinja expression or statement"
            % ", ".join(missing),
        )
    confirm(row, recorded)


def check_deck_template():
    """DR-15: the deck template's variable set."""
    row = "DR-15"
    recorded = "the deck template carries %s" % ", ".join(DECK_TEMPLATE_VARIABLES)
    template = packaged_text("assets", "templates", "slideshow.html.jinja")
    missing = [
        name for name in DECK_TEMPLATE_VARIABLES if not jinja_named(template, name)
    ]
    if missing:
        contradict(
            row,
            recorded,
            "a deck template that never names %s in a Jinja expression or statement"
            % ", ".join(missing),
        )
    confirm(row, recorded)


def check_index_links():
    """DR-16: the index template's notes and PDF links."""
    row = "DR-16"
    recorded = "the index template links %s" % ", ".join(INDEX_LINK_SUFFIXES)
    template = packaged_text("assets", "templates", "index.html.jinja")
    missing = [suffix for suffix in INDEX_LINK_SUFFIXES if suffix not in template]
    if missing:
        contradict(row, recorded, "an index template without %s" % ", ".join(missing))
    confirm(row, recorded)


def rejects_unknown_key():
    """Return True when the structured-config merge refuses an unknown top-level key."""
    try:
        OmegaConf.merge(OmegaConf.structured(upstream_config.Config), {"unknown_key": 1})
    except Exception:  # any rejection settles the row; an accepted key contradicts it
        return True
    return False


def check_unknown_config_key():
    """DR-17: an unknown top-level config key is a hard error."""
    row = "DR-17"
    recorded = "an unknown top-level config key is a hard error"
    if not rejects_unknown_key():
        contradict(row, recorded, "a merge that accepts an unknown top-level key")
    confirm(row, recorded)


def check_upstream_only_keys():
    """DR-18: the seven upstream-only config keys exist as dataclass fields."""
    row = "DR-18"
    recorded = (
        "index.favicon, index.theme, index.nav, index.enable_footer, slides.charset, "
        "slides.preprocess_script and slides.title are supported"
    )
    for section, dataclass_type, names in UPSTREAM_ONLY_KEYS:
        fields = field_names(dataclass_type)
        for name in names:
            if name not in fields:
                contradict(row, recorded, "no %s.%s field" % (section, name))
    confirm(row, recorded)


def check_strict_help():
    """DR-19: `--strict` escalates only a relative link that cannot be resolved."""
    row = "DR-19"
    recorded = (
        "build's -s/--strict help limits escalation to a relative link that cannot "
        "be resolved"
    )
    build_help = help_text(row, "build")
    if "-s, --strict" not in build_help:
        contradict(row, recorded, "a build --help without -s/--strict")
    if "a relative link cannot be resolved" not in build_help:
        contradict(row, recorded, "a --strict help text without that limit")
    confirm(row, recorded)


def check_revealjs_default():
    """DR-21: the `revealjs` default is `{history: true, slideNumber: "c/t"}`."""
    row = "DR-21"
    recorded = 'the revealjs default is {"history": true, "slideNumber": "c/t"}'
    same(
        row,
        recorded,
        {"history": True, "slideNumber": "c/t"},
        dict(upstream_config.Config().revealjs),
    )
    confirm(row, recorded)


def check_asset_root():
    """DR-23: non-Markdown assets are copied to a path taken from the source root."""
    row = "DR-23"
    recorded = "referenced assets are resolved against the source root and copied"
    pairs = assigned_values(inspect.getsource(upstream_markupgenerator))
    destinations = [value for target, value in pairs if target == "destination_path"]
    if not any(ASSET_DESTINATION.match(value) for value in destinations):
        contradict(
            row,
            recorded,
            "no asset-copy destination of the form self.output_directory_path / "
            "<file>.relative_to(self.md_root_path); destination_path is assigned %s"
            % (", ".join(repr(value) for value in destinations) or "nowhere"),
        )
    confirm(row, recorded)


def check_deck_stylesheets():
    """DR-25: one theme stylesheet link, and no heading-face stylesheet of its own."""
    row = "DR-25"
    recorded = (
        "the deck template links the theme stylesheet with one link element, and leaves "
        "a heading face the theme does not import to the reader's browser"
    )
    template = packaged_text("assets", "templates", "slideshow.html.jinja")
    hrefs = stylesheet_hrefs(template)
    theme_links = [href for href in hrefs if THEME_VARIABLE.search(href)]
    if len(theme_links) != 1:
        contradict(
            row,
            recorded,
            "%d stylesheet link elements carrying the theme variable" % len(theme_links),
        )
    faces = [href for href in hrefs if "league-gothic" in href.lower()]
    if faces:
        contradict(
            row,
            recorded,
            "a deck template that links the heading face itself (%s)" % ", ".join(faces),
        )
    confirm(row, recorded)


def check_theme_lists():
    """PA-4: theme names are enumerated from the installed theme directories."""
    row = "PA-4"
    recorded = (
        "theme names are enumerated at runtime by constants.gather_themes from "
        "dist/theme and from highlight.js's styles directory"
    )
    if not hasattr(upstream_constants, "gather_themes"):
        contradict(row, recorded, "no constants.gather_themes")
    reveal_dir = resources.files("mkslides").joinpath(
        "assets", "reveal.js", "dist", "theme"
    )
    gathered = sorted(upstream_constants.gather_themes(reveal_dir))
    same(row, recorded, css_stems("assets", "reveal.js", "dist", "theme"), gathered)
    same(
        row,
        recorded,
        gathered,
        sorted(upstream_constants.REVEALJS_THEMES_LIST),
    )
    same(
        row,
        recorded,
        css_stems("assets", "highlight.js", "build", "styles"),
        sorted(upstream_constants.HIGHLIGHTJS_THEMES_LIST),
    )
    confirm(row, recorded)


def check_deck_katex_config():
    """DR-26: the deck template sets no `katex` option and writes the author map through."""
    row = "DR-26"
    recorded = (
        "the deck template sets no katex option and writes the author's revealjs map "
        "into Reveal.initialize as written"
    )
    template = packaged_text("assets", "templates", "slideshow.html.jinja")
    for setting in ('"katex"', "katex:", "katex.local"):
        if setting in template:
            contradict(row, recorded, "a deck template that sets %s" % setting)
    if "revealjs_config.items()" not in collapsed(template):
        contradict(row, recorded, "a deck template that does not iterate the revealjs map")
    confirm(row, recorded)


def check_custom_template_paths():
    """DR-27: a custom template name is loaded from the current directory's Jinja2 loader."""
    row = "DR-27"
    recorded = 'a custom template name is loaded through FileSystemLoader(".")'
    loader = upstream_constants.LOCAL_JINJA2_ENVIRONMENT.loader
    if not isinstance(loader, jinja2.FileSystemLoader):
        contradict(
            row,
            recorded,
            "a Jinja2 environment whose loader is a %s" % type(loader).__name__,
        )
    same(row, recorded, ["."], list(loader.searchpath))
    confirm(row, recorded)


def check_favicon_output_path():
    """DR-28: a relative favicon is linked where the source tree put it, a URL as written."""
    row = "DR-28"
    recorded = (
        "a relative slides.favicon is linked under the site directory at its own path, "
        "and a URL is linked as written"
    )
    source = collapsed(inspect.getsource(upstream_markupgenerator))
    for snippet in (
        "if get_url_type(favicon) != URLType.RELATIVE or (",
        "(self.output_directory_path / favicon).relative_to(",
    ):
        if snippet not in source:
            contradict(row, recorded, "no '%s' in markupgenerator" % snippet)
    confirm(row, recorded)


def check_theme_imports():
    """DR-29: eight of the fourteen theme sheets carry eleven remote `@import` rules."""
    row = "DR-29"
    recorded = (
        "eight of the fourteen theme stylesheets (%s) carry eleven remote @import rules "
        "between them, every rule naming %s"
        % (", ".join(REMOTE_IMPORT_THEMES), REMOTE_IMPORT_HOST)
    )
    stylesheets = theme_stylesheets()
    same(row, recorded, THEME_STYLESHEETS, len(stylesheets))
    carriers = {}
    for stem, text in stylesheets.items():
        targets = remote_import_targets(text)
        if targets:
            carriers[stem] = targets
    same(row, recorded, list(REMOTE_IMPORT_THEMES), sorted(carriers))
    same(row, recorded, REMOTE_IMPORT_RULES, sum(len(t) for t in carriers.values()))
    hosts = sorted({import_host(target) for t in carriers.values() for target in t})
    same(row, recorded, [REMOTE_IMPORT_HOST], hosts)
    confirm(row, recorded)


def check_page_language():
    """DR-30: both packaged templates emit a bare `<html>` start tag."""
    row = "DR-30"
    recorded = (
        "both packaged templates emit a bare <html> start tag, so no generated page "
        "declares a language"
    )
    for template in PAGE_TEMPLATES:
        start_tag = HTML_START_TAG.search(packaged_text("assets", "templates", template))
        if start_tag is None:
            contradict(row, recorded, "%s with no <html> start tag" % template)
        tag_text = collapsed(start_tag.group(0))
        if LANGUAGE_ATTRIBUTE.search(tag_text):
            contradict(
                row,
                recorded,
                "%s, whose <html> start tag declares a language (%s)"
                % (template, tag_text),
            )
    confirm(row, recorded)


def check_shared_null_keys():
    """Defaults audit: the three path-valued keys are accepted upstream and default to null."""
    row = "defaults audit"
    recorded = (
        "index.template, slides.template and slides.favicon all default to null upstream"
    )
    same(row, recorded, None, upstream_config.Index().template)
    same(row, recorded, None, upstream_config.Slides().template)
    same(row, recorded, None, upstream_config.Slides().favicon)
    confirm(row, recorded)


def check_client_side_markdown():
    """A3: the deck template embeds the Markdown in `textarea data-template`."""
    row = "A3"
    recorded = (
        "the deck template embeds the Markdown in a textarea data-template, so "
        "reveal.js renders it in the browser"
    )
    template = packaged_text("assets", "templates", "slideshow.html.jinja")
    opening = template.find("<textarea data-template>")
    closing = template.find("</textarea>", opening + 1)
    if opening < 0 or closing < 0:
        contradict(row, recorded, "a deck template without a textarea data-template")
    occurrences = MARKDOWN_VARIABLE.findall(template)
    if len(occurrences) != 1:
        contradict(
            row,
            recorded,
            "%d occurrences of the markdown variable" % len(occurrences),
        )
    if not MARKDOWN_VARIABLE.search(template[opening:closing]):
        contradict(row, recorded, "the markdown variable outside the textarea")
    confirm(row, recorded)


def check_register_coverage(repo_root):
    """Cover the whole register: every row is settled by a check above, or declared unreadable."""
    row = "coverage"
    recorded = (
        "every row of COMPATIBILITY.md is settled by a check above, or declared "
        "unreadable (%s)" % ", ".join(sorted(UNREADABLE_ROWS))
    )
    register = Path(repo_root) / "COMPATIBILITY.md"
    try:
        text = register.read_text(encoding="utf-8")
    except OSError as exc:
        sys.stderr.write(
            "generate_upstream.sh: error: cannot read %s, so the register cannot be "
            "checked for a row that no check settles: %s\n" % (register, exc)
        )
        raise SystemExit(1)
    rows = REGISTER_ROW.findall(text)
    if not rows:
        sys.stderr.write(
            "generate_upstream.sh: error: %s carries no '| DR-<n> |' row, so there is "
            "nothing to compare this stage's checks with\n" % register
        )
        raise SystemExit(1)
    unsettled = sorted(set(rows) - SETTLED_ROWS - set(UNREADABLE_ROWS))
    if unsettled:
        sys.stderr.write(
            "generate_upstream.sh: error: register check %s contradicts COMPATIBILITY.md: "
            "%s has no check in this stage and is not declared unreadable, so its upstream "
            "column rests on recall. Add a check that settles it, or record it as "
            "unreadable with the check that settles it elsewhere.\n"
            % (row, ", ".join(unsettled))
        )
        raise SystemExit(1)
    confirm(row, recorded)


def main(argv):
    if len(argv) != 3:
        sys.stderr.write(
            "generate_upstream.sh: error: the deviation register stage expects two "
            "arguments, the installed upstream version and the repository root\n"
        )
        raise SystemExit(1)
    check_default_path()
    check_index_title()
    check_payload()
    check_plugin_layout()
    check_plugin_config()
    check_separator_defaults()
    check_front_matter_keys()
    check_single_file_output()
    check_serve_options()
    check_preview_transport()
    check_global_options()
    check_version_output(argv[1])
    check_asset_paths()
    check_index_template()
    check_deck_template()
    check_index_links()
    check_unknown_config_key()
    check_upstream_only_keys()
    check_strict_help()
    check_revealjs_default()
    check_asset_root()
    check_deck_stylesheets()
    check_theme_lists()
    check_deck_katex_config()
    check_custom_template_paths()
    check_favicon_output_path()
    check_theme_imports()
    check_page_language()
    check_shared_null_keys()
    check_client_side_markdown()
    # Last, because it reads the set the checks above recorded as they settled their rows.
    check_register_coverage(argv[2])


main(sys.argv)
PY

# --- target/parity/input/ --------------------------------------------------------
#
# The fixture itself is read-only input for the suites that use it directly, so it is
# copied and only the copy is rewritten. The upstream output directory is cleared here
# too: upstream empties the site dir it is given, and starting from a known-absent
# directory keeps a re-run idempotent instead of accumulating pages.

guard_removal_target
rm -rf "$INPUT_DIR" "$UPSTREAM_OUT" ||
    fail "could not clear target/parity/input and target/parity/upstream"
mkdir -p "$INPUT_DIR" "$UPSTREAM_OUT" ||
    fail "could not create target/parity/input and target/parity/upstream"

[ -d "$FIXTURE" ] || fail "the reference fixture is missing at tests/fixtures/reference"
[ -f "$FIXTURE/b.md" ] || fail "the reference fixture is missing tests/fixtures/reference/b.md"

cp -R "$FIXTURE/." "$INPUT_DIR/" ||
    fail "could not copy the reference fixture into target/parity/input"

# The front matter translation is a heredoc rather than a committed helper module: this
# folder holds only the version pin, the wheel digest record and this script, and the
# program needs nothing but the standard library, which the venv interpreter already
# provides.
"$VENV/bin/python" - "$INPUT_DIR" <<'PY' || fail "the front matter translation failed"
"""Move each deck's flat front matter under upstream's `slides:` key.

The pinned upstream release accepts only `slides`, `revealjs` and `plugins` at the top
level of a deck's front matter, and carries theme and separator settings inside
`slides`. This product states them flat, so `title`, `theme`, `highlight_theme`,
`separator`, `separator_vertical` and `separator_notes` are re-emitted inside
`slides:`, with each line kept verbatim so a quoted regex is never re-escaped.
`revealjs` stays at the top level verbatim: nesting it under `slides` would make it an
unknown key that upstream rejects, which would turn a schema difference into a build
failure.
"""

import os
import sys
import tempfile

FLAT_KEYS = (
    "title",
    "theme",
    "highlight_theme",
    "separator",
    "separator_vertical",
    "separator_notes",
)
KNOWN_KEYS = FLAT_KEYS + ("revealjs",)


def die(message):
    sys.stderr.write("generate_upstream.sh: error: %s\n" % message)
    raise SystemExit(1)


def relative(root, path):
    return os.path.relpath(path, root).replace(os.sep, "/")


def without_cr(line):
    return line[:-1] if line.endswith("\r") else line


def decks_under(root):
    found = []
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames.sort()
        for name in sorted(filenames):
            if name.lower().endswith(".md"):
                found.append(os.path.join(dirpath, name))
    found.sort(key=lambda path: relative(root, path))
    return found


def read_text(path, rel):
    try:
        with open(path, "rb") as handle:
            raw = handle.read()
    except OSError as exc:
        die("%s: cannot be read: %s" % (rel, exc))
    if raw.startswith(b"\xef\xbb\xbf"):
        # A BOM would have to be dropped to read the block, and dropping it would
        # change the Markdown the parity test compares, so it is an error instead.
        die("%s carries a UTF-8 BOM; the reference fixture must be BOM-free" % rel)
    try:
        return raw.decode("utf-8")
    except UnicodeDecodeError as exc:
        die("%s is not valid UTF-8: %s" % (rel, exc))


def split_front_matter(text, rel):
    """Return (slides, revealjs, remainder), or None for a deck without front matter."""
    lines = text.split("\n")
    if not lines or without_cr(lines[0]) != "---":
        return None
    close = None
    for index in range(1, len(lines)):
        if without_cr(lines[index]) == "---":
            close = index
            break
    if close is None:
        die("%s opens a front matter block on line 1 that is never closed by a '---' line" % rel)

    slides = []
    revealjs = []
    current = None
    for index in range(1, close):
        line = without_cr(lines[index])
        lineno = index + 1
        if not line.strip():
            continue
        if line[0] in (" ", "\t"):
            if current == "revealjs":
                revealjs.append(line)
                continue
            if current is None:
                die("%s: front matter line %d is indented but follows no key" % (rel, lineno))
            die(
                "%s: nested value under '%s' (line %d), which upstream does not accept for that key"
                % (rel, current, lineno)
            )
        sep = line.find(":")
        if sep <= 0:
            die("%s: front matter line %d is not a 'key: value' pair: %s" % (rel, lineno, line))
        key = line[:sep].strip()
        if key not in KNOWN_KEYS:
            die(
                "%s: unrecognised front matter key '%s' (line %d); the parity harness knows "
                "only %s and revealjs, and will not drop a key silently"
                % (rel, key, lineno, ", ".join(FLAT_KEYS))
            )
        current = key
        if key == "revealjs":
            revealjs.append(line)
        else:
            slides.append(line)

    return slides, revealjs, "\n".join(lines[close + 1:])


def render(slides, revealjs, remainder):
    block = []
    if slides:
        block.append("slides:")
        block.extend("  " + line for line in slides)
    block.extend(revealjs)  # verbatim, at the top level
    if not block:
        # A deck whose front matter block holds no key loses the block entirely.
        return remainder
    return "---\n" + "\n".join(block) + "\n---\n" + remainder


def write_text(path, rel, text):
    parent = os.path.dirname(path) or "."
    handle_fd, temporary = tempfile.mkstemp(prefix=".mkslides-parity-", dir=parent)
    try:
        # newline="" keeps the bytes as written: no newline translation either way.
        with os.fdopen(handle_fd, "w", encoding="utf-8", newline="") as handle:
            handle.write(text)
        # mkstemp creates the file 0600; carrying the deck's own mode over keeps the
        # rewrite invisible apart from the front matter block itself.
        os.chmod(temporary, os.stat(path).st_mode & 0o777)
        os.replace(temporary, path)
    except OSError as exc:
        try:
            os.unlink(temporary)
        except OSError:
            pass
        die("%s: could not be rewritten: %s" % (rel, exc))


def main(argv):
    if len(argv) != 2:
        die("internal error: the front matter translator expects one argument, the input directory")
    root = argv[1]
    if not os.path.isdir(root):
        die("internal error: %s is not a directory" % root)
    for path in decks_under(root):
        rel = relative(root, path)
        split = split_front_matter(read_text(path, rel), rel)
        if split is None:
            continue  # no front matter: the file keeps its exact bytes
        slides, revealjs, remainder = split
        write_text(path, rel, render(slides, revealjs, remainder))
        sys.stderr.write("translated front matter: %s\n" % rel)


main(sys.argv)
PY

# A copy or translation that lost a file, or that touched the config, must fail here
# with a clear message rather than deep inside the comparison in tests/parity.rs.
for rel in a.md b.md sub/c.md img/pic.png; do
    [ -f "$INPUT_DIR/$rel" ] ||
        fail "the translated input is missing $rel; the copy step is broken"
done
cmp -s "$FIXTURE/mkslides.yml" "$INPUT_DIR/mkslides.yml" ||
    fail "target/parity/input/mkslides.yml differs from the reference fixture; the copy step is broken"
cmp -s "$FIXTURE/img/pic.png" "$INPUT_DIR/img/pic.png" ||
    fail "target/parity/input/img/pic.png differs from the reference fixture; the copy step is broken"

# --- Build upstream into target/parity/upstream/ ---------------------------------
#
# The translated input directory is the upstream call's working directory because
# upstream resolves mkslides.yml relative to the cwd; the site dir is absolute so the
# `cd` cannot shift it. The subshell keeps that change of directory out of this script.

BUILD_OUTPUT=""
if ! BUILD_OUTPUT=$( ( cd "$INPUT_DIR" && "$VENV/bin/mkslides" build --site-dir "$UPSTREAM_OUT" . ) 2>&1 ); then
    if [ -n "$BUILD_OUTPUT" ]; then
        printf 'generate_upstream.sh: note: upstream build output follows\n' >&2
        printf '%s\n' "$BUILD_OUTPUT" | tail -n 40 >&2
    fi
    fail "the upstream build failed"
fi
if [ -n "$BUILD_OUTPUT" ]; then
    printf '%s\n' "$BUILD_OUTPUT" >&2  # upstream's warnings belong on stderr, not in the bin
fi

# A layout change upstream must not surface as an opaque set-comparison diff, so the
# three expected pages are checked here and the HTML that was produced is listed.
missing=""
for rel in a.html b.html sub/c.html; do
    [ -f "$UPSTREAM_OUT/$rel" ] || missing="$missing $rel"
done
if [ -n "$missing" ]; then
    printf 'generate_upstream.sh: note: upstream produced these HTML files:\n' >&2
    find "$UPSTREAM_OUT" -name '*.html' | sort >&2 || :
    fail "the upstream build did not produce:$missing"
fi

printf 'generate_upstream.sh: upstream mkslides %s built into target/parity/upstream\n' \
    "$UPSTREAM_VERSION" >&2
