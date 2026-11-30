# Compatibility with upstream mkslides

This tool reimplements the user-facing contract of the Python `mkslides` reference implementation (github.com/MartenBE/mkslides) as a single Rust binary, and it deliberately differs from that reference in the places recorded below. Where this document and upstream disagree, the contract stated here is the one the Rust tool implements. Anything not listed here is intended to match upstream; a difference that is not listed is a defect, not a design choice.

## Provenance and how to re-verify

| Item | Value |
|------|-------|
| Version compared against | `2.0.24`, the latest release (published 2026-11-19) |
| Where the pin lives | `tests/parity/UPSTREAM_VERSION` — the single source of truth for the version, read by the harness rather than repeated in it |
| How it is installed | `tests/parity/generate_upstream.sh` creates the virtualenv `target/parity/venv` with CPython 3.13 or newer (upstream 2.0.24 declares `requires-python >= 3.13`) and installs the pinned release into it |
| What the harness builds | the reference fixture copied into `target/parity/input/`, translated into upstream's front-matter schema and built by upstream into `target/parity/upstream`; `tests/parity.rs` then compares that build with the one this tool produces from the same fixture |
| Where the claims were read | the installed distribution inside `target/parity/venv`: `mkslides/__main__.py`, `config.py`, `constants.py`, `markupgenerator.py` and the packaged templates |
| Corroborating sources | the PyPI JSON metadata for 2.0.24, the GitHub release page for 2.0.24 and the upstream `README.md`; where a file is absent from the wheel, the upstream repository at `main`, cited as `MartenBE/mkslides@main:<path>` |
| Read-only status | the upstream tree is reference material: nothing in this project writes to it, and the parity harness installs only into `target/parity/` |

## Deviation register

One row per difference. Rows are never merged, and a behaviour identical upstream gets no row.

