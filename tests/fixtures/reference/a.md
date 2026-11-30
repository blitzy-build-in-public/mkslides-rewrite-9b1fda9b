# Reference Deck A

The first slide of a deck with no front matter, so the config defaults and the
title rule apply.

- Discovery order is byte order of the relative path
- The theme comes from `slides.theme`
- Inline code such as `mkslides build` gives the highlight plugin work

--

## A vertical slide

A line that is exactly two hyphens splits this group vertically.

```rust
fn main() {
println!("hello from the reference fixture");
}
```

---

## Second slide

The fenced block above and the inline code on the first slide are what the
highlight plugin typesets.

1. Rendered by reveal.js in the browser
2. Never parsed by the generator
3. Compared source-to-source by the parity suite

---

## Third slide

Nothing on this slide references a local asset, so the build emits no warning.

---

## Fourth slide

A fourth horizontal section, so the preview suite can park on slide index three.
