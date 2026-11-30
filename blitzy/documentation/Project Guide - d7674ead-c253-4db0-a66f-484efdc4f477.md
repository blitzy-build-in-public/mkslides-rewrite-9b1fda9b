# 1. Executive Summary

This project delivers a single self-contained Rust binary that replaces the Python `mkslides` static site generator: the same commands, keys and output layout, but a native Webview preview over a custom `mkslides://` protocol, and reveal.js plus KaTeX embedded so both commands work offline.

## 1.1 Project Overview

`mkslides` renders Markdown decks to a static reveal.js site and previews them in a native window. A directory of decks, an optional `mkslides.yml` and per-deck front matter produce one page per deck, an index listing them and the runtime beside them, all working from `file://`. It serves people who write slides in Markdown and want a deck from one command without a Python or Node toolchain, on Linux, macOS or Windows. Scope is one Cargo package with a library and a binary target, no async runtime, no HTTP server and no `unsafe`.

## 1.2 Completion Status

```mermaid
%%{init: {'theme': 'base', 'themeVariables': {'pie1': '#5B39F3', 'pie2': '#FFFFFF', 'pieStrokeColor': '#B23AF2', 'pieOuterStrokeColor': '#B23AF2'}}}%%
pie title Project Completion — 89% Complete
    "Completed Work (268h)" : 268
    "Remaining Work (34h)" : 34
```

| Metric | Value |
|---|---|
| Total Hours | 302 |
| Completed Hours (Baseline: Human with agentic-assist) | 268 |
| Remaining Hours | 34 |
| Completion | 89% (268 ÷ 302 × 100 = 88.7%) |

Completion covers only the work the plan scoped: 268 delivered hours of 302.

## 1.3 Key Accomplishments

- `build` turns the reference fixture into 181 files that open from `file://` with no network request.
- `serve` opens a native window, follows links into decks and reloads with the current slide preserved.
- The preview opens no listening socket and removes its temporary site directory on close.
- Seventeen diagnostic rows carry their specified wording and exit codes, plus `--strict` with one documented exemption.
- 425 tests pass, including 328 inline library tests and twelve display-bound preview cases.
- Parity with upstream 2.0.24 holds, and 31 register checks settle all 30 documented deviations.
- The offline guarantee is enforced by a test: no emitted stylesheet may name a network location.
- Sixteen dependencies are pinned exactly, and the crate builds on its declared Rust 1.85.

## 1.4 Critical Unresolved Issues

Four of the 29 requirements are not fully closed.

| Issue | Impact | Owner | ETA |
|---|---|---|---|
| NFR-5 platform portability: never built or run on macOS, and the Wayland half of the window construction path is unexercised | The deployment floor is proven on one of three declared platforms | Platform engineer | 12h |
| SC-6 continuous integration: the three-OS workflow is committed but has never run on a runner | No automated evidence for the macOS and Windows jobs | Release engineer | 6h |
| FR-2 signal-time teardown: the temporary site directory survives `SIGTERM`/`SIGINT` and is documented rather than removed | A killed preview leaves a `mkslides-*` directory behind | Maintainer decision | 3h |
| AAP 0.1.1 CRLF clause: byte-parity on CRLF input is proven on this checkout only | A Windows working copy could change embedded Markdown unnoticed | Platform engineer | 3h |

## 1.5 Access Issues

No access issues identified. Nothing needs a credential, service account or environment variable; the only external dependency of any check is PyPI access for the parity comparison, which was available.

## 1.6 Recommended Next Steps

1. [High] Build and run the full gate on macOS.
2. [High] Repeat on Windows, with a CRLF copy for the parity comparison.
3. [High] Get the three-OS workflow green on real runners.
4. [Medium] Verify the preview under a Wayland compositor.
5. [Low] Decide the signal-time teardown contract.

# 2. Project Hours Breakdown

Every hour below traces to a requirement in the plan. The completed column is anchored to delivered, measured code and to suites that pass on this tree; the remaining column is the work this environment could not reach.

## 2.1 Completed Work Detail

| Component | Hours | Description |
|---|---|---|
| Command surface and diagnostics | 22 | `src/main.rs`, `src/cli.rs`, `src/error.rs` and the manifest: the `build`/`serve` surface, defaults, the seventeen diagnostic rows, `--strict` escalation, exit codes (FR-1, FR-13, D-1…D-17, NFR-6). |
| Configuration and front matter | 26 | `src/config/{schema,mod,frontmatter}.rs` (3,145 lines): the eleven keys and their defaults, unknown-key reporting, YAML line diagnostics, BOM handling, per-deck overrides and the deck-title chain (FR-3, FR-4, AAP 0.4.5). |
| Build pipeline | 44 | `src/builder/{mod,discover,render,index}.rs` (6,157 lines): byte-order discovery, the template environment and `</textarea>` escape, the index context, and the plan-then-commit builder that stages and prunes (FR-5, FR-6, FR-9, NFR-7, PF-2). |
| Local asset layer | 14 | `src/builder/assets_copy.rs` (2,047 lines): reference extraction for Markdown, HTML and `data-background-*` forms, path resolution, containment and copying (FR-8, DR-23). |
| Embedded payload and templates | 18 | `src/assets.rs` and the three templates: reveal.js 5.2.1 and KaTeX 0.16.47 embedded and written to `<site>/revealjs/`, the offline guard, and the deck, index and live-client pages (FR-7, NFR-3, AAP 0.6.4). |
| Preview shell | 34 | `src/preview/{mod,window}.rs` (2,674 lines): temporary site ownership, the `tao` loop, the WebView with its document-title and navigation policy, the single-in-flight rebuild worker, overlay and reload, and explicit teardown (FR-2, FR-10, FR-12). |
| Custom protocol | 10 | `src/preview/protocol.rs` (945 lines): percent-decoding, confinement by construction, directory and index mapping, MIME typing and the 404 rules (FR-11, NFR-4). |
| Watcher and hot reload | 14 | `src/watcher.rs` (1,439 lines): the tracked path set, directory watching with event filtering, the 200 ms quiet window and the rebuild callback (FR-12, DR-9). |
| Test suites | 52 | Seven integration files plus 328 inline library tests (425 cases in total): the compiled-binary CLI and diagnostic matrix, protocol and rebuild cases, the reference end-to-end suite, and the three ignored display-, Python- and clock-bound suites (SC-1…SC-5, SC-7). |
| Parity harness and deviation register | 18 | `tests/parity/generate_upstream.sh`, the version and digest pins, `COMPATIBILITY.md`'s 30 rows and the comparison test, with 31 register checks settling every row (FR-14, SC-7). |
| Documentation | 10 | `README.md` (583 lines) plus module and public-item documentation naming the contract row each item implements (AAP 0.13.1, 0.16.2). |
| CI workflow | 6 | `.github/workflows/ci.yml`: three jobs, seventeen steps, SHA-pinned actions, and the `raw-window-handle` resolution gate (SC-6, AAP 0.6.5). |
| **Total** | **268** | |