| ID | Area | Upstream 2.0.24 | This product | Justification |
|----|------|-----------------|--------------|---------------|
| DR-1 | Default `PATH` | `slides/`, then `docs/`, else an error | The current working directory | The request's CLI table. A missing `PATH` is also the request's "no Markdown files" case rather than an error, because a `mkslides.yml`-driven site lives in the directory itself. |
| DR-2 | `index.title` default | `Index` | `Slides` | The request's config table. |
| DR-3 | reveal.js payload | 6.0.2, plus the full highlight.js 11.12.0 theme set | 5.2.1, with `monokai` and `zenburn` only | The request pins 5.2.1 exactly and names the plugins to bundle; the version marker is `vendor/revealjs/package.json`. |
| DR-4 | Plugin script paths and JavaScript globals | `dist/plugin/<name>.js` and `.mjs` module builds | `plugin/<name>/<name>.js` UMD builds defining `RevealMarkdown`, `RevealHighlight`, `RevealNotes`, `RevealSearch`, `RevealZoom` and `RevealMath` | Direct consequence of DR-3: 5.2.1 has no `dist/plugin/` directory, so upstream's own template paths would 404 against this payload. The mapping is `src/config/schema.rs`, the emitted links are `templates/slide.html.j2`. |
| DR-5 | `plugins` shape and default | A list of `{name, extra_css, extra_javascript}` objects, default `[]` | A list of strings drawn from the fixed allowlist `markdown`, `highlight`, `notes`, `search`, `zoom`, `math`, default `[markdown, highlight, notes]` | The request's config table, which also makes a name outside the allowlist an error (`D-7`) instead of a passthrough. |
| DR-6 | Separator defaults | All three `null`; the `data-separator*` attributes are omitted so reveal.js's own defaults apply, which leaves the vertical separator disabled | Explicit regex defaults `^\r?\n---\r?\n$`, `^\r?\n--\r?\n$` and `^Notes?:`, emitted on every deck page | The request's config table. The behavioural consequence — vertical `--` splitting works out of the box — is a deliberate improvement over upstream. |
| DR-7 | Front matter keys | `slides`, `revealjs` and `plugins` only (`FRONTMATTER_ALLOWED_KEYS`) | `title`, `theme`, `highlight_theme`, `revealjs`, `separator`, `separator_vertical` and `separator_notes` | The request's front-matter table. Operational consequence: a deck written for upstream must move `slides.theme` to `theme`, and `tests/parity/generate_upstream.sh` performs exactly that translation, failing loudly — naming the key and its line — on a key it does not know. |
| DR-8 | Single-file `PATH` output | Always `index.html` | `<name>.html`, plus `index.html` as the listing page | The request's output-layout rule; a single-file build therefore no longer overwrites the index page. |
| DR-9 | `serve` options | `-a/--dev-addr` (default `localhost:8000`), `-o/--open` and `--debounce-interval` (default 1.0 s) | None of the three; `--no-reload` added; the debounce fixed at 200 ms | The request puts HTTP serving out of scope and replaces the browser with the Webview; 200 ms is the request's hot-reload rule. The option set is `src/cli.rs`. |
| DR-10 | Preview transport | A local HTTP server on `localhost:8000`, opened in the user's browser | A native Webview window over the `mkslides` custom protocol, with no listening socket | The request's core objective and assumption A1. |
| DR-11 | Global options | `-v/--verbose` in addition to `-V/--version` and `-h/--help` | `--version` and `--help` only | The request names only those two; `-v` would need a logging stack the request does not list. |
| DR-12 | `--version` output shape | Three lines: the `mkslides`, `reveal.js` and `highlight.js themes` versions | One line, `mkslides <crate version>` | `clap`'s version output, and the request specifies no content. The reveal.js version is recorded in `vendor/revealjs/package.json` and in this file instead. |
| DR-13 | Asset directory | `<site>/mkslides-assets/reveal-js` and `<site>/mkslides-assets/highlight-js-themes` (`OUTPUT_ASSETS_DIRNAME`) | `<site>/revealjs/`, with `dist/theme/` and `plugin/highlight/` inside it | The request's output layout, which defines `slides.theme` and `slides.highlight_theme` as names under `revealjs/dist/theme/` and `revealjs/plugin/highlight/`. The tree written there is `src/assets.rs`. |
| DR-14 | Index template variables | `title`, `favicon`, `theme`, `navtree`, `build_datetime` and `enable_footer` | `title`, `favicon`, `base` and `slideshows`, a list of `{title, url, path}` in discovery order | The request's template-variable table; a user template written for upstream must be rewritten. The default is `templates/index.html.j2`. This is also where the index page's link set changes. |
| DR-15 | Deck template variables | `favicon`, `theme`, `highlight_theme`, `title`, `revealjs_path`, `markdown_data_options`, `markdown`, `revealjs_config` and `plugins` | `title`, `theme`, `highlight_theme`, `favicon`, `base`, `plugins` (`{name, script, support_styles, support_scripts}`), `revealjs_config`, `markdown`, `separator`, `separator_vertical`, `separator_notes` and `live` | The request's template-variable table; this is the variable set `templates/slide.html.j2` consumes. |
| DR-16 | Index page links | Per deck: slides, slides with notes, PDF, and PDF with notes | One link per deck | The request's index contract is `{title, url, path}`. `?showNotes=true` and `?print-pdf` still work at runtime because reveal.js implements them, so only the pre-built links are gone. |
| DR-17 | Unknown config key | A hard error: the structured-config merge rejects unknown keys | A warning naming the key (`D-5`), an error only under `--strict` | The request's config rule; warnings keep a configuration shared with a newer upstream usable. |
| DR-18 | Unsupported upstream keys | `index.favicon`, `index.theme`, `index.nav`, `index.enable_footer`, `slides.charset`, `slides.preprocess_script` and `slides.title` are supported | Not modelled; each is reported by `D-5` as an unknown config key | The request's config table is exhaustive, and reporting them keeps the omission visible rather than silent. |
| DR-19 | Strict-mode escalations | `--strict` escalates failures only for unresolvable relative links | Escalates every warning except `D-17` (watcher unavailable) | The request's stricter definition, less the one exemption AAP 0.4.8 justifies: under `serve` a preview without hot reload is still useful, while a preview that refuses to open is not. |
| DR-20 | Build-tool pin | The latest patch of each dependency | `notify` pinned to 8.2.1, because 8.2.2 requires Rust 1.88, above the declared MSRV of 1.85 | Keeps `rust-version = "1.85"` in `Cargo.toml` truthful. |
| DR-21 | `revealjs` default | `{history: true, slideNumber: "c/t"}` | `{history: true}` and nothing else | The request's config table. `history` is kept because a reload must preserve the current slide; `slideNumber` is a presentation choice the user can set under `revealjs` in the config or in a deck's front matter. |
| DR-22 | `plugins` entry shape | `{name, extra_css, extra_javascript}` — arbitrary user-supplied assets per plugin | `{name, script, support_styles, support_scripts}`, where the support lists come from the built-in plugin mapping and are non-empty only for `math`, which needs the vendored KaTeX library and stylesheet | The request's `{name, script}` cannot express the typesetter the reveal.js math plugin delegates to; 5.2.1's `plugin/math/katex.js` is an ES module that cannot be loaded from a classic `<script>` tag; upstream's arbitrary-asset hook is out of scope, so the two lists are fixed by the mapping rather than user-supplied. The vendored build the lists name is marked in `vendor/katex/package.json`. |
| DR-23 | Assets outside the source root | Resolves every referenced asset against the source root and copies what it can | Warns (`D-11`) and skips the asset; under `--strict` the run exits 1 | The copy destination would fall outside the site directory the tool owns, so the asset would land outside the tree the protocol serves — a place the user never asked this tool to write to. |

