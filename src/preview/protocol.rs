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
//! carries a `..` component, a backslash or a NUL byte, and then rebuilt from
//! `Component::Normal` entries only. A path that survives cannot name a file outside the site
//! root, so the `404` for `%2e%2e/x` does not depend on a later check catching it.
//!
//! Only a `..` *component* is refused, never two dots inside a file name: `a..b.png` is one
//! `Normal` component that `crate::builder::assets_copy` copies into the site tree and a deck
//! page links, so refusing it here would be the one place where the preview and a `file://` view
//! of the same site diverge (AAP 0.4.6, 0.9.3).
//!
//! One request's response body is a single buffer, because that is the shape the platform's
//! custom-protocol callback takes — there is no stream to hand a large file to. The peak memory
//! of a request is therefore the byte span that request asks for, which is the whole file only
//! when the client sends no `Range`; `Accept-Ranges: bytes` on every file body is what tells a
//! media element it may seek, and so bound that span ([`handle`], AAP 0.9.3).

use std::borrow::Cow;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

use percent_encoding::percent_decode_str;
use wry::http::header::{
    HeaderName, HeaderValue, ACCEPT_RANGES, CONTENT_RANGE, CONTENT_TYPE, RANGE,
};
use wry::http::{Request, Response, StatusCode};

/// Body of every `404` this module produces.
const NOT_FOUND_BODY: &[u8] = b"404 Not Found";

/// Body of every `416` this module produces: the client asked for bytes that do not exist.
const RANGE_NOT_SATISFIABLE_BODY: &[u8] = b"416 Range Not Satisfiable";

/// `Content-Type` of both bodies above: they are human-readable diagnostics, not site assets.
const TEXT_PLAIN_CONTENT_TYPE: &str = "text/plain; charset=utf-8";

/// The only range unit this handler implements (RFC 9110 §14.1). It is what `Accept-Ranges`
/// advertises and what a `Range` header must name for the header to be honoured.
const BYTES_UNIT: &str = "bytes";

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
/// file, and a path that after percent-decoding carries a `..` component, a backslash, a NUL
/// byte or an absolute prefix — or that names something that is not an existing regular file —
/// returns [`Resolution::NotFound`] (NFR-4).
///
/// `..` is refused as a path component and not as a substring, so a legitimate file named
/// `a..b.png` resolves like any other name: AAP 0.4.6 has a site work unchanged from `file://`,
/// from this protocol and from any static host, and AAP 0.9.3's own algorithm walks `Normal`
/// components, which is what keeps the refusal sufficient (NFR-4).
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

    // A `..` *component* is what confinement has to refuse: it is the only spelling that moves
    // the resolved path out of the site root, and every traversal form in AAP 0.9.3's table
    // (`/../x`, `%2e%2e/x`, `..%2fb`) decodes to one. Testing the two characters anywhere in the
    // path would instead refuse an innocent `a..b.png` — a single `Normal` component that
    // `crate::builder::assets_copy` copies into the site tree and that a deck page links — and
    // the preview would answer 404 for a file the `file://` copy of the same site serves, which
    // AAP 0.4.6 forbids. The component walk below fails closed on `ParentDir`, so this test and
    // the walk agree and neither depends on the other. A backslash is a Windows separator and a
    // NUL byte ends a C string, so both are still refused wherever they appear rather than only
    // where they act.
    if decoded.split('/').any(|segment| segment == "..")
        || decoded.contains('\\')
        || decoded.contains('\0')
    {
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
/// without `index.html`, or a path carrying a `..` component, a backslash, a NUL byte or an
/// absolute prefix is a `404`.
///
/// A `Range` request header is honoured. A satisfiable single byte range answers `206` with
/// `Content-Range` and only that span is read from disk; a range no byte of which exists answers
/// `416` with `Content-Range: bytes */<len>`; and every other `Range` value — several ranges, a
/// unit other than `bytes`, a syntax this handler does not read — is ignored, which RFC 9110 §14.2
/// permits, so the whole file is served with `200`. Every file body carries `Accept-Ranges: bytes`,
/// because a media element asks for a span only once it is told it may. That span, not the file, is
/// what one request's memory holds: the platform's custom-protocol callback returns a complete body
/// buffer, so there is no stream to hand a large file to (see the module documentation).
///
/// Responses carry no cache headers, so a reload always re-reads the file (AAP 0.9.3).
pub fn handle(root: &Path, req: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    // The path is the only input to the mapping — never the authority, scheme, method or body — so
    // one mapping serves every platform. On Windows `wry` rewrites `mkslides://localhost/x` to
    // `http://mkslides.localhost/x` before navigating and filters incoming requests on that prefix,
    // so a handler keyed on `uri().path()` behaves identically there (AAP 0.9.3, 0.3.3).
    // `Uri::path()` already excludes the query string, so `?showNotes=true` and `?print-pdf` need
    // no special handling.
    //
    // `Range` is the one header read, and it frames the body rather than the mapping: a media
    // element seeks by asking for a span of the same file the path already names.
    let range = req.headers().get(RANGE).and_then(parse_range);
    match resolve(root, req.uri().path()) {
        Resolution::File { path, mime } => serve_file(&path, mime, range),
        Resolution::NotFound => not_found(),
    }
}

/// One byte range a client asked for, in the three forms RFC 9110 §14.1 defines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ByteRange {
    /// `bytes=<first>-<last>`, both positions as the header spells them, `last` inclusive.
    FromTo(u64, u64),
    /// `bytes=<first>-`: from that byte to the end of the representation.
    From(u64),
    /// `bytes=-<length>`: the last `length` bytes of the representation.
    Suffix(u64),
}

