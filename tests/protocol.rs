//! Integration tests for the `mkslides` custom protocol (AAP 0.12.3, Layer 2).
//!
//! These tests drive `mkslides::preview::protocol::{resolve, handle}` directly, so the whole
//! request-path contract of AAP 0.9.3 — the mapping, the `Content-Type` a response carries, the
//! byte-range handling `handle` honours for a media element, and every confinement rejection
//! behind NFR-4 — is proved with no window, no display and no Webview runtime. The mapping is
//! asserted through `resolve`; the status, headers and body are asserted through `handle`, which
//! is how the preview window reaches both.
//!
//! Every tree these tests resolve against is built inside a `tempfile::TempDir`, so nothing is
//! written into the repository and no two test binaries share a directory.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use mkslides::preview::protocol::{handle, resolve, Resolution};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use tempfile::TempDir;
use wry::http::header::CONTENT_TYPE;
use wry::http::{Request, Response, StatusCode};

/// Bytes of the fixture's PNG. Only the round trip through the protocol matters, not the image.
const PNG_BYTES: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0xff];

/// Bytes of the fixture whose name carries two consecutive dots. That name is one `Normal` path
/// component the builder copies into the site tree, not a traversal, so the protocol serves it.
const DOUBLE_DOT_PNG_BYTES: &[u8] = b"double-dot png bytes";

/// Characters an href leaves unencoded: the unreserved set of RFC 3986 plus `/`, because the
/// segments of a site-relative path are joined by a separator that is not data itself.
const UNRESERVED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~')
    .remove(b'/');

/// Builds the site tree every case below is resolved against.
///
/// The site root is a child of the temporary directory and `secret.txt` is written beside it,
/// outside the root: a handler that escaped the root would find a real file there, so the
/// traversal cases prove confinement instead of merely reporting a `404` for a path that could
/// never have resolved anyway.
///
/// `empty/` holds no `index.html`, which covers the "directory without an index page" row, and
/// `pic one.png` and `naïve/café.html` carry the space and non-ASCII names whose hrefs the index
/// builder percent-encodes. `a..b.png` carries two consecutive dots inside one name — a single
/// path component the builder copies, which the resolver must serve rather than refuse.
fn site() -> TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = site_root(&dir);
    write(&root, "index.html", b"ROOT-INDEX");
    write(&root, "a/index.html", b"A-INDEX");
    write(&root, "a/b/deck.html", b"DECK");
    write(&root, "a/b/note.txt", b"TEXT");
    write(&root, "pic one.png", PNG_BYTES);
    write(&root, "a..b.png", DOUBLE_DOT_PNG_BYTES);
    write(&root, "naïve/café.html", b"NON-ASCII");
    write(&root, "style.css", b"body {}");
    write(&root, "app.js", b"void 0;");
    write(&root, "blob.bin", &[0x00, 0x01, 0x02, 0xff]);
    std::fs::create_dir_all(root.join("empty")).expect("empty directory");
    write(dir.path(), "secret.txt", b"SECRET");
    dir
}

/// The served site root inside a fixture tree.
fn site_root(dir: &TempDir) -> PathBuf {
    dir.path().join("site")
}

/// Writes one fixture file, creating its parent directories.
fn write(root: &Path, relative: &str, contents: &[u8]) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("fixture directory");
    }
    std::fs::write(&path, contents).expect("fixture file");
}

/// The path a resolution names, panicking when it names nothing.
fn target(resolution: &Resolution) -> &Path {
    match resolution {
        Resolution::File { path, .. } => path,
        Resolution::NotFound => panic!("expected a resolved file, got {resolution:?}"),
    }
}

/// Sends one request the way the preview window does and returns the whole response.
fn serve(root: &Path, request_path: &str) -> Response<Cow<'static, [u8]>> {
    let request = Request::builder()
        .uri(request_path)
        .body(Vec::new())
        .expect("request path is a valid URI");
    handle(root, request)
}

/// Sends one request carrying a `Range` header, the way a media element asks for a span.
fn serve_range(root: &Path, request_path: &str, range: &str) -> Response<Cow<'static, [u8]>> {
    let request = Request::builder()
        .uri(request_path)
        .header("range", range)
        .body(Vec::new())
        .expect("request path is a valid URI and the range is a valid header value");
    handle(root, request)
}