## Defaults audit

No default escapes this register. `index.title` is DR-2. The `revealjs` map is DR-21. `slides.theme` (`black`) and `slides.highlight_theme` (`monokai`) are identical upstream and therefore need no entry. `slides.title` and the other upstream-only keys are DR-18. `plugins` is DR-5.

## How each claim is verified, and what happens when a check disagrees

Every row above rests on a check run against the installed 2.0.24, never on recall.

| Claim class | Check | If the check contradicts this document |
|-------------|-------|----------------------------------------|
| CLI surface and option defaults (DR-1, DR-9, DR-11, DR-12) | `mkslides --help`, `mkslides build --help` and `mkslides serve --help` from `target/parity/venv` | The upstream column of the affected rows is corrected. The Rust CLI does not change: the request's CLI table is the contract. |
| Config keys and defaults (DR-2, DR-5, DR-6, DR-17, DR-18) | Reading `mkslides/config.py` in the installed package | The upstream column is corrected; the contract is unchanged. |
| Front-matter keys (DR-7) | Reading `FRONTMATTER_ALLOWED_KEYS` and the merge path in the installed `config.py` and `markupgenerator.py` | The upstream column is corrected; the contract is unchanged. If 2.0.24 accepts a flat `theme`, the harness drops its translation step and the decks are compared directly. |
| Asset paths and payload version (DR-3, DR-13) | Reading `constants.py` (`OUTPUT_ASSETS_DIRNAME`, `REVEALJS_VERSION`) and the `reveal.js/package.json` inside the installed package | The upstream column is corrected; the contract is unchanged. |
| Single-file output (DR-8) | Reading the destination assignment for the one-file case in `markupgenerator.py` | The upstream column is corrected; the contract is unchanged. |
| Markdown rendering location (assumption A3) | Reading the packaged `slideshow.html.jinja`: a body embedded in `textarea data-template` with no server-rendered HTML means the browser renders it | This is the one case where upstream outranks the request: server-side rendering upstream would force a Rust Markdown parser here, with a new dependency and a rendering contract to match. The check shows client-side rendering — the template embeds raw Markdown in `textarea data-template` — so no Rust Markdown parser exists in this crate. |
| `wry` and `tao` co-resolution (PA-7) | `cargo tree -i raw-window-handle` after resolution, expecting a single 0.6 line reachable from both | Move to the nearest resolving pair and record the change here, in `Cargo.toml` and in the pin table, as one change. |

Apart from the Markdown row, a contradicting check corrects the upstream column of this document and nothing else: AAP A2 makes the request's contract authoritative, so the Rust implementation is never changed to follow upstream.

## Build-tool and pairing notes

DR-20 records the one dependency held below its newest patch, and `notify-debouncer-full` 0.5.0 depends on `notify ^8.0.0`, so the two move together as a single decision rather than two. The committed `Cargo.lock` carries the resolution that builds on the declared MSRV, and it is re-checked on 1.85 whenever a pin changes; a pin is never relaxed before the change is recorded here.

The window pair is `wry` 0.53.5 with `tao` 0.34.8. It resolves through a single `raw-window-handle` 0.6 line — `raw-window-handle` 0.6.2 in the committed `Cargo.lock` — so the request's nearest-pair contingency is not triggered. The gate is `cargo tree -i raw-window-handle` after resolution (AAP 0.5.4, PA-7); if it ever shows two incompatible lines, the change is recorded here before the pins in `Cargo.toml` move.