/// What a `Range` header asks of a representation of known length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ByteSpan {
    /// Serve the whole representation with `200`.
    Whole,
    /// Serve `length` bytes starting at `start` with `206`.
    Part { start: u64, length: u64 },
    /// Serve `416`: the header is well formed, but no byte it names exists.
    Unsatisfiable,
}

/// Reads a `Range` request header into the range it asks for.
///
/// Returns `None` for every header this handler will not act on: a value that is not ASCII, a unit
/// other than `bytes`, several ranges (which would need a multipart body), or a syntax that is none
/// of the three forms above. RFC 9110 §14.2 lets a server ignore such a header, and ignoring it
/// answers `200` with the whole representation, which is what a client that mis-spoke can use.
fn parse_range(value: &HeaderValue) -> Option<ByteRange> {
    let text = value.to_str().ok()?;
    let (unit, spec) = text.split_once('=')?;
    // A range unit is a token and matches case-insensitively (RFC 9110 §14.1); one this handler
    // does not implement leaves the header unhonoured rather than refused.
    if !unit.trim().eq_ignore_ascii_case(BYTES_UNIT) {
        return None;
    }
    if spec.contains(',') {
        return None;
    }
    let (first, last) = spec.split_once('-')?;
    let first = first.trim();
    let last = last.trim();
    if first.is_empty() {
        // `bytes=-N`, the suffix form. `N` = 0 is well formed and names no byte, so it is carried to
        // the length check in `byte_span` instead of being dropped here as malformed.
        return Some(ByteRange::Suffix(parse_position(last)?));
    }
    let first = parse_position(first)?;
    if last.is_empty() {
        return Some(ByteRange::From(first));
    }
    Some(ByteRange::FromTo(first, parse_position(last)?))
}

/// Reads one decimal position of a `Range` header.
///
/// A position that is empty, holds anything but ASCII digits or exceeds `u64` makes the whole header
/// one this handler ignores, rather than a wrapped offset it would seek to.
fn parse_position(digits: &str) -> Option<u64> {
    digits.parse::<u64>().ok()
}

/// Decides what to serve for `range` against a representation of `total` bytes.
///
/// Nothing is read here, so an unsatisfiable request costs one `fstat` and no buffer.
fn byte_span(range: ByteRange, total: u64) -> ByteSpan {
    // No representation of zero length has a first or a last byte, so every range against one asks
    // for something that does not exist rather than for an empty `206`.
    if total == 0 {
        return ByteSpan::Unsatisfiable;
    }
    let last_byte = total - 1;
    match range {
        ByteRange::FromTo(start, last) => {
            // A first byte at or past the end names nothing, which is `416` whatever the last byte
            // says — including an inverted `bytes=<past the end>-0`.
            if start >= total {
                return ByteSpan::Unsatisfiable;
            }
            // A `last-byte-pos` below the first makes the byte-range specification invalid
            // (RFC 9110 §14.1.2), so the header is ignored and the whole file is served.
            if last < start {
                return ByteSpan::Whole;
            }
            ByteSpan::Part {
                start,
                length: last.min(last_byte) - start + 1,
            }
        }
        ByteRange::From(start) => {
            if start >= total {
                return ByteSpan::Unsatisfiable;
            }
            ByteSpan::Part {
                start,
                length: total - start,
            }
        }
        ByteRange::Suffix(length) => {
            // `bytes=-0` asks for the last no bytes, which no representation contains.
            if length == 0 {
                return ByteSpan::Unsatisfiable;
            }
            // A suffix longer than the representation is the whole representation, still as
            // `206` from byte zero (RFC 9110 §14.1.2).
            let start = total.saturating_sub(length);
            ByteSpan::Part {
                start,
                length: total - start,
            }
        }
    }
}