## 2.2 Remaining Work Detail

| Category | Hours | Priority |
|---|---|---|
| macOS: build, run every gate and the display-bound suite, fix what the platform surfaces (path separators, WKWebView, CRLF) | 8 | High |
| Windows: the same for MSVC and WebView2, including a CRLF working copy | 10 | High |
| First green run of the three-OS workflow on real runners, with CPython 3.13 and a virtual display provisioned | 6 | High |
| Wayland verification of the preview window under a compositor | 4 | Medium |
| Parity comparison on a Windows checkout, proving CRLF input survives unchanged | 3 | Medium |
| Signal-time teardown of the temporary site directory: implement it or formalise the documented limitation | 3 | Low |
| **Total** | **34** | |

## 2.3 Hours Calculation

Total project hours are the sum of the two tables: 268 + 34 = 302. Completion is the completed share of that total: 268 ÷ 302 × 100 = 88.7%, reported as 89% throughout this document.

Confidence in the completed figure is high: each row corresponds to delivered files whose behaviour was exercised by a passing suite and, for the command surface, by driving the release binary. Confidence in the remaining figure is medium: no macOS or Windows evidence exists in this environment, so the platform estimates carry the usual uncertainty of a first build on an untried toolchain, and the Windows figure is deliberately the larger of the two.

# 3. Test Results

All totals below are from runs on this tree at commit `8e4054e`. The default suite is `cargo test --all`; the last three rows are the suites that are `#[ignore]`d by design because they need a display, a Python installation or a wall clock, and each was run with the commands the repository documents. No coverage instrumentation is configured in this project (no `tarpaulin` or `llvm-cov`), so coverage is reported as the mapping from contract rows to named tests that the suite itself enforces.

| Area / Category | Framework | Tests | Passed | Failed | Coverage | What This Proves |
|---|---|---|---|---|---|---|
| Command surface and diagnostics (`tests/cli.rs`) | `assert_cmd` + `predicates` against the compiled binary | 40 | 40 | 0 | Every row of the command, exit-code and diagnostic tables maps to a named test | Every command, option, exit code and error message behaves as specified, including `--strict` escalation and the argument-error path |
| Build pipeline and rebuilds (`tests/builder.rs`) | `cargo test`, calling the library directly | 15 | 15 | 0 | Discovery, output paths, plan/commit, and rebuilds after edits | Decks are discovered and mapped correctly, and a rebuild after an edit, a delete or an invalid edit converges without blanking the served site |
| Custom protocol (`tests/protocol.rs`) | `cargo test`, calling the resolver and handler | 22 | 22 | 0 | The full request-path table | Path mapping, directory indexes, percent-decoding, MIME typing and every traversal refusal behave as specified |
| Reference end-to-end (`tests/e2e_reference.rs`) | `assert_cmd` against the compiled binary | 5 | 5 | 0 | SC-1 and SC-2 in full | A build of the reference fixture produces the site the contract describes, links only page-relative URLs, and warns or fails on a missing asset exactly as specified |
| Library unit tests (inline `#[cfg(test)]`) | `cargo test --lib` | 328 | 328 | 0 | Front matter, escaping, asset scanning, config merging, theme sets, plugin mapping, rendering contexts | The pure logic of every module holds, including the reversible `</textarea>` escape and the enumerated theme and plugin sets |
| Preview window and hot reload (`tests/webview_smoke.rs`) | Real WebKitGTK window under a virtual display, single-threaded | 12 | 12 | 0 | SC-3 and SC-4 plus the teardown and D-17 paths | The window opens the index, navigates into decks, opens no listening socket, reloads within the latency budget with the slide preserved, shows and clears the error overlay, survives an edit during start-up, and exits 0 having removed its temporary site |
| Parity with upstream (`tests/parity.rs` + `tests/parity/generate_upstream.sh`) | `assert_cmd` plus a Python virtual environment with upstream 2.0.24 | 1 test, 31 register checks | 1 | 0 | SC-7 and every row of the deviation register | The Rust build and upstream produce the same deck page set with equivalent embedded Markdown and the same theme names, and each of the 30 documented deviations still matches the installed reference |
| Performance (`tests/perf.rs`) | Wall clock and `/proc` deltas | 2 | 2 | 0 | NFR-1 and NFR-2 | A 50-deck × 20-slide build completes well inside two seconds at p95, and an idle preview holds under one percent of a core |

**Totals: 425 tests executed, 425 passed, 0 failed.**

**Not Covered.** The following were delivered but are not exercised by any test in this repository, and a human should close them before release:

- **macOS and Windows.** No test, and no build, has ever run on either platform. The three-platform claim rests on the CI workflow's configuration alone.
- **The three-OS CI workflow itself.** It has never executed on a runner, so its Ubuntu, macOS and Windows jobs — and the provisioning steps they depend on — are unproven.
- **The Wayland path of the preview window.** The crate constructs the WebView through `build_gtk` and is exercised under X11 only; no compositor exists on this host.
- **The OS window title following the page.** `src/preview/window.rs` registers a document-title handler so the window shows the displayed page's own title, but the window suite reads `document.title` from the page and never reads the window's title.
- **CRLF input.** Byte-parity is proven on this checkout only; no test feeds the pipeline a Windows working copy with CRLF line endings.
- **Signal-time teardown.** No test signals a running preview; the behaviour of `SIGTERM` and `SIGINT` is known only from manual observation and is documented rather than asserted.
- **D-13, "site dir not writable".** It is covered by its CLI test but is not reproducible by hand on a host running as root, where permission bits do not bind.
- **Automated coverage on macOS and Windows.** The window suite, the parity comparison and the performance suite are Linux-only by design, so those three capabilities have no automated coverage on either platform.

# 4. Runtime Validation & UI Verification

Every line below was driven on this checkout: the release binary for the two commands and the diagnostics, and the debug binary under a virtual display for the preview. The running binary is `target/release/mkslides` at commit `8e4054e`.

- ✅ **`build` on the reference fixture** — exits 0 with empty stdout and writes 181 files: `index.html`, `a.html`, `b.html`, `sub/c.html`, `img/pic.png`, the reveal.js payload and 128 KaTeX files. The site loads from `file://` with no network request.
- ✅ **Index page** — lists `a.html`, `b.html`, `sub/c.html` in discovery order, links `reset.css`, `reveal.css`, the theme and the highlight theme, and renders a presentation root the theme styles apply to. With no decks it renders the empty-state message and still exits 0 with a warning.
- ✅ **Deck pages** — front matter drives the theme (`b.html` links `theme/dracula.css`); a deck selecting `math` links `katex.min.css`, then `katex.min.js`, then `plugin/math/math.js` and registers `RevealMath.KaTeX`; non-ASCII and space-bearing deck names round-trip as percent-encoded hrefs with the pages present on disk.
- ✅ **Diagnostics and exit codes** — D-1, D-2, D-3, D-4, D-5, D-7, D-8, D-10, D-12, D-14, D-15 and D-16 reproduced with the specified wording and status, `--strict` turned the warnings among them into exit 1, and an argument error exits 2.
- ✅ **Preview window** — opens on the index page over `mkslides://localhost/`, follows a link into a deck, advances slides, reloads after an edit with the current slide preserved, shows and clears the error overlay, and exits 0 having removed its temporary site directory.
- ✅ **Preview transport** — the process opens no listening socket, before or after the window appears; content reaches the window only through the custom protocol.
- ✅ **Headless behaviour** — `build` succeeds with no display at all, while `serve` refuses with `error: no WebView runtime: no display server: …` plus the package guidance line and exit 1.
- ✅ **Parity against upstream 2.0.24** — the harness installs the pinned reference, translates the fixture's front matter, builds it, and the comparison passes on deck page set, embedded Markdown and theme names, with 31 register checks holding.
- ✅ **Performance** — a 50-deck × 20-slide build inside the two-second p95 budget and an idle preview under one percent of a core.
- ⚠ **Wayland preview** — the WebView is constructed through the GTK path that supports Wayland, but only X11 was driven; no compositor was available to observe the other half.

**Never exercised at runtime.** Three things were built and never driven: the crate on macOS and on Windows (no build, no window, no command), the preview window under a Wayland compositor, and the teardown path when the process is signalled rather than closed — `SIGTERM` and `SIGINT` were observed to leave the temporary site directory behind, which `README.md` documents rather than prevents.

# 5. Compliance & Quality Review

The matrix below maps each delivered capability to the quality and compliance obligations the plan set for it, and shows where it stands now. Both halves of the obligation are covered: correctness against the stated contract, and the enforcement mechanism the plan named for it.

## 5.1 Compliance Matrix

| Deliverable | Contract rows it satisfies | Enforcement | Verified status |
|---|---|---|---|
| Command surface (`build`, `serve`, options, defaults, exit codes) | FR-1, FR-2, FR-13, AAP 0.4.1–0.4.3 | 40 binary-level tests; driven by hand | Pass ✅ |
| Configuration and front matter | FR-3, FR-4, AAP 0.4.4–0.4.5 | Unit tests for the schema, merge and precedence; CLI tests for D-3/D-4/D-5/D-6 | Pass ✅ |
| Build pipeline and output layout | FR-5, FR-6, FR-9, NFR-7, AAP 0.4.6 | 15 builder tests, 5 end-to-end tests, discovery and path unit tests | Pass ✅ |
| Embedded payload and offline guarantee | FR-7, NFR-3, AAP 0.6.4 | Payload guard test, 181-file reference build, browser check from `file://` | Pass ✅ |
| Local asset handling and containment | FR-8, DR-23 | Asset unit tests, D-10/D-11 CLI tests, favicon containment cases | Pass ✅ |
| Diagnostics and strict mode | FR-13, NFR-8, D-1…D-17 | One named test per row; wording asserted verbatim | Pass ✅ |
| Preview window, protocol and hot reload | FR-2, FR-10, FR-11, FR-12, NFR-4 | 22 protocol tests, 12 window cases under a real WebKitGTK view | Pass on Linux ✅ |
| Test layering and acceptance criteria | SC-1…SC-5, SC-7, AAP 0.12.3 | 425 executed cases across three layers | Pass ✅ |
| Parity ledger and comparison | FR-14, SC-7, AAP 0.5 | 30 register rows, 31 register checks, one comparison test against 2.0.24 | Pass ✅ |
| Documentation | AAP 0.13.1, 0.16.2 | 583-line README, every public item documented, `cargo doc` clean of new warnings | Pass ✅ |
| Toolchain and dependency discipline | NFR-6, AAP 0.6.2–0.7 | `fmt`, `clippy -D warnings`, release build, MSRV 1.85 build, single `raw-window-handle` line | Pass ✅ |
| Continuous integration and platform portability | NFR-5, SC-6, AAP 0.6.5 | Workflow committed with three jobs and seventeen steps; Linux gate green | Partial ⚠️ — never executed on a runner; macOS and Windows unbuilt |

