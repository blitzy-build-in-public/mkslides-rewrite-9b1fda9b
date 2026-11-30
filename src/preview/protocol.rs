//! Request-path mapping for the `mkslides` custom protocol.
//!
//! The preview window loads `mkslides://localhost/`, and every asset it displays
//! afterwards — the index page, a deck page, the embedded reveal.js payload, an image a
//! deck references — arrives through the custom-protocol callback registered in
//! `crate::preview::window`. This module owns that callback's two halves: [`resolve`],
//! which turns a request path such as `/a/b/deck.html` into a file inside the built site
//! directory, and [`handle`], which reads that file into an HTTP response (FR-11).
//!
//! Nothing here needs a window, a display or a Webview runtime, so the whole mapping is
//! exercisable from a plain unit test (AAP 0.12.3 Layer 2), and nothing here prints: a
//! request that cannot be served is a `404` response, not a diagnostic.
//!
//! Path confinement is by construction rather than by post-hoc canonicalisation
//! (AAP 0.3.2, NFR-4): the request path is percent-decoded first, refused outright if it
//! contains `..`, a backslash or a NUL byte, and then rebuilt from `Component::Normal`
//! entries only. A path that survives cannot name a file outside the site root, so the
//! `404` for `%2e%2e/x` does not depend on a later check catching it.

use std::borrow::Cow;
use std::path::{Component, Path, PathBuf};

use percent_encoding::percent_decode_str;
use wry::http::header::CONTENT_TYPE;
use wry::http::{Request, Response, StatusCode};

/// Body of every `404` this module produces.
const NOT_FOUND_BODY: &[u8] = b"404 Not Found";

/// `Content-Type` of that body: it is a human-readable diagnostic, not a site asset.
const NOT_FOUND_CONTENT_TYPE: &str = "text/plain; charset=utf-8";

/// `Content-Type` for a file whose extension maps to no known media type.
const DEFAULT_CONTENT_TYPE: &str = "application/octet-stream";

/// File name served for a request that names a directory.
const INDEX_FILE: &str = "index.html";

/// What a request path maps to inside the served site directory.
///
/// Returned by [`resolve`] and consumed by [`handle`]. "Not found" is a normal protocol
/// outcome — a stale link, a deleted asset, a traversal attempt — so it is a variant
/// rather than an error, and it carries no diagnostic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    /// An existing regular file to serve, with the absolute path to read and the
    /// `Content-Type` its extension implies.
    File {
        /// Absolute path of the file to serve, inside the site root.
        path: PathBuf,
        /// `Content-Type` for the response body, taken from the file extension and
        /// defaulting to `application/octet-stream`.
        mime: &'static str,
    },
    /// The request names no servable file: it escaped the site root, named a missing
    /// file, named a directory without `index.html`, or did not percent-decode to UTF-8.
    NotFound,
}

