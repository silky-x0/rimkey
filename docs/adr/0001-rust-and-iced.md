---
status: Accepted
date: 2026-12-24
---

# Rust with iced for the daemon, overlay and settings

Rimkey needs global input access, a Wayland layer-shell overlay and a settings window, with Windows support later. We chose Rust with iced for all three, using iced_layershell for the overlay on Linux. Qt 6/QML was the main alternative: it has more ready-made widgets and a stable API. Rust won because Rimkey sees every keypress, so memory safety matters, and because evdev, Wayland and Windows input all have maintained crates. Tauri was rejected because its Wayland overlay needs a workaround.

iced is pre-1.0, so upgrades may break code. iced and iced_layershell versions must move together.