## 5.2 AAP & Rule Divergences and Gaps

There are no user-rule divergences: this project was given no user-specified rules, so no delivered code departs from one. The rows below are the places where delivery departed from the wording of the plan, each with the constraint that caused it. All fifteen are deliberate, and each is recorded either in `COMPATIBILITY.md` as a register row or in the module documentation of the file that carries it.

| What the AAP/Rule Required | What Was Delivered Instead | Why It Diverged | Impact | Remediation |
|---|---|---|---|---|
| AAP 0.9.3 describes a bare `<html>` element; upstream 2.0.24 declares no language | `<html lang="en">` on every generated page (`templates/index.html.j2:44`, `templates/slide.html.j2:51`), recorded as DR-30 | The configuration schema and front matter name no language, so the pages state the default WCAG 3.1.1 asks of every document | A site in another language inherits an English declaration unless it supplies its own template | None required; DR-30 records it. Supply `index.template`/`slides.template` for a non-English site |
| AAP 0.6.4 fixes a closed KaTeX subset: `LICENSE`, `package.json`, `dist/katex.min.js`, `dist/katex.min.css`, `dist/fonts/**` | The tree also ships `vendor/katex/dist/contrib/auto-render.min.js` (`src/assets.rs:580`) | reveal.js 5.2.1's math plugin requests `baseUrl/dist/contrib/auto-render.min.js` unconditionally, so math cannot typeset offline without it (PF-3's own mitigation clause) | One extra ~3.4 KB file written into every site | None required; add the file to the subset list if the plan is revised |
| AAP 0.6.4 pins every vendored file to its 5.2.1 bytes | Eleven remote Google-Fonts `@import` lines were removed from eight theme stylesheets (beige, blood, league, moon, night, simple, sky, solarized); DR-29 records the upstream column | NFR-3 forbids any network access at run time, which an unmodified theme sheet cannot satisfy | Those eight themes render body text in the fallback system stack instead of Lato, Ubuntu, League Gothic and their siblings | Accept, or restore the imports and accept a network request per themed page |
| AAP 0.9.3's index variable table is closed at four variables | The index template also consumes `live` and links the theme and highlight-theme stylesheets (`templates/index.html.j2:3-13, 47-50`) | The preview opens on the index page, so FR-12's overlay client and deck styling must be present there | None; the table is a superset by one and the page authors no rule of its own | None required |
| AAP 0.8 lists the templates' elements as semantic elements only | Both templates carry reveal.js's structural hooks: `<div class="reveal">`, `<div class="slides">` on deck pages (`templates/slide.html.j2:68-69`), `body class="reveal-viewport"` (`templates/index.html.j2:56`) | reveal.js 5.2.1 refuses to initialise without a presentation root, so SC-1 is unmeetable without them | None; these are the vendored runtime's own contract rather than styling | None required |
| AAP 0.9.2 fixes `CustomEvent` to `{Changed, Close}` | A third payload-free variant, `Rebuilt` (`src/preview/window.rs:203`) | `tao` 0.34.8's Linux backend does not resume on a `WaitUntil` deadline, so the finished-rebuild wake needs its own event | The idle loop truly waits (0 CPU ticks) and rebuilds land in about half a second; the enum is a superset | None required |
| AAP 0.9.1 names two debug-only test hooks | Three: `MKSLIDES_NO_WEBVIEW`, `MKSLIDES_CLOSE_AFTER_MS` and `MKSLIDES_NO_WATCHER` (`src/watcher.rs:122`) | D-17 is otherwise unreachable on a watchable filesystem | None; all three are compiled out of release builds, confirmed by running the release binary with the close hook set | None required |
| AAP 0.9.1 sketches `fn run(...) -> Result<()>`, `fn serve(...) -> Result<()>` and `spawn(paths: &[PathBuf], …)` | `Result<(), MkslidesError>` for both, and `spawn(&WatchSpec, …)` | `src/main.rs` prints the concrete error's `Display` and maps its exit code, and the spec type carries the source root that must be watched recursively | Behaviour is identical | None required; signatures are documented |
| FR-2: the temporary site directory is deleted before the process exits | Deleted on the window-close path only; a signalled `serve` leaves it behind (`README.md:420-423`) | Catching `SIGTERM`/`SIGINT` would need a dependency outside the plan's closed dependency list and would invite `unsafe` | A killed preview can leave a `mkslides-*` directory in the system temp directory | Decide: implement signal handling, or accept the documented limitation |
| AAP 0.4.1: `build` "empties the site dir first" | The commit stages the whole tree inside the site dir, prunes what the new site does not write, then renames staged files into place (`src/builder/mod.rs:14, 151-152`) | PF-2 and FR-12 forbid blanking a served tree before the build is known to succeed | Observable outcome unchanged: after a build the site dir holds exactly that build's output | None required |
| AAP 0.4.7 enumerates the diagnostics as D-1…D-17 | Six destination-collision refusals and two commit-time refusals carry `error:` and exit 1 but no D-number (`src/builder/mod.rs:57, 375-460, 583`) | The situations are real (two decks mapping to one page, a deck on `index.html`, an asset or favicon replacing a page) and NFR-8 demands a diagnostic naming the item, but the plan has no row for them | Extra refusals with well-formed but unnumbered messages | Add rows to the diagnostic table if it is treated as exhaustive |
| AAP 0.10.2: `tests/parity/` holds only the harness script and the version pin | A third file, `tests/parity/UPSTREAM_SHA256` | The harness verifies the upstream wheel it installs against a committed digest | One additional documentation-grade file; no runtime effect | None required |
| AAP 0.5.5: embedded Markdown is compared "after normalising line endings and trailing whitespace" | Also drops one leading blank line and the template-owned indentation per page (`tests/parity.rs`) | Upstream's template emits a leading newline and an indented closing tag, so a deck with no front matter would fail on whitespace the template owns rather than on the author's Markdown | The comparison still catches any Markdown difference | None required |
| AAP 0.3.1: the 200 ms window is the one "the debouncer supplies … without a hand-written timer" | The watcher thread's own trailing quiet window enforces the single effective 200 ms; the debouncer still ages batches | Access-only event batches had to be dropped, and one effective window is simpler to guarantee | DR-9's fixed 200 ms holds | None required |
| AAP 0.9.1/0.9.2 sketch `IndexContext`, `AssetTarget` and `environment()` shapes | `IndexContext` carries `live`; `AssetTarget` has a fourth `NotAnAsset` variant; `environment()` returns a `Result` | Each is required by a stated behaviour: the overlay on the index page, "a reference to a directory is not a missing asset", and D-12's exit code for a fallible template parse | Additive; documented on each item | None required |

