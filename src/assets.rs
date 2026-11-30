//! The embedded payload — reveal.js 5.2.1 and its KaTeX typesetter and the three shipped templates.
//!
//! This module is the only place the vendored trees enter the binary: [`RevealJs`] embeds
//! `vendor/revealjs/` and [`Katex`] embeds `vendor/katex/` at compile time through `rust-embed`
//! (built with its `debug-embed` feature, so debug builds and the integration tests embed from the
//! source trees rather than reading a cwd-relative folder). The three templates are compiled in with
//! `include_str!` because they are small and read once per build, so they need no second embed
//! directory (`AAP` 0.7.3, 0.10.2).
//!
//! Nothing here fetches anything: there is no `build.rs`, no network call at build time and none at
//! run time, which is what makes a built site work offline from `file://` (`FR-7`, `NFR-3`). The
//! payload is written verbatim — no file is minified, renamed, reformatted or version-suffixed —
//! because the theme stylesheets pull their fonts through relative `url()` rules and a hand-picked
//! subset would render every themed deck with fallback fonts (`AAP` 0.3.2, 0.6.4).
//!
//! The payload directory is always spelled `revealjs`, never `reveal.js` (`AAP` 0.10.2, `DR-13`):
//! `<site>/revealjs/` mirrors `vendor/revealjs/`, and `<site>/revealjs/katex/` carries KaTeX.
//!
//! # The KaTeX layout, and why it is written twice
//!
//! reveal.js 5.2.1's math plugin does not reuse a KaTeX library the page has already loaded. Its
//! first statement of the typesetter setup computes a base URL —
//! `baseUrl = options.local || "https://cdn.jsdelivr.net/npm/katex"` — and then injects its own
//! `<link>` to `baseUrl/dist/katex.min.css` plus `<script>` tags for `baseUrl/dist/katex.min.js`
//! and `baseUrl/dist/contrib/auto-render.min.js`, whether or not `window.katex` already exists. So
//! pre-linking the vendored files (the `support_styles` / `support_scripts` of `AAP` 0.9.3) does
//! not by itself prevent a CDN fetch: only a `katex.local` the plugin can resolve does, and
//! `templates/slide.html.j2` supplies one (`revealjs/katex`, relative to the page's `base`).
//!
//! The plugin appends `/dist/…` to that base, so an offline deck needs the vendored tree at
//! `<site>/revealjs/katex/dist/…`; the pre-linked support paths the config schema emits are
//! `<site>/revealjs/katex/katex.min.css` and `<site>/revealjs/katex/katex.min.js` (`AAP` 0.4.6,
//! 0.9.3, `PF-3`). One layout cannot satisfy both, so [`write_payload`] writes the mirrored tree and
//! the flattened copy of its `dist/` entries, and each copy is self-consistent: `katex.min.css`
//! reaches its fonts through `url(fonts/…)` beside it.
//!
//! The vendored tree also carries `dist/contrib/auto-render.min.js`, which `AAP` 0.6.4's committed
//! subset does not list. It is mirrored like every other vendored file rather than filtered out, and
//! it is what the plugin's second script request resolves to.

use std::fs;
use std::path::Path;

use anyhow::{bail, Context, Result};
use rust_embed::Embed;

/// Site-relative directory the reveal.js tree is written to (`FR-7`, `AAP` 0.4.6, `DR-13`).
pub const PAYLOAD_DIR: &str = "revealjs";

/// Site-relative directory the KaTeX tree is written to (`AAP` 0.4.6, 0.6.4).
pub const KATEX_DIR: &str = "revealjs/katex";

/// Site-relative path of the live-reload client, written only under `serve` without `--no-reload`
/// (`FR-10`, `AAP` 0.4.6, 0.9.3).
pub const LIVE_CLIENT_PATH: &str = "__mkslides/live.js";

/// Default deck template, compiled into the binary (`AAP` 0.9.3, 0.13.1).
///
/// The `.html.j2` name is the path the file has in the repository (`AAP` 0.10.2); escaping does not
/// depend on it, because `crate::builder::render::environment` escapes every template it registers,
/// whatever the author called a user replacement.
pub const SLIDE_TEMPLATE: &str = include_str!("../templates/slide.html.j2");