/// Maps a custom-protocol request path to the file that serves it (FR-11).
///
/// `root` is the site directory; `request_path` is the path half of the request URI,
/// which always starts with `/`. `/` and the empty path serve `<root>/index.html`, a path
/// ending in `/` serves that directory's `index.html`, any other path serves that relative
/// file, and a path that after percent-decoding contains `..`, a backslash, a NUL byte or
/// an absolute prefix — or that names something that is not an existing regular file —
/// returns [`Resolution::NotFound`] (NFR-4).
///
/// Only `Component::Normal` entries are ever pushed onto the root, so the request path itself
/// cannot name a file outside `root`. A symbolic link already inside the site tree is resolved
/// by the filesystem like any other path component, which the builder never creates: it copies
/// the assets it references into the site tree rather than linking them. No file content is read
/// here; [`handle`] does that, which keeps this function cheap enough to be the unit of the
/// mapping tests.
pub fn resolve(root: &Path, request_path: &str) -> Resolution {
    // Decode first. The checks below run on the decoded text, which is what makes the
    // escaped spellings of traversal (`%2e%2e/`, `..%2f`, `%5c`) indistinguishable from
    // their literal forms by the time anything touches the filesystem.
    let Ok(decoded) = percent_decode_str(request_path).decode_utf8() else {
        return Resolution::NotFound;
    };

    // `..` is refused anywhere in the path rather than only as a whole component (`..%2fb`
    // decodes to `../b`), which deliberately also refuses an innocent `a..b.png`: no asset this
    // tool writes needs `..` in its name, and one uniform rule is easier to audit than two. A
    // backslash is a Windows separator and a NUL byte ends a C string, so both are refused on
    // every platform rather than only where they act.
    if decoded.contains("..") || decoded.contains('\\') || decoded.contains('\0') {
        return Resolution::NotFound;
    }

    // The URI path always begins with the single `/` that separates the authority from the
    // path; that character is the separator, not a filesystem root, so it is stripped once.
    // A path still absolute afterwards — `//etc/passwd` keeps a second slash, and a
    // Windows prefix such as `C:` roots it — names something outside the site tree.
    let relative = decoded.strip_prefix('/').unwrap_or(&decoded);
    if Path::new(relative).has_root() {
        return Resolution::NotFound;
    }

    let mut target = root.to_path_buf();
    let mut components = 0usize;
    for component in Path::new(relative).components() {
        match component {
            Component::Normal(name) => {
                target.push(name);
                components += 1;
            }
            // `.` and repeated separators are a no-op: they cannot move the path out of
            // the root, and refusing them would reject the harmless `/a/./b.html`.
            Component::CurDir => {}
            // `..` was refused above and a root or prefix cannot appear in a relative
            // path; reaching either means a spelling slipped past those checks, so fail
            // closed instead of interpreting it.
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Resolution::NotFound;
            }
        }
    }

    // `/` (no components at all) and a path whose final character is `/` name a
    // directory, and a directory is served by its index page.
    if components == 0 || decoded.ends_with('/') {
        target.push(INDEX_FILE);
    }

    // A request that omitted the trailing slash (`/a/b`) still names a directory once it
    // reaches the filesystem; serve its index page too. A directory without one stays a
    // 404 — the protocol never lists a directory.
    if !is_regular_file(&target) && target.is_dir() {
        target.push(INDEX_FILE);
    }

    if !is_regular_file(&target) {
        return Resolution::NotFound;
    }

    // `first_raw` keeps the media type a `&'static str`, and the default covers an
    // extension no registry knows (AAP 0.9.3).
    let mime = mime_guess::from_path(&target)
        .first_raw()
        .unwrap_or(DEFAULT_CONTENT_TYPE);

    Resolution::File { path: target, mime }
}

/// Builds the response for one custom-protocol request (FR-11).
///
/// Serves the file [`resolve`] names with its `Content-Type`, or a `404` with the body
/// `404 Not Found` when the mapping fails or the file cannot be read. See the contract
/// table in AAP 0.9.3: `/` maps to `index.html`, a path ending in `/` to that directory's
/// `index.html`, any other path to that relative file, and a missing file, a directory
/// without `index.html`, or a path containing `..`, a backslash, a NUL byte or an absolute
/// prefix is a `404`.
///
/// Responses carry no cache headers, so a reload always re-reads the file.
pub fn handle(root: &Path, req: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    // Only the path is read — never the authority, scheme, method, headers or body. On
    // Windows `wry` rewrites `mkslides://localhost/x` to `http://mkslides.localhost/x`
    // before navigating and filters incoming requests on that prefix, so a handler keyed
    // on `uri().path()` behaves identically on Linux, macOS and Windows (AAP 0.9.3,
    // 0.3.3). `Uri::path()` already excludes the query string, so `?showNotes=true` and
    // `?print-pdf` need no special handling.
    match resolve(root, req.uri().path()) {
        Resolution::File { path, mime } => match std::fs::read(&path) {
            Ok(bytes) => response(StatusCode::OK, mime, Cow::Owned(bytes)),
            // The file can disappear between the stat in `resolve` and this read, so an IO
            // error is reported as the same 404 a missing file produces.
            Err(_) => not_found(),
        },
        Resolution::NotFound => not_found(),
    }
}

/// Builds the `404` response shared by every unresolvable request.
fn not_found() -> Response<Cow<'static, [u8]>> {
    response(
        StatusCode::NOT_FOUND,
        NOT_FOUND_CONTENT_TYPE,
        Cow::Borrowed(NOT_FOUND_BODY),
    )
}

/// Assembles a response from a status, a `Content-Type` and a body.
///
/// The builder only fails on a value the HTTP types reject, which the fixed constants here
/// cannot produce, but a panic inside a protocol handler takes the preview window down, so
/// a rejected header degrades to a header-less `404` instead. No cache header is set on
/// either path, deliberately: a reload must re-read the file.
fn response(
    status: StatusCode,
    content_type: &'static str,
    body: Cow<'static, [u8]>,
) -> Response<Cow<'static, [u8]>> {
    match Response::builder()
        .status(status)
        .header(CONTENT_TYPE, content_type)
        .body(body)
    {
        Ok(response) => response,
        Err(_) => {
            let mut fallback = Response::new(Cow::Borrowed(NOT_FOUND_BODY));
            *fallback.status_mut() = StatusCode::NOT_FOUND;
            fallback
        }
    }
}