/// One response header's value, or the empty string when the response carries no such header.
fn header_value<'a>(response: &'a Response<Cow<'static, [u8]>>, name: &str) -> &'a str {
    response.headers().get(name).map_or("", |value| {
        value.to_str().expect("the header value is ASCII")
    })
}

/// The status code `handle` answers with for one request path.
fn status(root: &Path, request_path: &str) -> u16 {
    serve(root, request_path).status().as_u16()
}

/// The `Content-Type` a response carries; every response here sets one.
fn content_type_of<'a>(response: &'a Response<Cow<'static, [u8]>>) -> &'a str {
    response
        .headers()
        .get(CONTENT_TYPE)
        .expect("every response carries a Content-Type")
        .to_str()
        .expect("the Content-Type is ASCII")
}

/// The `Content-Type` `handle` answers with for one request path.
fn content_type(root: &Path, request_path: &str) -> String {
    content_type_of(&serve(root, request_path)).to_owned()
}

/// Percent-encodes a site-relative path the way the index builder writes a deck href.
///
/// The unreserved characters of RFC 3986 plus `/` are left alone and everything else — spaces,
/// non-ASCII bytes — is encoded, which is the other half of the rule `resolve` decodes (AAP
/// 0.1.1). Encoding here with the same crate the handler decodes with keeps the two sides of the
/// contract checked against one implementation rather than against a hand-copied string.
fn encoded_href(relative: &str) -> String {
    format!("/{}", utf8_percent_encode(relative, UNRESERVED))
}

#[test]
fn root_resolves_to_index_html() {
    let dir = site();
    let root = site_root(&dir);
    assert_eq!(
        resolve(&root, "/"),
        Resolution::File {
            path: root.join("index.html"),
            mime: "text/html",
        }
    );
    assert!(target(&resolve(&root, "/")).is_file());
}

#[test]
fn directory_path_resolves_to_its_index() {
    let dir = site();
    let root = site_root(&dir);
    assert_eq!(
        resolve(&root, "/a/"),
        Resolution::File {
            path: root.join("a").join("index.html"),
            mime: "text/html",
        }
    );
}

#[test]
fn nested_file_resolves_to_itself() {
    let dir = site();
    let root = site_root(&dir);
    assert_eq!(
        resolve(&root, "/a/b/deck.html"),
        Resolution::File {
            path: root.join("a").join("b").join("deck.html"),
            mime: "text/html",
        }
    );
}

#[test]
fn missing_file_is_not_found() {
    let dir = site();
    let root = site_root(&dir);
    assert_eq!(resolve(&root, "/missing.html"), Resolution::NotFound);
}

#[test]
fn directory_without_index_is_not_found() {
    let dir = site();
    let root = site_root(&dir);
    assert!(root.join("empty").is_dir(), "fixture directory must exist");
    assert_eq!(resolve(&root, "/empty/"), Resolution::NotFound);
}

#[test]
fn percent_encoded_space_is_decoded() {
    let dir = site();
    let root = site_root(&dir);
    assert_eq!(
        resolve(&root, "/pic%20one.png"),
        Resolution::File {
            path: root.join("pic one.png"),
            mime: "image/png",
        }
    );
}

#[test]
fn non_ascii_name_resolves() {
    let dir = site();
    let root = site_root(&dir);
    let expected = Resolution::File {
        path: root.join("naïve").join("café.html"),
        mime: "text/html",
    };
    assert_eq!(resolve(&root, "/na%C3%AFve/caf%C3%A9.html"), expected);
    // The href the index builder would emit for that file decodes to the same mapping.
    assert_eq!(
        encoded_href("naïve/café.html"),
        "/na%C3%AFve/caf%C3%A9.html"
    );
    assert_eq!(resolve(&root, &encoded_href("naïve/café.html")), expected);
}

#[test]
fn dot_segments_are_normalised() {
    // `src/preview/protocol.rs` treats a `.` component as a no-op rather than refusing it, so a
    // request carrying one resolves to the file the plain path names.
    let dir = site();
    let root = site_root(&dir);
    assert_eq!(
        resolve(&root, "/a/./b/deck.html"),
        Resolution::File {
            path: root.join("a").join("b").join("deck.html"),
            mime: "text/html",
        }
    );
}