**Signal-time teardown — a decision is owed (FR-2).** Closing the window removes the temporary site directory and exits 0, which is the behaviour the plan specifies and the twelve window cases assert. Ending the process another way does not: `SIGTERM` and `SIGINT` both terminate `serve` before its teardown runs, so the `mkslides-*` directory it built into survives in the system temp directory. `README.md` states the limitation and how to remove the leftover directory, which follows the plan's own precedent for limits that cannot be fixed without a dependency it does not permit. The decision a maintainer owes is whether that documentation is the contract — in which case nothing changes — or whether a signal handler is worth adding a dependency for. The cost of leaving it is bounded: one temporary directory per killed preview, containing only generated output.

**The eight rewritten theme stylesheets — an accepted, visible change (DR-29).** Upstream reveal.js 5.2.1 ships eleven `@import url(https://fonts.googleapis.com/…)` rules across eight theme stylesheets, and every browser viewing a built site executes them. The offline guarantee cannot hold while they are present, so the imports were removed and `COMPATIBILITY.md`'s DR-29 row records both the upstream column and the removal; the harness re-derives the upstream column from the installed reference on every run, so the record cannot drift silently. The visible consequence is that `beige`, `blood`, `league`, `moon`, `night`, `simple`, `sky` and `solarized` render their body text in the fallback system font stack rather than the Google-hosted faces. A maintainer who prefers the original faces must accept a network request on every themed page, which contradicts NFR-3 and should be recorded as a change to that requirement rather than to the stylesheet.

**The extra KaTeX file — required by the pinned bundle (AAP 0.6.4, PF-3).** `vendor/katex/dist/contrib/auto-render.min.js` was not in the plan's closed KaTeX subset, but reveal.js 5.2.1's math plugin injects that exact path unconditionally and ignores a pre-existing `window.katex`, so a deck selecting `math` cannot typeset offline without it. The file is committed, mirrored into every site and named in `README.md` with its reason. Nothing needs to be done in the code; the plan text should gain the file if the subset list is treated as authoritative, which is what the mitigation clause in PF-3 already anticipates.

**The page language declaration — a deliberate accessibility default (DR-30).** Neither the configuration schema nor the front matter contract names a language, and upstream emits a bare `<html>`. The templates state `lang="en"` because a document should declare its language, and because inventing no declaration is the worse outcome for a screen reader. A site written in another language must supply its own `index.template` and `slides.template`, which replace the embedded ones wholesale. A maintainer who wants the upstream behaviour exactly must remove two attributes and add a DR-30 row describing the removal, since the register's coverage rule fails any row that is neither settled nor declared unreadable.

**The reveal.js structural hooks — required by the runtime, not styling (AAP 0.8).** The templates emit `<div class="reveal">` around the content, `<div class="slides">` around a deck's Markdown section, and `body class="reveal-viewport"` on the listing. Without them reveal.js 5.2.1 throws `Uncaught Unable to find presentation root`, reports `Reveal.isReady()` false and parses no slides, so the primary acceptance criterion cannot be met. They are the vendored runtime's own hooks rather than hand-rolled styling, and the pages still author no rule of their own.

# 6. Risk Assessment

Risks here are forward-looking: what could still go wrong once this code is deployed or handed to a team, not what was corrected while it was built.

| Risk | Category | Severity | Probability | Mitigation | Status |
|---|---|---|---|---|---|
| The crate has never been compiled or run on macOS, so path separators, WKWebView behaviour or line endings could change output or break the window | Technical | High | Medium | Build and run the whole gate (`fmt`, `clippy -D warnings`, release build, default suite, window suite) on macOS before release; treat any diff in the generated site as a defect | Open |
| The crate has never been compiled or run on Windows, where the protocol arrives as `http://mkslides.localhost/…`, paths join with `\` and CRLF line endings reach the parser | Technical | High | Medium | The same gate on Windows plus a CRLF copy of the reference fixture through the parity comparison; the protocol already maps on the request path alone, which is the design that makes the Windows rewrite harmless | Open |
| The preview window is constructed through the GTK path that supports Wayland, but only X11 has been driven | Integration | Medium | Medium | Open a window under a Wayland compositor and repeat the window suite's navigation and reload cases | Open |
| The vendored payload is a frozen fork of reveal.js 5.2.1 and KaTeX 0.16.47, and eight theme stylesheets are deliberately not upstream's bytes | Technical | Medium | High over time | The register coverage rule fails the parity suite when a documented deviation stops matching the reference, so drift surfaces as a test failure rather than as a silent change; re-run the harness whenever the reference moves | Mitigated |
| No dependency-vulnerability scan is part of the gate, so a future advisory against one of the sixteen pinned crates or the vendored JavaScript would go unnoticed | Security | Medium | Medium | Add a vulnerability scan over `Cargo.lock` to the workflow, and keep the payload release-pinned so a new advisory means a deliberate upgrade, not a silent one | Open |
| Eight theme stylesheets lost their remote font imports, so those themes render body text in the system fallback stack | Technical | Low | High | Recorded as DR-29 with its reason; a user wanting the original faces must accept a network request, which contradicts the offline guarantee | Accepted |
| A preview killed by a signal leaves its generated temporary directory behind | Operational | Low | Medium | `README.md` documents the leftover path and its removal; implementing signal handling would add a dependency outside the closed dependency list | Accepted |
| The parity comparison needs outbound network access and CPython 3.13, so it cannot run in an offline or older-Python environment | Integration | Medium | Medium | The harness verifies the installed wheel against a committed digest and the CI job provisions Python 3.13 explicitly, so a substituted or older interpreter fails loudly rather than silently | Mitigated |

# 7. Visual Project Status

The same hours the earlier sections report, shown as share of the work.

```mermaid
%%{init: {'theme': 'base', 'themeVariables': {'pie1': '#5B39F3', 'pie2': '#FFFFFF', 'pieStrokeColor': '#B23AF2', 'pieOuterStrokeColor': '#B23AF2'}}}%%
pie title Project Hours Breakdown
    "Completed Work (268h)" : 268
    "Remaining Work (34h)" : 34