/// Reports whether `path` is an existing regular file.
///
/// A directory, a missing path, a broken symlink or a path this process may not stat all
/// answer `false`, which is exactly the set of cases the protocol serves as a `404`.
fn is_regular_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
}

#[cfg(test)]
mod tests {
    // Fixture setup here uses `expect`: a failure in this module is a failing test, not a
    // request path the protocol runs at serve time.

    use super::*;
    use tempfile::TempDir;
    use wry::http::header::CONTENT_TYPE;

    /// Creates the site tree every case below is mapped against.
    ///
    /// `empty/` holds a file but no `index.html`, so it covers the "directory without an
    /// index page" case on its own, while `img/pic one.png` and `naïve.html` carry the
    /// space and non-ASCII names whose hrefs the index percent-encodes.
    fn site() -> TempDir {
        let dir = tempfile::tempdir().expect("temp dir");
        write(dir.path(), "index.html", b"index page");
        write(dir.path(), "a/b/index.html", b"nested index page");
        write(dir.path(), "a/b/deck.html", b"nested deck");
        write(dir.path(), "img/pic one.png", b"pic one");
        write(dir.path(), "naïve.html", b"non-ascii name");
        write(dir.path(), "style.css", b"body {}");
        write(dir.path(), "app.js", b"void 0;");
        write(dir.path(), "pic.png", b"png bytes");
        write(dir.path(), "unknown.mkslides", b"unknown extension");
        write(dir.path(), "empty/notes.txt", b"notes");
        dir
    }