#[test]
fn parent_traversal_is_not_found() {
    let dir = site();
    let root = site_root(&dir);
    // The target a handler would escape to really exists, so this case fails if confinement
    // breaks instead of passing on a path that could never have resolved anyway (NFR-4).
    let outsider = dir.path().join("secret.txt");
    assert!(outsider.is_file(), "the outside fixture file must exist");

    for request_path in [
        "/../secret.txt",
        "/%2e%2e/secret.txt",
        "/a/..%2fb",
        "/a/../index.html",
        "/a/..%2Findex.html",
    ] {
        assert_eq!(
            resolve(&root, request_path),
            Resolution::NotFound,
            "{request_path} must not resolve"
        );
        assert_eq!(
            status(&root, request_path),
            404,
            "{request_path} must be a 404"
        );
    }
}

#[test]
fn double_dot_file_name_is_served() {
    // `a..b.png` is one `Normal` component, not a traversal: `src/builder/assets_copy.rs` copies
    // such an asset into the site tree and the generated page links it, so the protocol must serve
    // it exactly as `file://` serves it (AAP 0.4.6). Only a `..` component is refused.
    let dir = site();
    let root = site_root(&dir);
    let expected = Resolution::File {
        path: root.join("a..b.png"),
        mime: "image/png",
    };
    for request_path in ["/a..b.png", "/a%2E%2Eb.png"] {
        assert_eq!(resolve(&root, request_path), expected, "{request_path}");
    }
    let response = serve(&root, "/a..b.png");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.body().as_ref(), DOUBLE_DOT_PNG_BYTES);
}

#[test]
fn backslash_path_is_not_found() {
    // A backslash is a path separator on Windows, so it is refused on every platform rather than
    // only where it acts: `/a\b` and `%5c` are the same request spelled two ways.
    let dir = site();
    let root = site_root(&dir);
    for request_path in ["/a\\b", "/a%5Cb"] {
        assert_eq!(
            resolve(&root, request_path),
            Resolution::NotFound,
            "{request_path} must not resolve"
        );
    }
}

#[test]
fn nul_byte_is_not_found() {
    let dir = site();
    let root = site_root(&dir);
    assert_eq!(resolve(&root, "/a%00b"), Resolution::NotFound);
}

#[test]
fn absolute_prefix_is_not_found() {
    let dir = site();
    let root = site_root(&dir);
    assert_eq!(resolve(&root, "//etc/passwd"), Resolution::NotFound);
    // Whatever does resolve stays inside the site root — the property NFR-4 states.
    for request_path in [
        "/",
        "/a/",
        "/a/b/deck.html",
        "/pic%20one.png",
        "/na%C3%AFve/caf%C3%A9.html",
    ] {
        let resolution = resolve(&root, request_path);
        assert!(
            target(&resolution).starts_with(&root),
            "{request_path} must stay inside the site root"
        );
    }
}

#[test]
fn invalid_utf8_percent_encoding_is_not_found() {
    // `%ff` is a valid URI path segment but not a valid UTF-8 byte, so the path cannot name a
    // file and is refused instead of being lossily decoded.
    let dir = site();
    let root = site_root(&dir);
    assert_eq!(resolve(&root, "/%ff.html"), Resolution::NotFound);
}

#[test]
fn root_returns_200_with_html() {
    let dir = site();
    let root = site_root(&dir);
    let response = serve(&root, "/");
    assert_eq!(response.status(), StatusCode::OK);
    assert!(content_type_of(&response).starts_with("text/html"));
    assert_eq!(response.body().as_ref(), b"ROOT-INDEX".as_slice());
}

#[test]
fn missing_returns_404() {
    let dir = site();
    let root = site_root(&dir);
    assert_eq!(resolve(&root, "/missing.html"), Resolution::NotFound);
    assert_eq!(status(&root, "/missing.html"), 404);
}

