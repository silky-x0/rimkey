---
status: Accepted
date: 2026-12-24
---

# MIT licence, third-party notices in every package, releases built by CI

Rimkey is under the MIT licence, copyright silky-x0. Every package ships `LICENSE` and `THIRD-PARTY-NOTICES.txt`: the Linux archive, the Windows installer, and `make install`, which puts both in `share/licenses/rimkey`. The notices hold the licence of each library and font that the program contains, because those licences ask for their notices to go wherever the program goes. `packaging/licences/notices.py` writes the file, and CI fails when it is out of date.

Only builds made by CI are published. A version tag that matches the version in `Cargo.toml` builds the Linux archive and the Windows installer in CI, without a third-party cache. They go into a draft GitHub release with `SHA256SUMS`, so that a person looks at it before anybody can download it, and every published file comes from a known commit.