/// Serves one resolved file, reading only the span a `Range` header asks for (FR-11, AAP 0.9.3).
///
/// The file is opened once and described with `fstat` on that same handle, so the length and the
/// bytes come from one file even when the site tree is rewritten underneath a request. Every
/// failure — the open, the stat, the seek, the read, and a span this machine cannot address —
/// answers the `404` a missing file produces, which is what the mapping answers for a file it can
/// no longer serve.
fn serve_file(
    path: &Path,
    mime: &'static str,
    range: Option<ByteRange>,
) -> Response<Cow<'static, [u8]>> {
    let Ok(mut file) = File::open(path) else {
        return not_found();
    };
    let Ok(total) = file.metadata().map(|metadata| metadata.len()) else {
        return not_found();
    };

    match range.map_or(ByteSpan::Whole, |range| byte_span(range, total)) {
        ByteSpan::Unsatisfiable => range_not_satisfiable(total),
        ByteSpan::Whole => {
            let mut body = Vec::new();
            if file.read_to_end(&mut body).is_err() {
                return not_found();
            }
            file_response(StatusCode::OK, mime, None, Cow::Owned(body))
        }
        ByteSpan::Part { start, length } => {
            // A `Part` span is never empty, so the last byte cannot underflow, and both positions
            // are bounded by the length this handle reported, so neither can overflow.
            let last = start + length - 1;
            // A span larger than this machine can address cannot be buffered at all, which is the
            // same unreadable file the read below reports.
            let Ok(length) = usize::try_from(length) else {
                return not_found();
            };
            // Reserve the whole span before reading it, so a span too large to allocate answers the
            // `404` instead of aborting inside the protocol handler.
            let mut body = Vec::new();
            if body.try_reserve_exact(length).is_err() {
                return not_found();
            }
            body.resize(length, 0);
            if file.seek(SeekFrom::Start(start)).is_err() || file.read_exact(&mut body).is_err() {
                return not_found();
            }
            file_response(
                StatusCode::PARTIAL_CONTENT,
                mime,
                Some(format!("{BYTES_UNIT} {start}-{last}/{total}")),
                Cow::Owned(body),
            )
        }
    }
}

/// One response header beyond the `Content-Type`: its name and its value.
type ExtraHeader = (HeaderName, Cow<'static, str>);

/// Builds the `404` response shared by every unresolvable request.
fn not_found() -> Response<Cow<'static, [u8]>> {
    response(
        StatusCode::NOT_FOUND,
        TEXT_PLAIN_CONTENT_TYPE,
        &[],
        Cow::Borrowed(NOT_FOUND_BODY),
    )
}

/// Builds the `416` response for a `Range` that names no byte of the file (RFC 9110 §15.5.17).
///
/// `Content-Range: bytes */<len>` tells the client how long the representation actually is, so it
/// can ask again for a span inside it.
fn range_not_satisfiable(total: u64) -> Response<Cow<'static, [u8]>> {
    response(
        StatusCode::RANGE_NOT_SATISFIABLE,
        TEXT_PLAIN_CONTENT_TYPE,
        &[(CONTENT_RANGE, Cow::Owned(format!("{BYTES_UNIT} */{total}")))],
        Cow::Borrowed(RANGE_NOT_SATISFIABLE_BODY),
    )
}

/// Builds the `200` or `206` response for a file body.
///
/// `Accept-Ranges: bytes` rides on both: it is what tells a media element it may seek instead of
/// downloading the whole file, and seeking is what bounds this handler's per-request memory.
fn file_response(
    status: StatusCode,
    mime: &'static str,
    content_range: Option<String>,
    body: Cow<'static, [u8]>,
) -> Response<Cow<'static, [u8]>> {
    let accept_ranges: ExtraHeader = (ACCEPT_RANGES, Cow::Borrowed(BYTES_UNIT));
    match content_range {
        Some(content_range) => response(
            status,
            mime,
            &[accept_ranges, (CONTENT_RANGE, Cow::Owned(content_range))],
            body,
        ),
        None => response(status, mime, &[accept_ranges], body),
    }
}