#[test]
fn content_type_per_extension() {
    let dir = site();
    let root = site_root(&dir);
    assert_eq!(content_type(&root, "/index.html"), "text/html");
    assert_eq!(content_type(&root, "/pic%20one.png"), "image/png");
    // `.css` and `.js` are compared against the registry's own label, so the assertion follows
    // the crate the handler uses instead of a hand-copied string whose spelling the mime database
    // is free to change between releases (AAP 0.3.1).
    for (request_path, name) in [("/style.css", "x.css"), ("/app.js", "x.js")] {
        assert_eq!(
            content_type(&root, request_path),
            mime_guess::from_path(name)
                .first_or_octet_stream()
                .to_string(),
            "{request_path}"
        );
    }
    // The answer the handler documents for an extension it does not recognise: the pinned
    // registry labels `.bin` as `application/octet-stream` as well, so a registry hit and the
    // fallback for an unknown extension agree on the same value.
    assert_eq!(content_type(&root, "/blob.bin"), "application/octet-stream");
}

#[test]
fn no_cache_headers() {
    let dir = site();
    let root = site_root(&dir);
    let response = serve(&root, "/a/b/deck.html");
    assert_eq!(response.status(), StatusCode::OK);
    for header in ["cache-control", "expires", "etag", "last-modified"] {
        assert!(
            response.headers().get(header).is_none(),
            "{header} must not be set, so a reload re-reads the file"
        );
    }
}

#[test]
fn byte_range_returns_partial_content() {
    let dir = site();
    let root = site_root(&dir);
    // `a/b/note.txt` holds "TEXT": four bytes, so `bytes=1-2` is the two in the middle.
    let response = serve_range(&root, "/a/b/note.txt", "bytes=1-2");
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(response.body().as_ref(), b"EX".as_slice());
    // The media type follows the extension on a `206` exactly as it does on a `200`.
    assert_eq!(
        content_type_of(&response),
        mime_guess::from_path("x.txt")
            .first_or_octet_stream()
            .to_string()
    );
    assert_eq!(header_value(&response, "content-range"), "bytes 1-2/4");
    // `Accept-Ranges` is what tells a media element it may seek instead of downloading the file,
    // and it rides on the whole-file answer as well.
    let whole = serve(&root, "/a/b/note.txt");
    assert_eq!(whole.status(), StatusCode::OK);
    assert_eq!(whole.body().as_ref(), b"TEXT".as_slice());
    assert_eq!(header_value(&whole, "accept-ranges"), "bytes");
    assert_eq!(header_value(&response, "accept-ranges"), "bytes");
    // Neither answer carries a cache header: a reload, ranged or not, re-reads the file.
    for response in [&response, &whole] {
        for name in ["cache-control", "expires", "etag", "last-modified"] {
            assert!(
                response.headers().get(name).is_none(),
                "{name} must not be set on a ranged answer either"
            );
        }
    }
}

#[test]
fn unsatisfiable_range_returns_416() {
    let dir = site();
    let root = site_root(&dir);
    // The file is four bytes long, so byte four does not exist.
    let response = serve_range(&root, "/a/b/note.txt", "bytes=4-");
    assert_eq!(response.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    // `bytes */<len>` tells the client how long the file is, so it can ask for a span inside it.
    assert_eq!(header_value(&response, "content-range"), "bytes */4");
    assert_eq!(
        response.body().as_ref(),
        b"416 Range Not Satisfiable".as_slice()
    );
    // A range this handler cannot read is ignored instead, so the whole file answers 200.
    let ignored = serve_range(&root, "/a/b/note.txt", "bytes=0-1,3-3");
    assert_eq!(ignored.status(), StatusCode::OK);
    assert_eq!(ignored.body().as_ref(), b"TEXT".as_slice());
}

#[test]
fn body_matches_file_contents() {
    let dir = site();
    let root = site_root(&dir);
    let on_disk =
        std::fs::read(root.join("a").join("b").join("note.txt")).expect("fixture text file");
    let response = serve(&root, "/a/b/note.txt");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.body().as_ref(), on_disk.as_slice());
}

#[test]
fn windows_style_host_path_is_irrelevant() {
    // On Windows `wry` rewrites `mkslides://localhost/x` to `http://mkslides.localhost/x` before
    // navigating. The handler reads only the URI path, so the same file comes back either way and
    // the preview needs no second code path.
    let dir = site();
    let root = site_root(&dir);
    let rewritten = Request::builder()
        .uri("http://mkslides.localhost/a/b/deck.html")
        .body(Vec::new())
        .expect("rewritten request is a valid URI");
    let response = handle(&root, rewritten);
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.body().as_ref(), b"DECK".as_slice());
    assert_eq!(status(&root, "/a/b/deck.html"), 200);
}