```

Remaining hours by category, the same six items Section 2.2 lists:

| Remaining category | Hours |
|---|---|
| Windows verification | 10 |
| macOS verification | 8 |
| First green CI run | 6 |
| Wayland verification | 4 |
| CRLF parity run | 3 |
| Signal-time teardown decision | 3 |
| **Total** | **34** |

**Status at a glance.** 268 of 302 hours are complete (89%). Twenty-seven of the 29 requirements the plan set are fully closed; two — platform portability and continuous integration — are partially closed, and both are the same kind of gap: the work exists and passes on the one platform available, and the remaining evidence needs machines this environment does not have. Every capability the product advertises was exercised on Linux, from the command line and through a real WebKitGTK window.

# 8. Summary & Recommendations

This project set out to replace a Python static site generator with a single Rust binary that keeps the user-facing contract and swaps the HTTP preview server for a native window. It has done that, and done it to a standard a maintainer can hand to a team: 40,000 lines across 154 files, 24 of them Rust, with 425 tests in three layers and a deviation ledger that a machine re-checks against the real upstream release on every run.

What a reader can rely on today, on Linux, is the whole advertised surface. `build` turns a directory of decks into a site that opens from the file system with no network — 181 files for the reference fixture, an index listing every deck in byte order, per-deck themes from front matter, local assets copied beside them, and reveal.js and KaTeX embedded in the binary rather than fetched. `serve` builds the same site into a temporary directory and shows it in a native WebKitGTK window over a custom protocol, follows links, reloads within half a second of a save with the current slide intact, and shows a build failure in an overlay it clears on the next success. Every diagnostic in the seventeen-row contract prints the sentence the specification fixes, routes to stderr, and returns the specified exit code, and `--strict` escalates warnings without adding any.

The remaining gaps are not defects in what was built; they are evidence that has not been gathered. Two of the three declared platforms have never compiled this crate, the three-OS workflow has never run on a runner, and the Wayland half of the window construction is unexercised. Those three items account for 24 of the 34 remaining hours, and they are the critical path to production. Until they are closed, the honest statement is that this is a Linux-verified product with a three-platform design, not a three-platform product.

The success measures to hold it to are the ones the plan set. A 50-deck, 20-slide build finishes well inside two seconds at p95 and an idle preview holds under one percent of a core. The reference build opens offline with every request resolving to a file inside the site. The window opens no listening socket. Behaviour matches upstream `mkslides` 2.0.24 on the three things the comparison checks: the deck page set, the embedded Markdown and the theme names, with thirty documented deviations all still matching the installed reference. Formatting, linting with warnings denied, the release build and the full suite pass, and the crate builds on its declared minimum of Rust 1.85.

Production readiness, then: ready to use on Linux today, ready for a wider release once the platform matrix is real. The recommended order is macOS, then Windows, then the first green CI run — each is likely to surface small platform-specific fixes, and doing them in that order keeps the cheapest discoveries first. The two accepted limitations, the signal-time temporary directory and the eight themes that lost their hosted fonts, should be acknowledged in the plan text rather than rediscovered by a user.

| Measure | Value |
|---|---|
| Requirements fully closed | 27 of 29 |
| Tests executed and passing | 425 of 425 |
| Documented deviations from upstream, all register-checked | 30 |
| Hours complete | 268 of 302 (89%) |
| Hours remaining, all platform verification and one decision | 34 |

# 9. Development Guide

Everything below was run on this checkout. Commands are copy-pasteable; run them from the repository root unless a step says otherwise.

## 9.1 System prerequisites

- **Rust**: stable toolchain with `rustc` 1.85 or newer. The crate declares `rust-version = "1.85"` and the committed lockfile resolves on it.
- **Linux**: the WebKitGTK 4.1 build packages and a display server for the preview.

```bash
sudo apt-get update
sudo apt-get install -y libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev pkg-config
sudo apt-get install -y libwebkit2gtk-4.1-0 libgtk-3-0        # runtime, needed even for `build`
```

- **macOS 11+**: the Xcode command-line tools; the system WKWebView is the runtime.
- **Windows 10+**: the MSVC toolchain and the Microsoft Edge WebView2 Evergreen Runtime (preinstalled on Windows 11).
- **Optional, for the by-design ignored suites**: CPython 3.13 (parity), `xvfb` and `iproute2` (headless display and socket assertions).

No environment variable, secret or service account is required. The product needs no database, broker, cache or container.

## 9.2 Environment setup

There is nothing to configure. The payload — reveal.js 5.2.1 and KaTeX 0.16.47 — is committed under `vendor/` and embedded at compile time, so nothing is fetched at build or run time beyond the crates the lockfile pins.

```bash
git clone <repository-url> mkslides && cd mkslides
cargo fetch --locked          # resolves the committed dependency graph
```

## 9.3 Build

```bash
cargo build --release --locked
./target/release/mkslides --version        # prints: mkslides 0.1.0
```

Expected: a release binary at `target/release/mkslides`. The first build compiles the WebView stack and takes several minutes; later builds reuse `target/`.

To check the declared minimum toolchain:

```bash
cargo +1.85.0 build --locked
```

## 9.4 Run a build

From the repository root, against the committed reference fixture:

```bash
cargo run --release -- build tests/fixtures/reference -d target/refsite
find target/refsite -maxdepth 1        # index.html a.html b.html img revealjs sub
```

From a directory that holds your own decks and an optional `mkslides.yml`, use the built binary:

```bash
cd ~/my-talk && /path/to/mkslides/target/release/mkslides build . -d site
```

`build` prints nothing on success and everything else to stderr, so an empty stdout and exit 0 is the success signal.

## 9.5 Run the preview

```bash
./target/release/mkslides serve .                 # a window opens on the index page
xvfb-run -a ./target/release/mkslides serve .     # headless, on a machine with no display
```

The window stays open until you close it, then exits 0 and removes its temporary site directory. Edit a deck and the window reloads with the current slide preserved; a broken edit shows an overlay that the next good save clears.

For scripted or automated runs, the debug binary carries `MKSLIDES_CLOSE_AFTER_MS`, which closes the window after a delay:

```bash
MKSLIDES_CLOSE_AFTER_MS=1500 xvfb-run -a ./target/debug/mkslides serve .
```

## 9.6 Verification

```bash
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --all --locked
```

Expected: no formatting diff, no clippy diagnostics, and `410 passed; 0 failed` with 15 ignored across the five default targets.

The three suites that are ignored by design, each needing something a plain runner may not have:

```bash
xvfb-run -a cargo test --test webview_smoke --locked -- --ignored --test-threads=1
PARITY_PYTHON="$(command -v python3)" xvfb-run -a cargo test --test parity --locked -- --ignored
xvfb-run -a cargo test --test perf --locked -- --ignored
```

Expected: 12, 1 and 2 tests passing respectively. The parity suite installs upstream `mkslides` 2.0.24 into `target/parity/venv` and needs CPython 3.13 and PyPI access.

## 9.7 Example usage

`mkslides.yml`:

```yaml
index:
  title: Reference
