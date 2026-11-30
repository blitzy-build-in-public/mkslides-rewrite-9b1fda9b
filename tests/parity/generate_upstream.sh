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
# It installs nothing globally, writes only under target/parity/, keeps stdout empty,
# and never skips: a missing or too-old interpreter, a failed install and a failed
# upstream build are all exit 1 with a diagnostic on stderr.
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
INPUT_DIR="$PARITY_DIR/input"
UPSTREAM_OUT="$PARITY_DIR/upstream"
FIXTURE="$REPO_ROOT/tests/fixtures/reference"
VERSION_FILE="$SCRIPT_DIR/UPSTREAM_VERSION"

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

# --- target/parity/venv ----------------------------------------------------------

mkdir -p "$PARITY_DIR" || fail "could not create $PARITY_DIR"

venv_is_current() {
    [ -x "$VENV/bin/python" ] || return 1
    venv_mm=$("$VENV/bin/python" -c 'import sys; print("%d.%d" % sys.version_info[:2])' 2>/dev/null) ||
        return 1
    at_least_3_13 "$venv_mm"
}

if [ -d "$VENV" ] && ! venv_is_current; then
    printf 'generate_upstream.sh: note: recreating %s, its interpreter is older than CPython 3.13\n' \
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
# truth; it is never written into this script. Network access is needed here only.

[ -r "$VERSION_FILE" ] || fail "cannot read $VERSION_FILE"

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

# pip's output is captured into a variable rather than a log file so that a run leaves
# nothing under target/parity/ but venv, input and upstream; a failure still quotes the
# tail of what pip said, which is what makes a version or network problem actionable.
PIP_OUTPUT=""
if ! PIP_OUTPUT=$(PIP_DISABLE_PIP_VERSION_CHECK=1 "$VENV/bin/python" -m pip install \
    --disable-pip-version-check --no-input --quiet "mkslides==$UPSTREAM_VERSION" 2>&1); then
    if [ -n "$PIP_OUTPUT" ]; then
        printf 'generate_upstream.sh: note: pip output follows\n' >&2
        printf '%s\n' "$PIP_OUTPUT" | tail -n 40 >&2
    fi
    fail "pip install mkslides==$UPSTREAM_VERSION failed"
fi

[ -x "$VENV/bin/mkslides" ] ||
    fail "the virtualenv has no mkslides entry point after installing $UPSTREAM_VERSION"

"$VENV/bin/mkslides" --version >&2 ||
    fail "the mkslides $UPSTREAM_VERSION entry point failed to report its version"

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
# folder holds exactly the version pin and this script, and the program needs nothing
# but the standard library, which the venv interpreter already provides.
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

# A copy or translation that lost a deck, or that touched the config, must fail here
# with a clear message rather than deep inside the comparison in tests/parity.rs.
for rel in a.md b.md sub/c.md; do
    [ -f "$INPUT_DIR/$rel" ] || fail "the translated input is missing $rel"
done
cmp -s "$FIXTURE/mkslides.yml" "$INPUT_DIR/mkslides.yml" ||
    fail "target/parity/input/mkslides.yml differs from the reference fixture; the copy step is broken"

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