/// Assembles a response from a status, a `Content-Type`, the headers a range-aware answer adds and
/// a body.
///
/// The builder only fails on a value the HTTP types reject, which the fixed constants and the two
/// numeric headers here cannot produce, but a panic inside a protocol handler takes the preview
/// window down, so a rejected header degrades to a header-less `404` instead. No cache header is set
/// on any path, deliberately: a reload must re-read the file (AAP 0.9.3).
fn response(
    status: StatusCode,
    content_type: &'static str,
    headers: &[ExtraHeader],
    body: Cow<'static, [u8]>,
) -> Response<Cow<'static, [u8]>> {
    let mut builder = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, content_type);
    for (name, value) in headers {
        builder = builder.header(name.clone(), value.as_ref());
    }
    match builder.body(body) {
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
    /// space and non-ASCII names whose hrefs the index percent-encodes. `a..b.png` carries two
    /// consecutive dots inside one name, which the resolver must serve rather than read as a
    /// traversal. `zero.txt` is empty, so every range asked of it names no byte.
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
        write(dir.path(), "a..b.png", b"double dot");
        write(dir.path(), "unknown.mkslides", b"unknown extension");
        write(dir.path(), "zero.txt", b"");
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

    /// Drives `handle` with a `Range` header on that same asset path.
    fn serve_range(dir: &TempDir, uri_path: &str, range: &str) -> Response<Cow<'static, [u8]>> {
        let request = Request::builder()
            .uri(format!("mkslides://localhost{uri_path}"))
            .header(RANGE, range)
            .body(Vec::new())
            .expect("request");
        handle(dir.path(), request)
    }

    /// One response header's value, or the empty string when the response carries no such header.
    fn header_value<'a>(response: &'a Response<Cow<'static, [u8]>>, name: &str) -> &'a str {
        response
            .headers()
            .get(name)
            .map_or("", |value| value.to_str().expect("ascii header value"))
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
            "/a/../index.html",
            "/a/..%2Findex.html",
        ] {
            assert_eq!(
                resolve(dir.path(), request_path),
                Resolution::NotFound,
                "{request_path} must not resolve"
            );
        }
    }

    #[test]
    fn double_dots_inside_a_name_are_served() {
        // `a..b.png` is one `Normal` component, not a traversal: `crate::builder::assets_copy`
        // copies such a file into the site tree and the deck page links it, so the protocol has
        // to serve it exactly as a `file://` view of the same site does (AAP 0.4.6).
        let dir = site();
        let expected = file(dir.path().join("a..b.png"), "image/png");
        for request_path in ["/a..b.png", "/a%2E%2Eb.png"] {
            assert_eq!(
                resolve(dir.path(), request_path),
                expected,
                "{request_path} names a legitimate file"
            );
        }
        let response = serve(&dir, "/a..b.png");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.body().as_ref(), b"double dot".as_slice());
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

    /// Asserts that a response carries none of the cache headers AAP 0.9.3 leaves out.
    fn assert_no_cache_headers(response: &Response<Cow<'static, [u8]>>) {
        for name in ["cache-control", "etag", "last-modified", "expires"] {
            assert!(
                response.headers().get(name).is_none(),
                "{name} must not be set, so a reload re-reads the file"
            );
        }
    }

    #[test]
    fn handle_serves_bytes_without_cache_headers() {
        let dir = site();
        let response = serve(&dir, "/a/b/deck.html");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.body().as_ref(), b"nested deck".as_slice());
        assert_eq!(content_type(&response), "text/html");
        // Exactly the `Content-Type` and the range advertisement, and no caching header among
        // them: a reload must re-read the file.
        assert_eq!(response.headers().len(), 2);
        assert_eq!(header_value(&response, "accept-ranges"), BYTES_UNIT);
        assert_no_cache_headers(&response);
    }

    #[test]
    fn a_prefix_range_is_served_as_partial_content() {
        let dir = site();
        // `pic.png` holds "png bytes", nine bytes long.
        let response = serve_range(&dir, "/pic.png", "bytes=0-3");
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(response.body().as_ref(), b"png ".as_slice());
        assert_eq!(content_type(&response), "image/png");
        assert_eq!(header_value(&response, "content-range"), "bytes 0-3/9");
        assert_eq!(header_value(&response, "accept-ranges"), BYTES_UNIT);
        // A `206` carries the same two headers as a `200` plus its `Content-Range`, and still no
        // caching header.
        assert_eq!(response.headers().len(), 3);
        assert_no_cache_headers(&response);
    }

    #[test]
    fn a_mid_file_range_is_served_as_partial_content() {
        let dir = site();
        let response = serve_range(&dir, "/pic.png", "bytes=4-8");
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(response.body().as_ref(), b"bytes".as_slice());
        assert_eq!(header_value(&response, "content-range"), "bytes 4-8/9");
    }

    #[test]
    fn an_open_ended_range_runs_to_the_last_byte() {
        let dir = site();
        let response = serve_range(&dir, "/pic.png", "bytes=4-");
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(response.body().as_ref(), b"bytes".as_slice());
        assert_eq!(header_value(&response, "content-range"), "bytes 4-8/9");
        // A last byte past the end is clamped to the end rather than refused (RFC 9110 §14.1.2).
        let response = serve_range(&dir, "/pic.png", "bytes=6-500");
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(response.body().as_ref(), b"tes".as_slice());
        assert_eq!(header_value(&response, "content-range"), "bytes 6-8/9");
    }

    #[test]
    fn a_suffix_range_serves_the_last_bytes() {
        let dir = site();
        let response = serve_range(&dir, "/pic.png", "bytes=-5");
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(response.body().as_ref(), b"bytes".as_slice());
        assert_eq!(header_value(&response, "content-range"), "bytes 4-8/9");
        // A suffix longer than the file is the whole representation, still a `206` from byte zero.
        let response = serve_range(&dir, "/pic.png", "bytes=-50");
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(response.body().as_ref(), b"png bytes".as_slice());
        assert_eq!(header_value(&response, "content-range"), "bytes 0-8/9");
    }

    #[test]
    fn a_range_no_byte_of_which_exists_is_416() {
        let dir = site();
        for range in ["bytes=9-", "bytes=9-20", "bytes=9-0", "bytes=-0"] {
            let response = serve_range(&dir, "/pic.png", range);
            assert_eq!(
                response.status(),
                StatusCode::RANGE_NOT_SATISFIABLE,
                "{range}"
            );
            // The client is told how long the representation is, so it can ask again.
            assert_eq!(
                header_value(&response, "content-range"),
                "bytes */9",
                "{range}"
            );
            assert_eq!(
                content_type(&response),
                "text/plain; charset=utf-8",
                "{range}"
            );
            assert_eq!(
                response.body().as_ref(),
                b"416 Range Not Satisfiable".as_slice(),
                "{range}"
            );
        }
    }

    #[test]
    fn any_range_against_an_empty_file_is_416() {
        let dir = site();
        let response = serve_range(&dir, "/zero.txt", "bytes=0-");
        assert_eq!(response.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(header_value(&response, "content-range"), "bytes */0");
    }

    #[test]
    fn a_multiple_range_header_is_ignored() {
        // Several ranges would need a multipart body, so the header is ignored and the whole file
        // is served with a `200`, which RFC 9110 §14.2 permits.
        let dir = site();
        let response = serve_range(&dir, "/pic.png", "bytes=0-1,4-5");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.body().as_ref(), b"png bytes".as_slice());
        assert!(response.headers().get(CONTENT_RANGE).is_none());
    }

    #[test]
    fn a_range_header_this_handler_cannot_read_is_ignored() {
        let dir = site();
        for range in [
            "items=0-1",
            "bytes=",
            "bytes",
            "bytes=x-y",
            "bytes=1-0",
            "=0-1",
        ] {
            let response = serve_range(&dir, "/pic.png", range);
            assert_eq!(response.status(), StatusCode::OK, "{range}");
            assert_eq!(response.body().as_ref(), b"png bytes".as_slice(), "{range}");
            assert!(
                response.headers().get(CONTENT_RANGE).is_none(),
                "{range} must not produce a Content-Range"
            );
        }
        // A value that is not ASCII cannot be a range this handler reads, and `HeaderValue` accepts
        // obs-text bytes, so this is the one spelling that reaches the lossy-decode guard.
        let request = Request::builder()
            .uri("mkslides://localhost/pic.png")
            .header(
                RANGE,
                HeaderValue::from_bytes(b"bytes=0-\xff").expect("obs-text header value"),
            )
            .body(Vec::new())
            .expect("request");
        let response = handle(dir.path(), request);
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.body().as_ref(), b"png bytes".as_slice());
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
