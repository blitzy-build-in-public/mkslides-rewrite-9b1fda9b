# mkslides-rewrite-9b1fda9b
Created by Blitzy

## Offline payload and network behaviour

A built site is self-contained: every deck page references only files inside the site directory, so it
renders from `file://` with no network, and `mkslides serve` needs no network either.

The payload is the vendored reveal.js 5.2.1 tree written to `<site>/revealjs/` and the vendored KaTeX
0.16.47 tree written to `<site>/revealjs/katex/`, each mirrored exactly as it is committed under
`vendor/`. Two consequences matter for a deck whose `plugins` include `math`:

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

Eight of the bundled theme stylesheets — `beige`, `blood`, `league`, `moon`, `night`, `simple`, `sky`
and `solarized` — carry the `@import url(https://fonts.googleapis.com/…)` rules that upstream
reveal.js 5.2.1 ships, and every vendored theme stylesheet is committed byte-identical to that
release. A deck using one of those eight themes therefore asks the reader's browser for Google
Fonts; with no network the page still renders and text falls back to the font stack the theme itself
declares. The other seven bundled themes make no external request, and no other file in a built site
requests a network location when the shipped plugins are used as configured.