    fn write(root: &Path, relative: &str, contents: &[u8]) {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("fixture directory");
        }
        std::fs::write(path, contents).expect("fixture file");
    }

    fn file(path: PathBuf, mime: &'static str) -> Resolution {
        Resolution::File { path, mime }
    }

    /// Drives `handle` the way the preview window does: a request whose authority is the
    /// protocol host and whose path is the asset path.
    fn serve(dir: &TempDir, uri_path: &str) -> Response<Cow<'static, [u8]>> {
        let request = Request::builder()
            .uri(format!("mkslides://localhost{uri_path}"))
            .body(Vec::new())
            .expect("request");
        handle(dir.path(), request)
    }

    fn content_type<'a>(response: &'a Response<Cow<'static, [u8]>>) -> &'a str {
        response
            .headers()
            .get(CONTENT_TYPE)
            .expect("content type header")
            .to_str()
            .expect("ascii content type")
    }

    #[test]
    fn root_serves_the_index_page() {
        let dir = site();
        let expected = file(dir.path().join("index.html"), "text/html");
        assert_eq!(resolve(dir.path(), "/"), expected);
        assert_eq!(resolve(dir.path(), ""), expected);
    }

    #[test]
    fn trailing_slash_serves_that_directory_index() {
        let dir = site();
        assert_eq!(
            resolve(dir.path(), "/a/b/"),
            file(dir.path().join("a/b/index.html"), "text/html")
        );
    }

    #[test]
    fn bare_directory_serves_its_index() {
        let dir = site();
        assert_eq!(
            resolve(dir.path(), "/a/b"),
            file(dir.path().join("a/b/index.html"), "text/html")
        );
    }

    #[test]
    fn directory_without_an_index_is_not_found() {
        let dir = site();
        assert_eq!(resolve(dir.path(), "/empty/"), Resolution::NotFound);
        assert_eq!(resolve(dir.path(), "/empty"), Resolution::NotFound);
    }

    #[test]
    fn nested_file_is_served() {
        let dir = site();
        assert_eq!(
            resolve(dir.path(), "/a/b/deck.html"),
            file(dir.path().join("a/b/deck.html"), "text/html")
        );
    }

    #[test]
    fn missing_file_is_not_found() {
        let dir = site();
        assert_eq!(resolve(dir.path(), "/missing.html"), Resolution::NotFound);
    }

    #[test]
    fn current_directory_components_are_ignored() {
        let dir = site();
        assert_eq!(
            resolve(dir.path(), "/./a/./b/deck.html"),
            file(dir.path().join("a/b/deck.html"), "text/html")
        );
        assert_eq!(
            resolve(dir.path(), "/."),
            file(dir.path().join("index.html"), "text/html")
        );
    }

    #[test]
    fn traversal_spellings_are_refused() {
        let dir = site();
        for request_path in [
            "../x",
            "/../secret.txt",
            "%2e%2e/x",
            "/%2e%2e/secret.txt",
            "/a/..%2fb",
            "/..%2fsecret.txt",
            "/a/.%2e/b",
        ] {
            assert_eq!(
                resolve(dir.path(), request_path),
                Resolution::NotFound,
                "{request_path} must not resolve"
            );
        }
    }

    #[test]
    fn separator_and_nul_spellings_are_refused() {
        let dir = site();
        for request_path in [
            "/a\\b",
            "/a%00b",
            "//etc/passwd",
            "%5c..%5cx",
            "%5cx",
            "/index.html%00",
        ] {
            assert_eq!(
                resolve(dir.path(), request_path),
                Resolution::NotFound,
                "{request_path} must not resolve"
            );
        }
    }

    #[test]
    fn undecodable_paths_are_refused() {
        let dir = site();
        for request_path in ["/%ff", "/na%C3%AFve.html%ff", "/%fe%fe"] {
            assert_eq!(
                resolve(dir.path(), request_path),
                Resolution::NotFound,
                "{request_path} must not resolve"
            );
        }
    }

    #[test]
    fn percent_encoded_and_non_ascii_names_are_decoded() {
        let dir = site();
        assert_eq!(
            resolve(dir.path(), "/img/pic%20one.png"),
            file(dir.path().join("img/pic one.png"), "image/png")
        );
        assert_eq!(
            resolve(dir.path(), "/naïve.html"),
            file(dir.path().join("naïve.html"), "text/html")
        );
        assert_eq!(
            resolve(dir.path(), "/na%C3%AFve.html"),
            file(dir.path().join("naïve.html"), "text/html")
        );
    }

    #[test]
    fn content_type_follows_the_extension() {
        let dir = site();
        assert_eq!(content_type(&serve(&dir, "/index.html")), "text/html");
        assert_eq!(content_type(&serve(&dir, "/style.css")), "text/css");
        assert_eq!(content_type(&serve(&dir, "/pic.png")), "image/png");
        // Read the `.js` mapping back out of the registry instead of choosing between the
        // competing values by hand.
        let javascript = mime_guess::from_path("app.js")
            .first_raw()
            .expect("js media type");
        assert_eq!(content_type(&serve(&dir, "/app.js")), javascript);
        // `.xyz` is no stand-in for "unknown": the pinned registry maps it to a media type of
        // its own, so the default is proved with an extension the registry reports as unknown.
        assert!(mime_guess::from_path("unknown.mkslides")
            .first_raw()
            .is_none());
        assert_eq!(
            content_type(&serve(&dir, "/unknown.mkslides")),
            "application/octet-stream"
        );
    }

    #[test]
    fn handle_serves_bytes_without_cache_headers() {
        let dir = site();
        let response = serve(&dir, "/a/b/deck.html");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.body().as_ref(), b"nested deck".as_slice());
        assert_eq!(content_type(&response), "text/html");
        // One header, and no caching header among them: a reload must re-read the file.
        assert_eq!(response.headers().len(), 1);
        for header in ["cache-control", "etag", "last-modified", "expires"] {
            assert!(
                response.headers().get(header).is_none(),
                "{header} must not be set"
            );
        }
    }

    #[test]
    fn handle_serves_the_root_as_the_index_page() {
        let dir = site();
        let response = serve(&dir, "/");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.body().as_ref(), b"index page".as_slice());
    }

    #[test]
    fn handle_returns_404_for_a_missing_file() {
        let dir = site();
        let response = serve(&dir, "/missing.html");
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(response.body().as_ref(), b"404 Not Found".as_slice());
        assert_eq!(content_type(&response), "text/plain; charset=utf-8");
    }

    #[test]
    fn handle_returns_404_for_a_traversal_attempt() {
        let dir = site();
        let response = serve(&dir, "/%2e%2e/secret.txt");
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(response.body().as_ref(), b"404 Not Found".as_slice());
    }

    #[test]
    fn handle_returns_404_for_a_directory_without_index() {
        let dir = site();
        assert_eq!(serve(&dir, "/empty/").status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn query_strings_do_not_change_the_mapping() {
        let dir = site();
        assert_eq!(
            content_type(&serve(&dir, "/a/b/deck.html?print-pdf")),
            "text/html"
        );
        assert_eq!(
            serve(&dir, "/a/b/deck.html?showNotes=true").status(),
            StatusCode::OK
        );
    }

    #[test]
    fn windows_style_authority_serves_the_same_file() {
        // On Windows `wry` rewrites the scheme to `http://mkslides.localhost/…`; because
        // `handle` reads only the path, the same file comes back.
        let dir = site();
        let request = Request::builder()
            .uri("http://mkslides.localhost/a/b/deck.html")
            .body(Vec::new())
            .expect("request");
        let response = handle(dir.path(), request);
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.body().as_ref(), b"nested deck".as_slice());
    }
}