/// Default index template, compiled into the binary (`AAP` 0.9.3, 0.13.1). Escaped by the same
/// environment as [`SLIDE_TEMPLATE`], not by its suffix.
pub const INDEX_TEMPLATE: &str = include_str!("../templates/index.html.j2");

/// The live-reload client source, written to [`LIVE_CLIENT_PATH`] by [`write_live_client`] (`FR-10`).
pub const LIVE_JS: &str = include_str!("../templates/live.js");

/// The reveal.js 5.2.1 distribution, embedded from `vendor/revealjs/` (`FR-7`, `NFR-3`, `DR-3`).
///
/// `vendor/revealjs/package.json` is the untouched release marker the tests and `COMPATIBILITY.md`
/// read the version from (`AAP` 0.6.4).
#[derive(Embed)]
#[folder = "vendor/revealjs/"]
pub struct RevealJs;

/// KaTeX 0.16.47, embedded from `vendor/katex/` — the typesetter `RevealMath.KaTeX` delegates to
/// (`NFR-3`, `AAP` 0.6.4). Its own `package.json` is the released version marker.
#[derive(Embed)]
#[folder = "vendor/katex/"]
pub struct Katex;

/// The theme stylesheet names `slides.theme` may take, in the order the D-8 message prints them
/// (`AAP` 0.4.4, 0.4.7).
///
/// The list is a candidate set only: [`available_themes`] keeps the stems the embedded tree actually
/// carries.
const THEME_STEMS: [&str; 15] = [
    "beige",
    "black",
    "black-contrast",
    "blood",
    "dracula",
    "league",
    "moon",
    "night",
    "serif",
    "simple",
    "sky",
    "solarized",
    "white",
    "white-contrast",
    "white_contrast_compact_verbatim_headers",
];

/// The highlight.js theme names `slides.highlight_theme` may take, in D-9's print order
/// (`AAP` 0.4.4, 0.4.7). Candidates only, as for [`THEME_STEMS`].
const HIGHLIGHT_THEME_STEMS: [&str; 2] = ["monokai", "zenburn"];

/// The default deck template (`AAP` 0.9.3). Kept beside [`SLIDE_TEMPLATE`] for callers that pass a
/// borrowed `&str` around rather than the constant.
pub fn slide_template() -> &'static str {
    SLIDE_TEMPLATE
}

/// The default index template (`AAP` 0.9.3).
pub fn index_template() -> &'static str {
    INDEX_TEMPLATE
}

/// The live-reload client source (`FR-10`, `AAP` 0.9.3).
pub fn live_js() -> &'static str {
    LIVE_JS
}

/// Writes the whole embedded payload into `site_dir` (`FR-7`, `AAP` 0.4.6, 0.6.4).
///
/// `vendor/revealjs/` is mirrored to `<site>/revealjs/<path>`; `vendor/katex/` is written to
/// `<site>/revealjs/katex/<path>` and each of its `dist/…` entries also to the flattened
/// `<site>/revealjs/katex/<path minus dist/>`, so both the pre-linked support paths and the math
/// plugin's `katex.local`-relative `/dist/…` requests resolve (see the module documentation).
///
/// It writes exactly the paths [`payload_paths`] lists, in that order, and nothing else: the plan
/// phase refuses a deck that would take one of their places and skips a referenced asset that would,
/// so the two functions have to agree file for file.
///
/// Existing files are overwritten and missing parent directories are created, so the call is
/// idempotent and a rebuild needs no cleanup step first.
///
/// Call this from the commit step of the build pipeline — after every page, the index and the live
/// client have been rendered in memory — never before it: a failed rebuild must leave the last good
/// site intact (`AAP` 0.9.1 "plan, then commit", `PF-2`). Nothing is printed here; the caller owns
/// the diagnostics and turns a write failure into D-13 `site dir not writable: <dir>`
/// (`AAP` 0.4.7).
pub fn write_payload(site_dir: &Path) -> Result<()> {
    for rel_path in RevealJs::iter() {
        let data = embedded_bytes(
            RevealJs::get(rel_path.as_ref()),
            "reveal.js",
            rel_path.as_ref(),
        )?;
        write_site_file(site_dir, &format!("{PAYLOAD_DIR}/{rel_path}"), &data)?;
    }

    for rel_path in Katex::iter() {
        let data = embedded_bytes(Katex::get(rel_path.as_ref()), "KaTeX", rel_path.as_ref())?;
        write_site_file(site_dir, &format!("{KATEX_DIR}/{rel_path}"), &data)?;
        if let Some(flattened) = rel_path.strip_prefix("dist/") {
            write_site_file(site_dir, &format!("{KATEX_DIR}/{flattened}"), &data)?;
        }
    }

    Ok(())
}