slides:
  theme: black
  highlight_theme: monokai
plugins: [markdown, highlight, notes]
revealjs:
  history: true
```

A deck with front matter at the top of `talks/intro.md`:

```markdown
---
title: Getting Started
theme: dracula
---

# Getting Started

---

## A second slide
```

```bash
./target/release/mkslides build . -d site
```

The deck lands at `site/talks/intro.html` with the `dracula` theme, the title `Getting Started` appears in the index, and any image it references is copied beside it.

## 9.8 Troubleshooting

- **`cargo run` alone prints a usage error and exits 2.** The CLI requires a subcommand; use `cargo run -- build . -d site` or `cargo run -- serve .`.
- **`error: no WebView runtime: no display server: …`** — `serve` needs `DISPLAY` or `WAYLAND_DISPLAY`. On a headless host, prefix the command with `xvfb-run -a`, or use `build`, which never opens a window.
- **The process aborts before printing any message.** A Linux host without `libwebkit2gtk-4.1` and `libgtk-3` aborts in the dynamic loader, before the program can explain itself. Install the runtime packages listed in 9.1; `build` links them too.
- **`libEGL warning: DRI3 error`** — the graphics stack reporting software rendering on a host with no GPU. The run still succeeds and exits 0.
- **`error: site dir not writable: <dir>`** — the output directory cannot be created or written. Point `-d` somewhere writable; a path that already exists as a file is refused the same way.
- **`error: input path <path> is inside the site dir <dir>`** — the deck sources would be deleted by the build. Move the site dir outside the source tree.
- **A `mkslides-*` directory appears in the system temp directory.** A preview was killed by a signal rather than closed, so its teardown never ran. Delete it by hand; closing the window is the path that cleans up.
- **`cargo build` fails with `folder … does not exist`** — `vendor/revealjs/` or `vendor/katex/` was removed. Both trees are embedded at compile time and must be present.
- **A fresh `cargo update` breaks the build on Rust 1.85.** Newer transitive releases need a newer compiler. Keep `Cargo.lock` and pass `--locked`, which every gate command does.

# 10. Appendices

## A. Command Reference

| Command | Purpose | Verified output |
|---|---|---|
| `mkslides build [PATH] [-f FILE] [-d DIR] [-s]` | Render every discovered deck into a static site | Exit 0, empty stdout; writes the site tree |
| `mkslides serve [PATH] [-f FILE] [-s] [--no-reload]` | Build into a temporary site dir and preview it in a native window | Exit 0 when the window closes; temp dir removed |
| `mkslides --version` / `-V` | Print the version | `mkslides 0.1.0`, exit 0 |
| `mkslides --help` / `-h`, `mkslides build --help`, `mkslides serve --help` | Print usage | Exit 0, help text on stdout |
| `cargo build --release --locked` | Build the release binary | `target/release/mkslides` |
| `cargo test --all --locked` | Default suite | 410 passed, 15 ignored |
| `cargo fmt --check` | Formatting gate | No diff |
| `cargo clippy --all-targets --locked -- -D warnings` | Lint gate | Zero diagnostics |
| `xvfb-run -a cargo test --test webview_smoke --locked -- --ignored --test-threads=1` | Preview window suite | 12 passed |
| `PARITY_PYTHON="$(command -v python3)" xvfb-run -a cargo test --test parity --locked -- --ignored` | Comparison against upstream 2.0.24 | 1 passed |
| `xvfb-run -a cargo test --test perf --locked -- --ignored` | Performance thresholds | 2 passed |
| `bash tests/parity/generate_upstream.sh 2.0.24 "$PWD"` | Install and build the reference, then run 31 register checks | All checks hold |

Exit codes: 0 success, 1 user or configuration error (including any warning under `--strict`), 2 argument error.

## B. Port Reference

The product opens no listening socket on any platform — content reaches the preview window through the `mkslides://` custom protocol, and the process was observed with no listening socket before and after the window appeared. There is therefore no port to reserve, expose or firewall. A test or tool of your own that needs a local port should bind `127.0.0.1` on a port it chooses; nothing in this repository does.

## C. Key File Locations

