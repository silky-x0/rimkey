//! Names that differ between Linux and Windows.

pub const SUPER: &str = if cfg!(windows) { "Win" } else { "Super" };
pub const EMPTY_WORKSPACE: &str = if cfg!(windows) {
    "New desktop"
} else {
    "Empty workspace"
};
pub const LAUNCHER: &str = if cfg!(windows) {
    "Start menu"
} else {
    "Launcher"
};
pub const START_RIMKEY: &str = if cfg!(windows) {
    "open Rimkey from the Start menu"
} else {
    "run rimkey daemon, or see Start at login in the README"
};
