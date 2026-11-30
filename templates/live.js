// Live-reload client for `mkslides serve`: the AAP 0.9.3 live client contract, FR-10.
// Written to <site>/__mkslides/live.js only under `serve` without --no-reload, and
// linked by templates/slide.html.j2 and templates/index.html.j2 when their `live` is set.
// The host (src/preview/window.rs) owns reloading: after a good rebuild it calls
// __mkslidesClear() and then reloads the page, so the reveal.js URL hash and the
// current slide survive; after a failed one it calls __mkslidesError(<JSON string>).
// The message is untrusted data and is only ever assigned as text.
// The single #__mkslides-error rule below is the only stylesheet rule this crate
// authors, and the only place it chooses a colour (AAP 0.8): a diagnostic surface
// that has to stay readable over any theme.
(function () {
  "use strict";

  // tests/webview_smoke.rs looks this id up to detect the overlay and to assert it is
  // gone after a fixing rebuild, so it must not be renamed.
  var OVERLAY_ID = "__mkslides-error";
  var STYLE_ID = "__mkslides-error-style";

  // One rule, keyed on the overlay id, so no other element of the page is affected.
  // The band is anchored to the top of the viewport rather than covering it, so the
  // last good page stays visible and usable beneath the message (FR-12, AAP 0.4.9).
  // Its background, foreground and border colours are the only colours this crate
  // chooses anywhere, and they are chosen for contrast over any reveal.js theme.
  var OVERLAY_CSS = [
    "#" + OVERLAY_ID + " {",
    "  position: fixed;",
    "  top: 0;",
    "  right: 0;",
    "  left: 0;",
    "  z-index: 2147483647;",
    "  max-height: 60vh;",
    "  margin: 0;",
    "  padding: 1.5rem 2rem;",
    "  overflow: auto;",
    "  box-sizing: border-box;",
    "  background-color: #6b0f0f;",
    "  color: #ffffff;",
    "  border-bottom: 3px solid #ffffff;",
    "  font-family: monospace;",
    "  font-size: 1rem;",
    "  line-height: 1.5;",
    "  text-align: left;",
    "  white-space: pre-wrap;",
    "  word-break: break-word;",
    "}"
  ].join("\n");

  // Installs the overlay's rule once. Kept in the document after a clear so the next
  // failure does not have to build it again.
  function ensureStyle() {
    if (document.getElementById(STYLE_ID)) {
      return;
    }
    var style = document.createElement("style");
    style.id = STYLE_ID;
    style.textContent = OVERLAY_CSS;
    var parent = document.head || document.documentElement;
    if (parent) {
      parent.appendChild(style);
    }
  }

  // Shows a rebuild failure. Idempotent: a second call updates the overlay already on
  // screen instead of stacking another one.
  function showError(message) {
    var text = String(message);
    ensureStyle();
    var overlay = document.getElementById(OVERLAY_ID);
    if (!overlay) {
      overlay = document.createElement("pre");
      overlay.id = OVERLAY_ID;
      // role="alert" alone states how this is announced: the role already carries
      // aria-live="assertive" and aria-atomic="true", and the message below is only ever
      // replaced as text, so setting aria-live here would restate the role with a second
      // rule while aria-atomic stayed the property that decides the announcement.
      overlay.setAttribute("role", "alert");
      if (document.body) {
        document.body.appendChild(overlay);
      }
    }
    overlay.textContent = text;
  }

  // Drops the overlay after a good rebuild. Idempotent, and safe when none is shown.
  function clearError() {
    var overlay = document.getElementById(OVERLAY_ID);
    if (overlay && overlay.parentNode) {
      overlay.parentNode.removeChild(overlay);
    }
  }

  window.__mkslidesError = showError;
  window.__mkslidesClear = clearError;
})();