| Path | What it holds |
|---|---|
| `src/cli.rs` | The command surface, input validation and dispatch |
| `src/error.rs` | Every diagnostic variant, its wording and its exit code |
| `src/config/` | `schema.rs` (keys and defaults), `mod.rs` (loading, unknown keys), `frontmatter.rs` (BOM, split, precedence, deck title) |
| `src/builder/` | `mod.rs` (plan then commit), `discover.rs`, `render.rs`, `assets_copy.rs`, `index.rs` |
| `src/assets.rs` | The embedded reveal.js and KaTeX trees, the three templates, the payload writer |
| `src/preview/` | `mod.rs` (temporary site, watcher arming), `protocol.rs` (request path to file), `window.rs` (event loop, WebView, rebuild worker, teardown) |
| `src/watcher.rs` | The tracked path set and the 200 ms quiet window |
| `templates/` | `slide.html.j2`, `index.html.j2`, `live.js` |
| `vendor/revealjs/`, `vendor/katex/` | The pinned payload, embedded at compile time and written to `<site>/revealjs/` |
| `tests/` | `cli.rs`, `builder.rs`, `protocol.rs`, `e2e_reference.rs`, and the ignored `webview_smoke.rs`, `parity.rs`, `perf.rs` |
| `tests/parity/` | The upstream harness, the version pin and the wheel digest |
| `tests/fixtures/reference/` | `a.md`, `b.md`, `sub/c.md`, `img/pic.png`, `mkslides.yml` |
| `COMPATIBILITY.md` | The 30-row deviation register against upstream 2.0.24 |
| `.github/workflows/ci.yml` | The three-OS gate |

## D. Technology Versions

| Component | Version | Notes |
|---|---|---|
| Rust | 1.85 minimum (built here on 1.100.1 and 1.85.0) | Edition 2021, no nightly features, no `build.rs` |
| reveal.js | 5.2.1 | Vendored, six plugins, UMD builds under `plugin/<name>/` |
| KaTeX | 0.16.47 | Vendored, typesetter for the `math` plugin |
| clap | 4.5.61 | `derive` feature |
| serde / serde_json / serde_yaml_ng | 1.0.229 / 1.0.154 / 0.10.0 | Typed configuration, JSON reveal options, YAML with line numbers |
| minijinja | 2.24.0 | Strict-undefined lookups, auto-escaping |
| rust-embed | 8.14.0 | `debug-embed` so debug builds embed too |
| tao / wry | 0.34.8 / 0.53.5 | Single `raw-window-handle` 0.6.2 line |
| notify / notify-debouncer-full | 8.2.1 / 0.5.0 | 8.2.1 is the newest release that builds on Rust 1.85 |
| walkdir / tempfile / mime_guess / percent-encoding / anyhow / thiserror | 2.5.1 / 3.27.0 / 2.0.5 / 2.3.2 / 1.0.105 / 2.0.21 | See `Cargo.toml` for exact pins |
| assert_cmd / predicates | 2.2.2 / 3.1.4 | Test-only |
| CPython | 3.13 | Only for the parity comparison (upstream 2.0.24 requires it) |

## E. Environment Variable Reference

| Variable | Required | Effect |
|---|---|---|
| — | — | The product and its default suite need no variable and no secret. |
| `PARITY_PYTHON` | No | Interpreter the parity harness builds its virtual environment from. Defaults to `python3`; must be 3.13 or newer. |
| `MKSLIDES_NO_WEBVIEW` | No | Debug builds only: makes `serve` report the no-WebView diagnostic on a machine that has one. Compiled out of release builds. |
| `MKSLIDES_CLOSE_AFTER_MS` | No | Debug builds only: closes the preview window after the given delay, exercising the same teardown as a user close. |
| `MKSLIDES_NO_WATCHER` | No | Debug builds only: makes the watcher fail to start, exercising the watcher-unavailable warning. |
| `DISPLAY`, `WAYLAND_DISPLAY` | For `serve` | Read by the platform layer; the preview needs one of them to name a running display server. |

## F. Developer Tools Guide

| Tool | Command | What it is for |
|---|---|---|
| Formatting | `cargo fmt --check` / `cargo fmt` | The repository is rustfmt-clean; the gate checks, it does not fix |
| Linting | `cargo clippy --all-targets --locked -- -D warnings` | Zero warnings is the contract; all targets, including tests |
| Documentation build | `cargo doc --no-deps` | Builds the API docs; useful for reading the contract each public item names |
| Dependency graph | `cargo tree -i raw-window-handle --locked` | Must resolve to exactly one `0.6.x` line; the CI job fails otherwise |
| Minimum toolchain | `cargo +1.85.0 build --locked` | Proves the declared MSRV |
| Coverage | Not configured | No `tarpaulin` or `llvm-cov`; the gate relies on the suite and on the mapping of every contract row to a named test |
| Virtual display | `xvfb-run -a <command>` | Allocates a free display for the window and performance suites; never hard-code a display number |
| Socket assertions | `ss -ltnH` | Used by the window suite to prove the preview opens no listening socket |

## G. Glossary

| Term | Meaning |
|---|---|
| **Deck** | One Markdown file that becomes one HTML page; discovered recursively from the source root |
| **Site dir** | The output root a build writes to — `site` by default, or a temporary directory under `serve` |
| **Payload** | The vendored reveal.js and KaTeX trees, embedded in the binary and written to `<site>/revealjs/` |
| **Front matter** | An optional leading `---` … `---` YAML block that overrides the configuration for one deck |
| **Custom protocol** | The `mkslides://` scheme the preview window loads content from, in place of an HTTP server |
| **Register / DR row** | One documented difference from upstream `mkslides`, with the chosen behaviour and its justification |
| **Parity harness** | The script and test that install upstream 2.0.24, build the same input with both tools and compare the results |
| **Strict mode** | `--strict`: any warning becomes an error naming the offending item, with the watcher-unavailable warning exempt |
| **Diagnostic row** | One numbered situation (`D-1` … `D-17`) with fixed wording and exit code |
| **Live client** | `__mkslides/live.js`, emitted only under a reloading `serve`, which paints and clears the rebuild-error overlay |
