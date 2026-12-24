---
status: Accepted
date: 2026-12-24
---

# Patched copies of softbuffer and iced_tiny_skia

Rimkey builds against two changed copies of crates in `vendor/`, put in place through `[patch.crates-io]` in `Cargo.toml`. softbuffer 0.4.8 commits opaque Wayland buffers; the copy uses Argb8888, so that the Overlay on Wayland can be transparent. iced_tiny_skia 0.14.1 repaints too little around lines and aligned text, which leaves old pixels behind; the copy widens the repaint bounds (`visible_bounds`).

## Consequences

Rimkey cannot be published on crates.io as it is: a `[patch]` section does not travel with a published crate, so a build from crates.io would use the unpatched upstream versions. Each patch is tied to its exact version, so an upgrade of iced or softbuffer has to carry the change over or drop it once upstream has the fix.