/// Every site-relative path [`write_payload`] writes, in the order it writes them (`FR-7`).
///
/// The list is derived from the two embedded trees by the same arithmetic [`write_payload`] uses
/// rather than spelled out again, so it describes whatever release is embedded. The plan phase
/// gives the tool ownership of these paths: a deck that would write over one is refused, and a user
/// asset that would replace one is reported and skipped (see `builder`'s module documentation).
pub fn payload_paths() -> Vec<String> {
    let mut paths: Vec<String> = RevealJs::iter()
        .map(|rel_path| format!("{PAYLOAD_DIR}/{rel_path}"))
        .collect();
    for rel_path in Katex::iter() {
        paths.push(format!("{KATEX_DIR}/{rel_path}"));
        if let Some(flattened) = rel_path.strip_prefix("dist/") {
            paths.push(format!("{KATEX_DIR}/{flattened}"));
        }
    }
    paths
}

/// Writes the live-reload client to `<site>/__mkslides/live.js` (`FR-10`, `AAP` 0.4.6, 0.9.3).
///
/// Only `serve` without `--no-reload` calls this: `build`, and `serve --no-reload`, emit no client
/// and no overlay (`AAP` 0.4.1). Like [`write_payload`] it belongs to the commit step, after the
/// pages have rendered in memory, and it prints nothing.
pub fn write_live_client(site_dir: &Path) -> Result<()> {
    write_site_file(site_dir, LIVE_CLIENT_PATH, LIVE_JS.as_bytes())
}

/// The reveal.js theme names the embedded payload actually carries, in D-8's print order
/// (`AAP` 0.4.4, 0.4.7).
///
/// Derived from the embedded tree rather than from the candidate list alone, so a warning can never
/// name a stylesheet the payload does not ship.
pub fn available_themes() -> Vec<&'static str> {
    bundled_stems(&THEME_STEMS, "dist/theme/{stem}.css")
}

/// The highlight.js theme names the embedded payload actually carries, in D-9's print order
/// (`AAP` 0.4.4, 0.4.7).
pub fn available_highlight_themes() -> Vec<&'static str> {
    bundled_stems(&HIGHLIGHT_THEME_STEMS, "plugin/highlight/{stem}.css")
}

