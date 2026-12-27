---
status: Accepted
date: 2026-12-24
---

# MIT OR Apache-2.0, third-party notices in every package, releases built by CI

Rimkey is under "MIT OR Apache-2.0", copyright silky-x0. This dual licence is the usual convention for Rust, and Apache-2.0 adds an explicit patent grant.

Every package ships Rimkey's licence files and `THIRD-PARTY-NOTICES.txt`: the Linux archive, the Windows installer, and `make install`, which puts them in `share/licenses/rimkey`. The notices hold the licence of each library and font that the program contains. Those licences ask for their notices to go wherever the program goes. `packaging/licences/notices.py` writes the file, and CI fails when it is out of date.

Only builds made by CI are published. A version tag must match the version in `Cargo.toml`. CI then builds the Linux archive and the Windows installer, without a third-party cache. They go into a draft GitHub release with `SHA256SUMS`, so that a person looks at it before anybody can download it. Every published file thus comes from a known commit.

## Considered Options

- MIT only: the first choice, dropped for the dual licence.
