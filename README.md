# mkslides

`mkslides` renders Markdown decks to a static reveal.js site and previews them in a native window. It is a
single Rust binary that reimplements the user-facing contract of the Python
[`mkslides`](https://github.com/MartenBE/mkslides) static site generator rather than porting its code: the same
two commands, a YAML config file, per-deck front matter and a static output tree, with the HTTP preview server
replaced by a Webview window. Where its behaviour differs from the Python tool, the difference is recorded in
[`COMPATIBILITY.md`](COMPATIBILITY.md).

`build` turns a directory of decks, or a single Markdown file, into a site: one HTML page per deck, an index
page that lists them, and the reveal.js runtime beside them. `serve` builds the same site into a temporary
directory and shows it in a native window that reloads when a source file changes. reveal.js renders the
Markdown in the browser rather than the generator, so a deck page carries its Markdown as text, and neither
command needs network access at run time.

## Build and install

The first version ships as a release binary built from this repository: there is no installer and no
package-manager distribution.

```bash
cargo build --release
```

The binary is `target/release/mkslides`. The crate is Rust edition 2021 with `rust-version = "1.85"` on the
stable toolchain: no nightly features, no `build.rs`, no build dependency. The reveal.js 5.2.1 and KaTeX
0.16.47 payloads are committed under `vendor/` and embedded into the binary at compile time, so the build
fetches nothing beyond the crates pinned in the committed `Cargo.lock`.

From a directory that holds your decks and your `mkslides.yml`, both commands run without arguments:

```bash
cargo build --release
./target/release/mkslides build    # writes the site to ./site
./target/release/mkslides serve    # shows the same content in a window
```

## Commands

Both commands take `[PATH]`: a directory of Markdown decks, or a single `.md` file. It defaults to the current
working directory, which is also where the default config file is looked for. The two global options are
`-h/--help` and `-V/--version`; both print to stdout and exit 0, and `--version` prints one line,
`mkslides <crate version>`.

### mkslides build

```text
mkslides build [PATH] [-f/--config-file <FILE>] [-d/--site-dir <DIR>] [-s/--strict]
```

| Argument or option | Default | Effect |
|--------------------|---------|--------|
| `[PATH]` | the current working directory | The deck source: a directory walked recursively, or a single `.md` file. A path that does not exist is an error. |
| `-f, --config-file <FILE>` | `mkslides.yml` in the current working directory, used only when that file exists | The YAML config file to load. A `-f` file that does not exist is an error; an absent default is not. |
| `-d, --site-dir <DIR>` | `site` | The output root: created if absent, emptied if present. A `PATH` that is the site dir or lies inside it is refused, because the site dir is emptied. |
| `-s, --strict` | off | The first warning ends the run as an error, reported with the `error: ` prefix and exiting 1. |

### mkslides serve

```text
mkslides serve [PATH] [-f/--config-file <FILE>] [-s/--strict] [--no-reload]
```

| Argument or option | Default | Effect |
|--------------------|---------|--------|
| `[PATH]` | the current working directory | As for `build`. |
| `-f, --config-file <FILE>` | as for `build` | As for `build`. |
| `-s, --strict` | off | As for `build`, applied to the first build and to every rebuild. |
| `--no-reload` | off | Build without the live client and watch nothing: no reload script and no error overlay. The window still opens and the process still exits 0 when you close it. |

`serve` builds once into a temporary directory, opens a native window on `mkslides://localhost/`, keeps running
until you close that window, then deletes the temporary directory and exits 0. It starts no HTTP server and
opens no listening socket. While it runs, editing a deck, the config file, a referenced local asset or a custom
template rebuilds the site after a 200 ms debounce and reloads the window in place, keeping the slide you were
on. A rebuild that fails leaves the last good site being served: the error goes to the terminal and to an
overlay in the window, and the next successful rebuild clears both.

The window follows a link only when it points inside the built site. A link to a page or an asset the build
wrote — `a.html`, `sub/c.html`, `img/pic.png` — resolves to the site's own `mkslides:` scheme, which the
preview's protocol handler answers by request path inside the site root, so it navigates as it would in a
browser; any target on that scheme is followed, whatever host it names, because the handler reads the path
alone and answers one that names no file there with a 404 rather than a refusal. On Windows WebView2 gives
the site's own URL the spelling `http://mkslides.localhost/…`, and only that host, and only without a port,
is accepted there. Every other target — an `https:` or `http:` page on any other host or port, a `file:`
path, a `data:` URI, a `javascript:` URL, any other scheme, or a string that is not a URL at all — is
refused. Clicking one does nothing, the page that carried the link stays on screen, and nothing opens outside
the window, because the window serves only the tree the build wrote and will not load a document the tool
never produced. Writing such a link is still worthwhile: it works when the built site is opened from
`file://` or hosted as static files, which is why a deck may legitimately carry off-site links.

### Exit codes and streams

| Exit code | When | Output |
|-----------|------|--------|
| `0` | The command succeeded, or `--help` or `--version` was printed. | stdout empty; any warnings on stderr. |
| `1` | A user or config error: missing path, missing `-f` config file, invalid YAML, unknown plugin, template error, unwritable site dir, no Webview runtime. | an `error: …` line on stderr. |
| `2` | An argument error from the parser: unknown sub-command, unknown option, missing option value, unexpected extra positional. | the parser's message on stderr, with a usage line for the cases that print one — an unknown sub-command or option and an unexpected extra positional — while a missing option value carries only `a value is required for '--site-dir <DIR>' but none was supplied` and the `For more information, try '--help'.` hint. |

stdout is deliberately empty on a successful run, so the tool composes in scripts. Every diagnostic goes to
stderr, one line each, prefixed `warning: ` or `error: `, and names the file, path, template or plugin you have
to change. A wrapper script should match those two prefixes rather than treating any non-empty stderr as a
failure, because a successful `serve` can also carry unprefixed text from the graphics stack: on a host that has
no DRI3 it writes the `libEGL` lines described under Platform requirements. `build` never initialises GTK, so it
never prints them.

### Not provided

Neither command serves over HTTP: `serve` has no `-a/--dev-addr`, no `-o/--open` and no
`--debounce-interval`, and the process opens no listening socket. Neither command has `-v/--verbose`. The
hot-reload debounce is fixed at 200 ms.

## Configuration

The config file is YAML in UTF-8. It is read from `-f/--config-file`, otherwise from `mkslides.yml` in the
current working directory when that file exists; when neither applies, the built-in defaults are used and
nothing is reported. Every key is optional.

| Key | Type | Default | Meaning |
|-----|------|---------|---------|
| `index.title` | string | `Slides` | The `<title>` of `index.html`. |
| `index.template` | path or null | `null` | A custom index template; the embedded template is used when absent. |
| `slides.template` | path or null | `null` | A custom deck template; the embedded template is used when absent. |
| `slides.theme` | string | `black` | reveal.js theme name: a stylesheet under `revealjs/dist/theme/`, without `.css`. |
| `slides.highlight_theme` | string | `monokai` | highlight.js theme name: a stylesheet under `revealjs/plugin/highlight/`, without `.css`. |
| `slides.favicon` | path or null | `null` | Copied to the site root and linked from every page. |
| `slides.separator` | regex string | `^\r?\n---\r?\n$` | Horizontal slide separator, passed to reveal.js as `data-separator`. |
| `slides.separator_vertical` | regex string | `^\r?\n--\r?\n$` | Vertical slide separator, passed as `data-separator-vertical`. |
| `slides.separator_notes` | regex string | `^Notes?:` | Speaker-notes separator, passed as `data-separator-notes`. |
| `revealjs` | map | `{history: true}` | Options handed to `Reveal.initialize`. Maps merge key by key; any other value replaces what it meets. |
| `plugins` | list of strings | `[markdown, highlight, notes]` | The reveal.js plugins to load, from the allowlist `markdown`, `highlight`, `notes`, `search`, `zoom`, `math`. Any other name is an error that names the allowed set. |

The bundled reveal.js themes are `beige`, `black`, `black-contrast`, `blood`, `dracula`, `league`, `moon`,
`night`, `serif`, `simple`, `sky`, `solarized`, `white`, `white-contrast` and
`white_contrast_compact_verbatim_headers`; the bundled highlight themes are `monokai` and `zenburn`. A theme
name outside those sets is a warning that lists the bundled names. A page built with such a name links the
built-in default instead — `black` for the theme and `monokai` for the highlight theme — so the deck still
renders with a theme rather than an unstyled page.

Three rules apply to the file as a whole:

- A key the tool does not know is a warning naming the key and the config file; under `--strict` it is an error
  and the run stops there. The check covers the top level and the inside of `index` and `slides`.
- A relative `index.template`, `slides.template` or `slides.favicon` resolves against the directory of the
  config file, not the current working directory, and has to stay inside it: a path that leaves it is refused
  before the file is read — the favicon with a `D-11` warning that names it, a template with the `D-12` error.
- A custom template replaces the embedded one completely; the two are never mixed.

A complete `mkslides.yml`:

```yaml
index:
  title: Lecture slides

slides:
  theme: dracula
  highlight_theme: zenburn
  separator_vertical: '^\r?\n--\r?\n$'

revealjs:
  history: true
  slideNumber: c/t

plugins:
  - markdown
  - highlight
  - notes
  - math
```

## Front matter

A deck may open with a YAML block delimited by a first line `---` and the next line `---`. The block is
removed from the Markdown before it is embedded in the page, a leading UTF-8 byte order mark is ignored, and a
deck without front matter is valid.

| Field | Type | Default | Meaning |
|-------|------|---------|---------|
| `title` | string | none | The deck's title, used by the index page and the page `<title>`. Falls back to the text of the first line starting with `# `, then to the file name without its extension; an empty or whitespace-only `title` counts as absent. |
| `theme` | string | inherits `slides.theme` | The reveal.js theme for this deck. |
| `highlight_theme` | string | inherits `slides.highlight_theme` | The highlight.js theme for this deck. |
| `revealjs` | map | inherits `revealjs` | Merged into the config's map for this deck, key by key. |
| `separator` | regex string | inherits `slides.separator` | The horizontal slide separator for this deck. |
| `separator_vertical` | regex string | inherits `slides.separator_vertical` | The vertical slide separator for this deck. |
| `separator_notes` | regex string | inherits `slides.separator_notes` | The speaker-notes separator for this deck. |

Precedence is deck front matter, then the config file, then the built-in default, and `revealjs` maps merge key
by key across the three layers with the deepest value winning. A key that belongs to the site rather than to a
deck — `index.title`, the two templates, `slides.favicon` and `plugins` — has no front matter counterpart.

A deck that overrides two of them:

```markdown
---
title: Week 3 — Monte Carlo methods
theme: moon
---

# Week 3 — Monte Carlo methods

The first slide.
```

## Output layout

For a directory `PATH`, every `*.md` file beneath it is a deck, discovered recursively and sorted by its
relative path in byte order; the extension is compared case-insensitively, hidden entries and the site dir are
skipped, and no symbolic link is followed: a symlinked directory is not descended into and a symlinked file is
not a deck. For a file `PATH`, that file is the only deck.
`a/b/deck.md` becomes `a/b/deck.html`, and a deck at the root of a file `PATH` becomes `<name>.html`.

`index.html` is the listing page and is reserved, so a deck whose own page would be that page — a root
`index.md`, or a file `PATH` spelled `index.md` — is refused with exit 1 and an error naming the deck and the
page. Two decks that would share one page, such as `a.md` beside `a.MD`, are refused the same way, with an error
naming both. Nothing is written in either case, and `COMPATIBILITY.md` DR-24 states the whole rule, the other
site-relative collisions included.

```text
<site>/
├── index.html                  one page listing every deck, always written
├── a.html                      a.md
├── b.html                      b.md
├── sub/c.html                  sub/c.md
├── img/pic.png                 a local asset a deck references
├── revealjs/                   the vendor/revealjs tree, mirrored
│   ├── dist/reveal.js
│   ├── dist/reveal.css
│   ├── dist/reset.css
│   ├── dist/theme/<theme>.css
│   ├── dist/theme/fonts/…
│   ├── plugin/highlight/<highlight_theme>.css
│   └── katex/                  the vendor/katex tree
└── __mkslides/live.js          serve without --no-reload only
```

`index.html` lists the decks in discovery order, each linked by a path relative to the site root and titled by
its deck title. It is written even when no deck was found.

Every local asset a deck references is copied to the same path relative to `PATH`: a relative path in a
Markdown image or link, an HTML `src` or `href`, or one of the four background attributes that name a file —
`data-background`, `data-background-image`, `data-background-video` and `data-background-iframe`. The other
`data-background-*` attributes (`-size`, `-color`, `-position`, `-repeat`, `-opacity`, `-transition`,
`-gradient`, `-interactive`) carry CSS values rather than file paths and are not read as asset references, so
`data-background-size="cover"` is never reported as a missing asset. Absolute URLs are left untouched. A
referenced asset that does not exist is a warning naming the deck and the asset; one that resolves outside
`PATH` — by its spelling, or through a symbolic link whose target leaves it — is a warning and is not
copied, because its destination would fall outside the site directory.

Every link a generated page carries is relative to the page itself, so a built site works from `file://`, from
the preview window and from any static host, with no configuration.

Every page the embedded templates generate declares `lang="en"` on its `<html>` element, which is the language
a screen reader applies to the page (WCAG 3.1.1). The value is fixed rather than configurable, because neither
the configuration keys nor the front matter fields name a language, so `en` is the documented default. A custom
template named by `slides.template` or `index.template` replaces the embedded template entirely, and is therefore
how a deck or a listing in another language declares its own.

## Slide size and clipped content

reveal.js lays a deck out on a fixed logical canvas and scales that whole canvas to the window, and the tool
changes neither half of that. The default canvas is 960 × 700 CSS px with a 4% margin around the slide, and the
canvas is scaled as one unit, never below 20% of its size. Only the canvas is scaled: text wraps to the canvas
width and nothing reflows to the window, so the window decides how large a deck is drawn, never how much it can
hold. At a 1440 × 900 window the default canvas was drawn at 1.234 times its logical size.

A slide that needs more room than the canvas has loses the rest of it, and nothing scrolls. `html`,
`.reveal-viewport` and `.reveal` all set `overflow: hidden` in the vendored stylesheet, so a deck page has no
scrollbar, and the one programmatic scroll reveal.js clamps is reset again about a second later. Two
measurements, both taken at that window on decks built out of ordinary Markdown:

- A slide whose content measured 2356 px tall inside the canvas was drawn 2908 px tall, so the fenced code block
  that followed began 1495 px below the fold and not one of its 44 lines could be seen.
- A six-column table laid itself out 1097 px wide, and 41.75 px of it — about a fifth of its sixth column — was
  cut off the right edge, out of reach.

What to do about a slide that does not fit is the author's decision, and nothing in the tool warns about one. The
levers are the `revealjs` map in the configuration or in a deck's front matter, and the slide separator.

- **Enlarge the canvas.** `revealjs: {width: N, height: M}`, in `mkslides.yml` under the top-level `revealjs` key
  or in a deck's front matter, sets the logical canvas before it is scaled. Raising only `width` to 1280 brought
  that table fully inside the window, with about 29 px of clearance at each side and none of its 60 cells clipped,
  while the vertical overflow was left as it was. That width together with `height: 1200` left the same table
  259 px clear of each window edge and removed every clip on a long-heading deck, where a 76-character heading had
  pushed the paragraph's tail 55 px and both bullets 215 px past the bottom edge at the default canvas and all of
  it then sat inside, with 268 px of clearance below the paragraph. The trade is that a larger canvas is scaled
  down further, so everything on the deck is drawn smaller.
- **`height` on its own adds room, up to the height it names.** It sets the logical canvas taller before it is
  scaled — 700 px to 1200 px, say — so content that fits inside the taller canvas no longer overflows it, and
  `width` can stay at its 960 default. `revealjs: {height: 1200}` alone scaled the canvas to 0.72 where the default
  canvas was scaled to 1.234, and put a long-heading deck's paragraph tail and both bullets inside the window where
  the default canvas had left them past the bottom edge. Content taller than the height it names still overflows:
  the 2356 px table-and-fence slide above was drawn 1696 px tall at `height: 1200`, still taller than the window,
  with not one of its 44 fence lines visible. The whole canvas is scaled to the window, so the taller one is drawn
  smaller and the deck with it.
- **Split the slide, or trim it.** Content that does not fit belongs on a slide of its own: put a long fenced
  code block after a `---` separator, break a wide table in two, or shorten the text. A fence moved onto a slide
  of its own is then wholly inside the window instead of clipped away, but the theme stylesheets cap a code
  block at 400 px and give it a scroll area of its own, so a fence longer than the block can show is read by
  scrolling inside the code block — 14 lines at a time at the default canvas.

## The deck's navigation controls

The arrows in the corner of a deck are reveal.js's own `<button>` elements, drawn by `reveal.css` as that release
ships it. The crate writes no styling for them, and every vendored stylesheet is mirrored into each site exactly
as it is committed — the release's own bytes, apart from the remote `@import` lines `DR-29` records — so how the
controls look and how they report state is upstream's presentation rather than a choice made here. The deck's
only keyboard-focusable control is one of them, and four things about it are worth knowing:

- **Focus paints nothing.** A control that holds keyboard focus matches `:focus-visible`, and its computed outline
  is still `none` with `outline-width: 0px`, there is no box-shadow, the background stays transparent, and a
  focused frame is pixel-identical to an unfocused one. WCAG 2.4.7 (Focus Visible) is not met on a deck page.
- **A press is nearly invisible.** Hovering a control opens its chevron from 45° to 40°, and holding the button
  down closes it to 36° — a 4° change — with no change to colour, background or opacity.
- **An unavailable direction disappears.** When a direction cannot be taken — forward on the last slide, for
  example — reveal.js marks the control `disabled` and draws it at `opacity: 0` and `visibility: hidden`. It
  vanishes rather than showing a disabled state: there is no dimmed control to see, the button carries no
  `aria-disabled`, and it leaves the accessibility tree, so nothing tells a screen reader that the direction is
  unavailable.
- **Navigation itself is unaffected.** The keyboard drives the whole deck: the arrow keys and Space move between
  slides, Home and End jump to the first and last, `Esc` opens and closes the slide overview, `f` goes fullscreen
  and `s` opens the speaker view. reveal.js's own `?showNotes=true` URL adds the in-page speaker-notes panel to a
  deck that carries notes, and leaves it hidden on a deck with none; `?print-pdf` gives the print pagination, every
  slide wrapped in a `.pdf-page`.

## Offline payload and network behaviour

A built site is self-contained: every file `mkslides` writes lands inside the site directory, and
every link a generated page carries is relative to the page, so a deck renders from `file://` with
no network and `mkslides serve` needs no network either. The claim holds without exception on this
side: no stylesheet the payload ships asks for a network resource, and no markup `mkslides`
generates links to one, so a deck on any bundled theme renders with nothing requested from outside
the site directory. The only off-site request a built page can make is an absolute URL the deck's
own Markdown carries, which the tool passes through untouched.

The payload is the vendored reveal.js 5.2.1 tree written to `<site>/revealjs/` and the vendored KaTeX
0.16.47 tree written to `<site>/revealjs/katex/`, each mirrored exactly as it is committed under
`vendor/`. Three consequences matter for a deck whose `plugins` include `math`:

- The deck page pre-links `revealjs/katex/katex.min.css` and `revealjs/katex/katex.min.js`, so those
  two files and the `fonts/` they reference also sit at the root of `<site>/revealjs/katex/`, beside
  the mirrored `dist/` tree.
- reveal.js 5.2.1's `plugin/math/math.js` never reuses a pre-linked KaTeX: it resolves its typesetter
  from `Reveal.getConfig().katex.local` (falling back to `cdn.jsdelivr.net`) and appends
  `/dist/katex.min.css`, `/dist/katex.min.js` and `/dist/contrib/auto-render.min.js`. The default deck
  page therefore supplies `katex: {local: "<page-relative base>revealjs/katex"}`, so those three
  requests are served from `<site>/revealjs/katex/dist/…` and math typesets with no network.
  `vendor/katex/dist/contrib/auto-render.min.js` is part of the payload for exactly that reason: the
  plugin requests it unconditionally and abandons typesetting when it cannot load.
- The vendored typesetter is KaTeX 0.16.47 alone: the payload carries no KaTeX extension module, so an
  `extensions` entry in an author's `katex` map cannot be served offline. The deck page drops an own
  `extensions` property from the merged katex options — the rest of the map still applies — and
  reports it once on the console, naming `katex.extensions`, so math still typesets with the vendored
  KaTeX alone rather than not at all.

Eight of the fifteen bundled theme stylesheets — `beige`, `blood`, `league`, `moon`, `night`,
`simple`, `sky` and `solarized` — ship eleven top-level remote `@import` rules between them upstream,
exactly as reveal.js 5.2.1 releases them, and this tool removes those eleven lines when it vendors
the release: the eight are carried as released apart from them, and `DR-29` is the entry that records
it. Every theme keeps the font stack its `--r-main-font` and `--r-heading-font` declarations name, so
a deck on one of those eight renders in the fallback those stacks name on the reader's machine —
`sans-serif` behind Lato, Ubuntu, Open Sans and Quicksand, `Impact` behind Montserrat and News Cycle,
and League Gothic, which the payload itself delivers, behind the four themes whose headings name it —
rather than in the Google Fonts faces each stack leads with, which is what the imports fell back to
offline anyway. No bundled theme therefore makes an external request, and no other file in a built
site requests a network location when the shipped plugins are used as configured. The one face
that is delivered from the payload instead of being left to the reader's machine is League Gothic:
`dracula` names it in `--r-heading-font` and imports no face for it, so every deck page links the
vendored `revealjs/dist/theme/fonts/league-gothic/league-gothic.css` beside its theme stylesheet — a
sheet that only declares an `@font-face`, so a theme that never names the family pays one extra
request for a file it does not use and paints nothing differently.

## Platform requirements

| Platform | Version floor | Runtime `serve` needs | Packages to build |
|----------|---------------|-----------------------|-------------------|
| Linux | Ubuntu 22.04 or newer, or any distribution with WebKitGTK 4.1 | `libwebkit2gtk-4.1`, `libgtk-3` and an X11 or Wayland session (`DISPLAY` or `WAYLAND_DISPLAY`); the window is built through `build_gtk`, so either server works | `libwebkit2gtk-4.1-dev`, `libgtk-3-dev`, `libsoup-3.0-dev`, `pkg-config` |
| macOS | 11 or newer | The system WKWebView; nothing to install | Xcode command line tools |
| Windows | 10 or newer | Microsoft Edge WebView2 Evergreen Runtime, preinstalled on Windows 11 | MSVC toolchain |

Only `serve` initialises a Webview runtime; `build` never does, so `build` opens no window and needs no
display server. The linked libraries are a separate requirement: on Linux they load before `main` runs, so
`build` needs `libwebkit2gtk-4.1` and `libgtk-3` installed too, as the Linux note below says. When the
preview cannot start, the run prints `error: no WebView runtime: <detail>` followed by a guidance line naming
what to install, and exits 1.

On Linux the binary links `libwebkit2gtk-4.1` and `libgtk-3` dynamically, so a machine with neither aborts in
the dynamic loader before `main` runs and cannot print that guidance line. Install `libwebkit2gtk-4.1-0` and
`libgtk-3-0` on Debian or Ubuntu, or `webkit2gtk4.1` and `gtk3` on Fedora, in that case.

On Linux `serve` also needs a display server. A host where neither `DISPLAY` nor `WAYLAND_DISPLAY` names a
running one — an unset or empty value names none — is refused before the window is created, and prints
`error: no WebView runtime: no display server: neither DISPLAY nor WAYLAND_DISPLAY is set` followed by the
same install guidance line, so on a headless machine check the display before installing the packages that
line names.

On a host with no DRI3-capable graphics device — a CI runner driving `serve` under `xvfb-run`, or a
container without `/dev/dri` — `serve`'s WebKitGTK and EGL stack writes these two lines to stderr while the
window is being created, before any page appears:

```text
libEGL warning: DRI3 error: Could not get DRI3 device
libEGL warning: Ensure your X server supports DRI3 to get accelerated rendering
```

They come from the graphics stack rather than from `mkslides`: the run still succeeds, exits 0 with stdout empty,
and draws the window through software rasterisation.

## Behaviour worth knowing

- **No decks is not a failure.** With no `*.md` found under `PATH`, `index.html` is still written, carrying the
  message `No slideshows found. Add a Markdown file to the source directory and rebuild.`, and a warning names
  the path. The run exits 0, or 1 under `--strict`.
- **An absent default config file is silent.** A `mkslides.yml` missing from the current working directory
  means the built-in defaults, with no diagnostic. Only a `-f` file that does not exist is an error.
- **A `PATH` inside the site dir is refused.** A path that is the site dir or lies within it exits 1 before the
  build, because the build empties that directory.
- **`--strict` escalates every warning but one.** The first warning ends the run as an error with its text
  unchanged. The exception is the file watcher: if it cannot start, `serve` warns
  `file watching unavailable: …; continuing without hot reload` and opens the window anyway, even under
  `--strict`, because a preview without hot reload is still useful and one that refuses to open is not.
- **Closing the window cleans up; ending the process by signal does not.** `serve` removes its temporary
  `mkslides-*` site directory when the window closes, and exits 0. Interrupting it instead — Ctrl-C, or a
  `SIGTERM` from `kill <pid>` — stops it at once without that cleanup, so the `mkslides-*` directory it built
  into stays in the system temp directory and can be deleted by hand; catching either signal would need a
  dependency this tool does not ship.

## Tests and development commands

The default suite is the unit tests plus every integration test that needs no display:

```bash
cargo test --all
```

The five gates CI runs, in this order:

```bash
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo build --release --locked
cargo tree -i raw-window-handle --locked
cargo test --all --locked
```

The fourth is the `wry` and `tao` co-resolution gate. `cargo tree -i raw-window-handle --locked` has to print
exactly one `raw-window-handle v0.6.` line: a second line, or one outside the 0.6 line, is the
nearest-pair contingency, and that change has to be recorded in the register before the pins in
`Cargo.toml` move. Every cargo gate but the first passes `--locked`, so CI tests the graph the
committed `Cargo.lock` pins and a lockfile that has drifted from `Cargo.toml` fails the build
instead of being silently re-resolved. The Ubuntu job runs all five; the macOS and Windows jobs run
the four that need nothing installed beyond the toolchain.

Three suites are marked `#[ignore]` because they need a display, a reference implementation or a wall clock.
These are the commands CI runs on Linux:

```bash
xvfb-run -a cargo test --test webview_smoke --locked -- --ignored --test-threads=1
PARITY_PYTHON="$(command -v python3)" xvfb-run -a cargo test --test parity --locked -- --ignored
xvfb-run -a cargo test --test perf --locked -- --ignored
```

Elsewhere, drop the `xvfb-run -a` prefix; CI runs these three on Linux only. `tests/parity.rs` compares this
build with an upstream Python build of the same input, so it needs CPython 3.13 or newer — which upstream
2.0.24 declares — installs that release into `target/parity/venv` through
`tests/parity/generate_upstream.sh`, and fails rather than skipping when Python is missing or too old. The
release is installed from a wheel whose sha256 `tests/parity/UPSTREAM_SHA256` records, so moving
`tests/parity/UPSTREAM_VERSION` means recording the new wheel's digest in the same change, and a release the
record does not cover fails the run rather than being installed. The
window suite runs single-threaded because its scripted cases share one real window, which `tao` only permits
on the thread it treats as the main one, and because the cases that inspect `serve`'s temporary `mkslides-*`
directories must not see a directory a sibling case created. It is a convention rather than a correctness
requirement: every case builds into a temporary directory of its own, and the harness holds an exclusive
lock on the shared window for its whole run.

## Compatibility

The Python tool is the reference for everything this document does not state differently.
[`COMPATIBILITY.md`](COMPATIBILITY.md) is the deviation register: one entry per difference from upstream
`mkslides` 2.0.24 in a key name, a default, an option or the shape of the output, each with the chosen
behaviour and its justification. Where this contract and upstream disagree, this contract is authoritative and
every such difference belongs in that file; a difference that is not listed there is a defect, not a design
choice.

`tests/parity.rs` makes the comparison executable: it builds the same fixture with both tools and compares the
set of deck page paths, the Markdown embedded in each page and the theme names each page links, so an
accidental divergence fails the suite.

### What was compared, and where it was read

| Item | Value |
|------|-------|
| Version compared against | `2.0.24`, the latest release (published 2026-11-19) |
| Where the pin lives | `tests/parity/UPSTREAM_VERSION` — the single source of truth for the version, read by the harness rather than repeated in it |
| Where the wheel digest lives | `tests/parity/UPSTREAM_SHA256` — the sha256 of the wheel the harness installs, in `sha256sum` format: a digest, whitespace and a file name per row, one row per release, with blank lines and `#` comments ignored; the harness refuses any wheel whose digest is not the one recorded for it |
| How it is installed | `tests/parity/generate_upstream.sh` creates the virtualenv `target/parity/venv` with CPython 3.13 or newer (upstream 2.0.24 declares `requires-python >= 3.13`), downloads the pinned release into `target/parity/artifact`, verifies the single wheel it finds there against the digest recorded for that file, installs only that verified wheel into the venv and removes the artifact directory once the install succeeds |
| What the harness builds | the reference fixture copied into `target/parity/input/`, translated into upstream's front-matter schema and built by upstream into `target/parity/upstream`; `tests/parity.rs` then compares that build with the one this tool produces from the same fixture |
| Where the claims were read | the installed distribution inside `target/parity/venv`: `mkslides/__main__.py`, `config.py`, `constants.py`, `markupgenerator.py` and the packaged templates |
| Corroborating sources | the PyPI JSON metadata for 2.0.24, the GitHub release page for 2.0.24 and the upstream `README.md`; where a file is absent from the wheel, the upstream repository at `main` read on 2026-11-29, cited as `MartenBE/mkslides@main:<path>` |
| Read-only status | the upstream tree is reference material: nothing in this project writes to it, and the parity harness installs only into `target/parity/` |

### How each claim is verified, and what happens when a check disagrees

Every row of the register but two rests on a check run against the installed 2.0.24, never on recall, and the
checks are executable: the deviation-register stage of `tests/parity/generate_upstream.sh` reads the release it
has just installed and asserts each such row's upstream column against it. Each check prints one line on stderr
naming its row, and a contradiction fails the run quoting the row, the value recorded in the register and the
value the installed package actually gives. The two rows no upstream read settles are DR-20 and DR-24.
DR-20 records a pin this project holds for its own MSRV, and `cargo +1.85.0 build --locked` is what checks it.
DR-24 records what upstream's own build does with two producers of one site-relative path — the last writer
wins — and only a build of such an input shows that, never a read of the package; the row is checked from this
side instead, by the collision cases in `src/builder/mod.rs` and their end-to-end counterparts in
`tests/builder.rs`. DR-25 records a page-level decision this tool makes about the deck page's stylesheet set —
the extra `revealjs/dist/theme/fonts/league-gothic/league-gothic.css` link after the theme stylesheet. Its
upstream column is settled on every parity run by that stage's deck-stylesheet check, which reads the installed
package's `assets/templates/slideshow.html.jinja` and requires exactly one stylesheet link carrying the theme
variable and no `league-gothic` heading-face link of its own. The product half is checked from this side, by
`tests/builder.rs`'s `every_deck_page_links_the_league_gothic_face_sheet`, which asserts that link on a root
deck and on a nested deck, and by `tests/parity.rs`, whose `theme_stem` filter drops any sheet under
`theme/fonts/`, so the theme comparison still means exactly one reveal.js theme.

| Claim class | Check | If the check contradicts the register |
|-------------|-------|----------------------------------------|
| CLI surface and option defaults (DR-1, DR-9, DR-11, DR-12, DR-19; PA-2) | It calls `mkslides.__main__.get_input_path(None)` in a temporary directory holding both `slides/` and `docs/`, then only `docs/`, then neither, and reads that default out of `build --help`. It introspects the `build` and `serve` command objects for `-d/--site-dir` (`site`), `-a/--dev-addr` (`localhost:8000`), `-o/--open` and `--debounce-interval` (`1.0`), and runs `--help`, `build --help` and `serve --help` through `click.testing.CliRunner`. It checks `-v/--verbose` alongside `-V/--version` and `-h/--help`, reads `--version`'s three lines against `VERSION`, `REVEALJS_VERSION` and `HIGHLIGHTJS_THEMES_VERSION`, and reads `-s/--strict`'s help text. | The upstream column of the affected rows is corrected. The Rust CLI does not change: the request's CLI table is the contract. |
| Config keys and defaults (DR-2, DR-5, DR-6, DR-17, DR-18, DR-21, DR-22; PA-6) | It constructs the installed `Index`, `Slides`, `Config` and `Plugin` dataclasses: `index.title`, the three separator fields, the `revealjs` map, the empty `plugins` default, `Plugin`'s three fields, the seven upstream-only key fields, and `OmegaConf.merge` of a structured `Config` with an unknown key. | The upstream column is corrected; the contract is unchanged. |
| Front-matter keys (DR-7; PA-1) | It reads `FRONTMATTER_ALLOWED_KEYS` from the installed `config.py`. | The upstream column is corrected; the contract is unchanged. If 2.0.24 accepts a flat `theme`, the harness drops its translation step and the decks are compared directly. |
| Asset paths and payload version (DR-3, DR-4, DR-13, DR-23; PA-3, PA-4) | It reads `OUTPUT_ASSETS_DIRNAME`, `REVEALJS_VERSION` and `HIGHLIGHTJS_THEMES_VERSION` from the installed `constants.py`, and those two versions out of the installed `reveal.js/package.json` and `highlight.js/build/package.json`. It checks that `assets/reveal.js/dist/plugin/` holds `<name>.js` and `<name>.mjs` for all six plugins and that the packaged slideshow template links `dist/plugin/<name>.js`. It checks `markupgenerator.py` for the `reveal-js` and `highlight-js-themes` children of the assets directory and for an asset-copy destination taken from `self.md_root_path`. It checks that `constants.gather_themes` exists and that `REVEALJS_THEMES_LIST` and `HIGHLIGHTJS_THEMES_LIST` equal the `.css` stems of the installed theme directories. | The upstream column is corrected; the contract is unchanged. |
| Single-file output (DR-8; PA-5) | It checks the installed `markupgenerator.py` for `destination_path = self.output_directory_path / "index.html"` and for the `md_files[0].destination_path` reassignment. | The upstream column is corrected; the contract is unchanged. |
| Template variables and index links (DR-14, DR-15, DR-16) | It reads the packaged `index.html.jinja` and `slideshow.html.jinja` and asserts every variable each row names, plus the `?showNotes=true`, `?print-pdf` and `?print-pdf&showNotes=separate-page` link suffixes. | The upstream column is corrected; the contract is unchanged. |
| Preview transport (DR-10) | It checks that the installed `mkslides/serve.py` is built on `livereload`, a local HTTP server. | The upstream column is corrected; the contract is unchanged. The request's core objective and assumption A1 fix the Webview here. |
| Markdown rendering location (assumption A3) | It reads the packaged `slideshow.html.jinja`: a body embedded in `textarea data-template` with no server-rendered HTML means the browser renders it. | This is the one case where upstream outranks the request: server-side rendering upstream would force a Rust Markdown parser here, with a new dependency and a rendering contract to match. The check shows client-side rendering — the template embeds raw Markdown in `textarea data-template` — so no Rust Markdown parser exists in this crate. |
| Deck page KaTeX configuration (DR-26) | It reads the packaged `slideshow.html.jinja`: no `katex` option is set and the author's `revealjs` map is iterated into `Reveal.initialize`, which is what leaves the math plugin on its own CDN base. | The upstream column is corrected; the page's `katex.local` default stays, because a `math` deck cannot typeset offline without it (`NFR-3`, DR-22). |
| Custom template paths (DR-27) | It reads the loader the installed `constants.py` builds for a custom template, `FileSystemLoader(".")`, so a template name resolves from the process's current directory and never from the packaged templates. | The upstream column is corrected; the config-file-relative base stays, because it is the one base a build started from another directory can honour (`AAP` 0.4.4). |
| Favicon output path (DR-28) | It checks `markupgenerator.py` for the favicon's URL passthrough and for the link it takes from `self.output_directory_path / favicon`, the path the general non-Markdown copy leaves the file at. | The upstream column is corrected; the site-root copy stays, because the index page has no directory of its own to reach back from (`AAP` 0.4.4). |
| Deck page and site-path collisions (DR-24) | The collision cases in `src/builder/mod.rs` — `a_root_index_md_deck_is_refused_and_the_last_good_site_survives`, `a_single_file_path_named_index_md_is_refused_the_same_way`, `two_decks_that_map_to_one_page_are_refused_naming_both`, `an_asset_on_a_payload_path_warns_and_keeps_the_vendored_file` and `a_deck_on_a_payload_file_an_asset_on_a_page_and_a_favicon_collision_are_refused` — together with their end-to-end counterparts in `tests/builder.rs`, `a_deck_on_the_listing_page_is_refused_and_the_last_good_site_survives` and `two_decks_that_map_to_one_page_are_refused`. | A contradiction is a defect in the code, not a correction to the row: the refusals are the request's output layout (`FR-5`, `FR-7`, `FR-9`), `NFR-8` requires each to name what the user must change, and the row's upstream column records behaviour no check here re-reads. |
| Deck page stylesheet set (DR-25) | The deviation-register stage's deck-stylesheet check, which reads the installed package's `assets/templates/slideshow.html.jinja` and requires exactly one stylesheet `<link>` carrying the theme variable and no `league-gothic` heading-face link of its own; then, from this side, the `tests/builder.rs` case `every_deck_page_links_the_league_gothic_face_sheet`, which asserts the `<page-relative base>revealjs/dist/theme/fonts/league-gothic/league-gothic.css` link on a root deck and on a nested deck, and the `theme_stem` filter in `tests/parity.rs`, which drops any stylesheet under `theme/fonts/` so the theme comparison still means exactly one reveal.js theme. | A contradiction in the stage's check means the installed release's template changed, so the row's upstream column or the check that reads it is the thing to change, not the product; a contradiction in the `tests/builder.rs` case is a defect in the code, because the link is what makes a face a vendored theme names actually render. |
| `wry` and `tao` co-resolution (PA-7) | The `Check the wry/tao raw-window-handle resolution` step of `.github/workflows/ci.yml`, runnable locally as `cargo tree -i raw-window-handle --locked`, failing unless exactly one `raw-window-handle v` line appears and it lies in the 0.6 line. | Move to the nearest resolving pair and record the change in the register, in `Cargo.toml` and in the pin table, as one change. |

Every row of the table but two has a check the deviation-register stage performs on every parity run —
`PARITY_PYTHON="$(command -v python3)" cargo test --test parity --locked -- --ignored`, which the Ubuntu job in
`.github/workflows/ci.yml` runs — because the harness runs the stage against the release it has just installed.
The two the stage does not run are the collision row, whose cases live in the crate's own test targets, and the
pairing gate, whose check is the `cargo tree` step.

Apart from the Markdown row and the two rows checked from this side, a contradicting parity check
corrects the upstream column of the register and nothing else: AAP A2 makes the request's contract
authoritative, so the Rust implementation is never changed to follow upstream.

### What the parity comparison normalises

`tests/parity.rs` compares the Markdown each deck page embeds in `<textarea data-template>`. The comparison
itself normalises line endings and trailing whitespace and nothing else, as AAP 0.5.5 fixes; two steps that
belong to the page rather than to the deck happen while the body is extracted:

- **The page's own framing is removed when the body is extracted**, one blank line at each end, never more.
  Upstream's template writes a newline before the body and an indented `</textarea>` after it, and upstream's
  own front-matter parser has already stripped the deck body at both ends; the template here writes no
  framing, but the body it embeds still carries the deck file's terminating line break and, for a deck with
  front matter, the blank line that follows the closing delimiter. Removing that one line per side is what
  makes the two bodies comparable, and it is capped at one so that a deck which gained or lost a blank line
  beyond it still compares unequal. What no comparison against upstream can observe is a single leading blank
  line, because upstream's parser strips it; a second one is caught.
- **Character references are decoded before the comparison.** This product neutralises a `</textarea>` inside
  a deck by writing its `<` as `&lt;` (FR-6), while upstream emits the sequence unescaped, so without decoding
  the same Markdown would compare unequal on that one sequence; a named or numeric reference a template emits
  for a quote is decoded for the same reason.

Everything else stays outside the comparison, as the comparison scope states: the HTML is not compared byte
for byte, and neither are the index page's contents, the asset directory names, or anything reveal.js renders
in the browser.

### Build-tool and pairing notes

DR-20 records the dependencies held below their newest patch — `notify` 8.2.1 and the transitive
`time` 0.3.45, each because the next release of it requires Rust 1.88 — and
`notify-debouncer-full` 0.5.0 depends on `notify ^8.0.0`, so `notify` and its debouncer move
together as a single decision rather than two. The committed `Cargo.lock` carries the resolution
that builds on the declared MSRV, and it is re-checked on 1.85 whenever a pin changes; a pin is
never relaxed before the change is recorded in the register.

The window pair is `wry` 0.53.5 with `tao` 0.34.8. It resolves through a single
`raw-window-handle` 0.6 line — `raw-window-handle` 0.6.2 in the committed `Cargo.lock` — so the
request's nearest-pair contingency is not triggered. The gate is
`cargo tree -i raw-window-handle --locked` after resolution (AAP 0.5.4, PA-7); if it ever shows two
incompatible lines, the change is recorded in the register before the pins in `Cargo.toml` move.