/// Keeps the candidate stems the reveal.js payload resolves to a non-empty file.
fn bundled_stems(candidates: &[&'static str], template: &str) -> Vec<&'static str> {
    candidates
        .iter()
        .copied()
        .filter(|stem| {
            let rel_path = template.replace("{stem}", stem);
            RevealJs::get(&rel_path).is_some_and(|file| !file.data.is_empty())
        })
        .collect()
}

/// Unwraps an embedded file, turning an unreachable payload entry into an error that names it.
///
/// `iter()` and `get()` read the same embedded index, so a miss means the payload itself is
/// inconsistent; it is reported rather than panicked on so no `unwrap` reaches the crate.
fn embedded_bytes(
    file: Option<rust_embed::EmbeddedFile>,
    tree: &str,
    rel_path: &str,
) -> Result<std::borrow::Cow<'static, [u8]>> {
    match file {
        Some(file) => Ok(file.data),
        None => bail!("embedded {tree} payload is missing {rel_path}"),
    }
}

/// Writes one site-relative file, creating its parent directories, with the destination named in
/// any error so the caller can report D-13 against the site dir (`AAP` 0.4.7).
fn write_site_file(site_dir: &Path, site_rel_path: &str, contents: &[u8]) -> Result<()> {
    let dest = site_dir.join(site_rel_path);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory {}", parent.display()))?;
    }
    fs::write(&dest, contents).with_context(|| format!("failed to write {}", dest.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};

    use tempfile::TempDir;

    use super::*;
    use crate::error::Warning;

    /// The embedded bytes of one reveal.js payload entry, read as text.
    fn revealjs_text(rel_path: &str) -> String {
        let file =
            RevealJs::get(rel_path).unwrap_or_else(|| panic!("reveal.js payload lacks {rel_path}"));
        String::from_utf8_lossy(&file.data).into_owned()
    }

    /// The target of one stylesheet reference starting at `from`, and the index a scan resumes at.
    ///
    /// A reference target is the argument of `url(…)` — quoted or bare — or the string an `@import`
    /// names. Reading only the target is what keeps prose out of the scan: a licence header names its
    /// author's site (`http://hakim.se`) without the page ever requesting it. The index returned is
    /// past the closing quote or parenthesis, or the end of the text, so no scan reads a target twice.
    fn reference_target(text: &str, from: usize) -> (&str, usize) {
        let rest = &text[from..];
        let trimmed = rest.trim_start();
        let start = from + (rest.len() - trimmed.len());
        match trimmed.chars().next() {
            Some(quote @ ('"' | '\'')) => {
                let body = start + quote.len_utf8();
                match text[body..].find(quote) {
                    Some(len) => (&text[body..body + len], body + len + 1),
                    None => (&text[body..], text.len()),
                }
            }
            _ => {
                let end = trimmed
                    .find(|c: char| c == ')' || c == ';' || c.is_whitespace())
                    .map_or(text.len(), |len| start + len);
                (&text[start..end], end)
            }
        }
    }

    /// Whether a stylesheet target names a location a page load fetches off the site.
    ///
    /// A target leaves the site in two shapes (`NFR-3`, `DR-29`): an absolute URL, recognised by any
    /// `scheme:` prefix, and a protocol-relative `//host/…` reference, which a browser resolves
    /// against the page's own scheme and so fetches over the network too. `data:` is the one scheme
    /// that stays inside the page — it carries the asset inline in the stylesheet, so the page
    /// requests nothing for it — and a relative path, a site-absolute path and a bare fragment all
    /// name something the site itself carries.
    fn is_network_location(target: &str) -> bool {
        let target = target.trim();
        if target.starts_with("//") {
            return true;
        }
        let Some((scheme, _)) = target.split_once(':') else {
            return false;
        };
        let mut scheme_bytes = scheme.bytes();
        let named = scheme_bytes
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic())
            && scheme_bytes
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'));
        named && !scheme.eq_ignore_ascii_case("data")
    }

    /// Every network location a stylesheet makes the page request, in the order it names them.
    ///
    /// A network location is an absolute URL of any scheme but `data:`, or a protocol-relative
    /// `//host/…` reference a browser resolves against the page's own scheme (`NFR-3`, `DR-29`). A
    /// relative path, a site-absolute path, a bare fragment and a `data:` target are not network
    /// locations: each names content the site itself carries.
    fn remote_css_targets(css: &str) -> Vec<String> {
        let mut targets = Vec::new();
        for marker in ["url(", "@import"] {
            let mut cursor = 0;
            while let Some(offset) = css[cursor..].find(marker) {
                let after = cursor + offset + marker.len();
                let (target, next) = reference_target(css, after);
                if is_network_location(target) {
                    targets.push(target.to_string());
                }
                cursor = next.max(after);
            }
        }
        targets
    }

    /// Every file under `root`, recursively, sorted so assertions are order-independent.
    fn files_under(root: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(dir) = pending.pop() {
            for entry in fs::read_dir(&dir).expect("directory is readable") {
                let path = entry.expect("directory entry is readable").path();
                if path.is_dir() {
                    pending.push(path);
                } else {
                    found.push(path);
                }
            }
        }
        found.sort();
        found
    }

    /// A directory holding one built site, removed when the test ends.
    fn site() -> TempDir {
        tempfile::tempdir().expect("temporary site directory")
    }

    #[test]
    fn available_themes_lists_the_fifteen_vendored_stylesheets_in_message_order() {
        assert_eq!(
            available_themes(),
            THEME_STEMS,
            "the D-8 message prints this list, so both its contents and its order are contract"
        );
        for theme in available_themes() {
            let file = RevealJs::get(&format!("dist/theme/{theme}.css"))
                .unwrap_or_else(|| panic!("theme {theme} is listed but not embedded"));
            assert!(!file.data.is_empty(), "theme {theme} is embedded empty");
        }
    }

    #[test]
    fn available_highlight_themes_lists_the_two_vendored_stylesheets() {
        assert_eq!(available_highlight_themes(), ["monokai", "zenburn"]);
    }

    #[test]
    fn the_probed_theme_lists_are_the_ones_d_8_and_d_9_print() {
        // The condition and the message read the same probe, so a stylesheet dropped from the payload
        // leaves the printed list as well as the set the condition checks (`AAP` 0.4.7).
        let theme = Warning::ThemeNotBundled {
            name: "nope".to_string(),
            available: available_themes(),
        };
        assert_eq!(
            theme.to_string(),
            "theme 'nope' is not bundled; available: beige, black, black-contrast, blood, \
             dracula, league, moon, night, serif, simple, sky, solarized, white, white-contrast, \
             white_contrast_compact_verbatim_headers"
        );

        let highlight = Warning::HighlightThemeNotBundled {
            name: "nope".to_string(),
            available: available_highlight_themes(),
        };
        assert_eq!(
            highlight.to_string(),
            "highlight theme 'nope' is not bundled; available: monokai, zenburn"
        );
    }

    #[test]
    fn a_stem_the_payload_does_not_carry_is_not_offered() {
        // The stems come from probing the tree, not from the candidate list, so a candidate with no
        // stylesheet behind it cannot be reported as available.
        let candidates = ["black", "no-such-theme"];
        assert_eq!(
            bundled_stems(&candidates, "dist/theme/{stem}.css"),
            ["black"]
        );
    }

    #[test]
    fn version_markers_record_the_pinned_releases() {
        assert!(
            revealjs_text("package.json").contains("\"version\": \"5.2.1\""),
            "reveal.js must be the pinned 5.2.1 release (DR-3)"
        );
        let katex = Katex::get("package.json").expect("KaTeX package.json is embedded");
        let katex = String::from_utf8_lossy(&katex.data);
        assert!(
            katex.contains("\"version\": \"0.16.47\""),
            "KaTeX must be the pinned 0.16.47 release (AAP 0.6.4)"
        );
    }

    #[test]
    fn every_embedded_file_is_non_empty() {
        for rel_path in RevealJs::iter() {
            let file = RevealJs::get(rel_path.as_ref()).expect("iterated path resolves");
            assert!(
                !file.data.is_empty(),
                "reveal.js payload file {rel_path} is empty"
            );
        }
        for rel_path in Katex::iter() {
            let file = Katex::get(rel_path.as_ref()).expect("iterated path resolves");
            assert!(
                !file.data.is_empty(),
                "KaTeX payload file {rel_path} is empty"
            );
        }
    }

    #[test]
    fn no_embedded_stylesheet_names_a_network_location() {
        // Both embedded trees, because a stylesheet either one ships is written into every site and
        // loaded by the preview window or by the reader's browser. Eight of the fifteen themes arrived
        // with a remote `@import` and are carried without one (`DR-29`), so a release that brings one
        // back has to fail here rather than at the reader's network log.
        let mut stylesheets: Vec<(String, String)> = Vec::new();
        for rel_path in RevealJs::iter() {
            if rel_path.ends_with(".css") {
                stylesheets.push((rel_path.to_string(), revealjs_text(rel_path.as_ref())));
            }
        }
        for rel_path in Katex::iter() {
            if rel_path.ends_with(".css") {
                let file = Katex::get(rel_path.as_ref()).expect("iterated path resolves");
                stylesheets.push((
                    rel_path.to_string(),
                    String::from_utf8_lossy(&file.data).into_owned(),
                ));
            }
        }
        // One stylesheet from each tree, or the scan means nothing: `beige` is one of the eight themes
        // that lost a remote import, and the KaTeX sheet reaches its fonts through relative `url()`s.
        for required in ["dist/theme/beige.css", "dist/katex.min.css"] {
            assert!(
                stylesheets.iter().any(|(rel_path, _)| rel_path == required),
                "{required} was not scanned, so this check proves nothing about that tree"
            );
        }

        for (rel_path, css) in &stylesheets {
            let targets = remote_css_targets(css);
            assert!(
                targets.is_empty(),
                "embedded payload stylesheet {rel_path} names {}, which a preview window and a \
                 browser viewing a built site would request at page load; no stylesheet the payload \
                 ships may name a network location (NFR-3, DR-29)",
                targets.join(", ")
            );
        }
    }

    #[test]
    fn every_way_a_stylesheet_leaves_the_site_is_recognised() {
        // A stylesheet reaches the network through a `url(…)` argument or an `@import` target, quoted
        // or bare, over any scheme, and also through the protocol-relative spelling a browser resolves
        // against the page's own scheme. Every one of those has to be listed, or the scan over the
        // payload would pass while the payload named one of them (`NFR-3`, `DR-29`).
        let css = concat!(
            "@import \"https://fonts.test/css?family=Lato\";\n",
            "@import '//fonts.test/serif.css';\n",
            "@import url(ws://live.test/socket.css);\n",
            "@import url(\"./fonts/face.woff2\");\n",
            "@import url(/fonts/face.woff2);\n",
            "@import url(#gradient);\n",
            ".a { src: url(\"https://cdn.test/a.woff2\") format(\"woff2\"); }\n",
            ".b { background: url(http://legacy.test/b.png); }\n",
            ".c { background: url(//cdn.test/c.png); }\n",
            ".d { src: url(data:font/woff2;base64,AAAA) format(\"woff2\"); }\n",
            ".e { background: url(WSS://live.test/e.css); }\n",
            ".f { background: url(./fonts/face.woff2); }\n",
        );
        // The `url(` pass reads the stylesheet first, then the `@import` pass adds the two imports
        // that name their target without a `url(…)` around it.
        assert_eq!(
            remote_css_targets(css),
            [
                "ws://live.test/socket.css",
                "https://cdn.test/a.woff2",
                "http://legacy.test/b.png",
                "//cdn.test/c.png",
                "WSS://live.test/e.css",
                "https://fonts.test/css?family=Lato",
                "//fonts.test/serif.css",
            ],
        );
    }

    #[test]
    fn templates_carry_the_contract_markers() {
        assert!(SLIDE_TEMPLATE.contains("data-markdown"));
        assert!(SLIDE_TEMPLATE.contains("textarea data-template"));
        assert!(INDEX_TEMPLATE.contains("slideshows"));
        assert!(LIVE_JS.contains("__mkslidesError"));
        assert!(LIVE_JS.contains("__mkslidesClear"));

        assert_eq!(slide_template(), SLIDE_TEMPLATE);
        assert_eq!(index_template(), INDEX_TEMPLATE);
        assert_eq!(live_js(), LIVE_JS);
    }

    #[test]
    fn both_default_templates_declare_the_page_language() {
        for (name, template) in [
            ("templates/slide.html.j2", SLIDE_TEMPLATE),
            ("templates/index.html.j2", INDEX_TEMPLATE),
        ] {
            assert!(
                template.contains(r#"<html lang="en">"#),
                "{name} declares no language on its <html> element, so a screen reader falls back \
                 to the reader's own locale (WCAG 3.1.1)"
            );
        }
    }

    #[test]
    fn write_payload_writes_both_trees_exactly_as_embedded() {
        let site = site();
        write_payload(site.path()).expect("payload is written");

        let expected = [
            "revealjs/dist/reveal.js",
            "revealjs/dist/reveal.css",
            "revealjs/dist/reset.css",
            "revealjs/dist/theme/black.css",
            "revealjs/dist/theme/fonts/source-sans-pro/source-sans-pro.css",
            "revealjs/plugin/markdown/markdown.js",
            "revealjs/plugin/highlight/highlight.js",
            "revealjs/plugin/highlight/monokai.css",
            "revealjs/plugin/highlight/zenburn.css",
            "revealjs/plugin/notes/notes.js",
            "revealjs/plugin/notes/speaker-view.html",
            "revealjs/plugin/search/search.js",
            "revealjs/plugin/zoom/zoom.js",
            "revealjs/plugin/math/math.js",
            "revealjs/katex/katex.min.js",
            "revealjs/katex/katex.min.css",
            "revealjs/katex/dist/katex.min.js",
            "revealjs/katex/dist/katex.min.css",
            "revealjs/katex/dist/contrib/auto-render.min.js",
        ];
        for rel_path in expected {
            assert!(
                site.path().join(rel_path).is_file(),
                "{rel_path} was not written"
            );
        }

        // The theme fonts are referenced by `url()` from the stylesheets, so a site without them
        // silently loses every themed typeface.
        assert!(!files_under(&site.path().join("revealjs/dist/theme/fonts")).is_empty());
        assert!(!files_under(&site.path().join("revealjs/katex/fonts")).is_empty());
        assert!(!files_under(&site.path().join("revealjs/katex/dist/fonts")).is_empty());

        // Both KaTeX copies are self-consistent: each stylesheet reaches its fonts through a
        // relative `url(fonts/…)`, so the fonts must sit beside whichever copy is loaded.
        for stylesheet in [
            "revealjs/katex/katex.min.css",
            "revealjs/katex/dist/katex.min.css",
        ] {
            let css =
                fs::read_to_string(site.path().join(stylesheet)).expect("stylesheet is readable");
            assert!(
                css.contains("url(fonts/"),
                "{stylesheet} lost its relative font references"
            );
            let font_dir = site
                .path()
                .join(stylesheet)
                .parent()
                .expect("stylesheet has a parent")
                .join("fonts");
            assert!(
                font_dir.join("KaTeX_AMS-Regular.woff2").is_file(),
                "{stylesheet} references a font that was not copied beside it"
            );
        }

        // Verbatim bytes, not a re-encoding of them.
        let written =
            fs::read(site.path().join("revealjs/dist/reveal.js")).expect("reveal.js is readable");
        let embedded = RevealJs::get("dist/reveal.js").expect("reveal.js is embedded");
        assert_eq!(written, embedded.data.as_ref());
    }

    #[test]
    fn write_payload_writes_every_embedded_file() {
        let site = site();
        write_payload(site.path()).expect("payload is written");

        let flattened = Katex::iter()
            .filter(|rel_path| rel_path.starts_with("dist/"))
            .count();
        let expected = RevealJs::iter().count() + Katex::iter().count() + flattened;
        assert_eq!(
            files_under(&site.path().join(PAYLOAD_DIR)).len(),
            expected,
            "the whole vendored tree is copied, including every theme font"
        );
    }

    #[test]
    fn write_payload_is_idempotent() {
        let site = site();
        write_payload(site.path()).expect("payload is written once");
        let first = files_under(site.path());

        write_payload(site.path()).expect("payload is written twice");
        let second = files_under(site.path());

        assert_eq!(first, second, "a rebuild overwrites the same file set");
        let written =
            fs::read(site.path().join("revealjs/dist/theme/black.css")).expect("theme is readable");
        let embedded = RevealJs::get("dist/theme/black.css").expect("theme is embedded");
        assert_eq!(written, embedded.data.as_ref());
    }

    #[test]
    fn payload_paths_lists_exactly_what_write_payload_writes() {
        let site = site();
        write_payload(site.path()).expect("payload is written");

        // Every path the plan treats as the tool's own was written, and the payload write produced
        // nothing else under the payload directory: the two lists cannot drift apart.
        for rel_path in payload_paths() {
            assert!(
                site.path().join(&rel_path).is_file(),
                "{rel_path} is listed but was not written"
            );
        }
        let written: HashSet<PathBuf> = files_under(&site.path().join(PAYLOAD_DIR))
            .into_iter()
            .map(|path| {
                path.strip_prefix(site.path())
                    .expect("the file is inside the site")
                    .to_path_buf()
            })
            .collect();
        let listed: HashSet<PathBuf> = payload_paths().into_iter().map(PathBuf::from).collect();
        assert_eq!(
            listed, written,
            "payload_paths() and write_payload must name the same files"
        );
    }

    #[test]
    fn write_live_client_writes_the_contract_path() {
        let site = site();
        write_live_client(site.path()).expect("live client is written");

        let written = site.path().join(LIVE_CLIENT_PATH);
        assert_eq!(written, site.path().join("__mkslides/live.js"));
        assert_eq!(
            fs::read_to_string(&written).expect("live client is readable"),
            LIVE_JS
        );
    }

    #[test]
    fn a_site_path_that_cannot_be_written_is_an_error_naming_the_file() {
        let site = site();
        let blocker = site.path().join(PAYLOAD_DIR);
        fs::write(&blocker, b"not a directory").expect("blocker file is written");

        let error = write_payload(site.path()).expect_err("a file where a directory belongs fails");
        let message = format!("{error:#}");
        assert!(
            message.contains(&blocker.display().to_string()),
            "the error names the destination path, got: {message}"
        );
    }
}
