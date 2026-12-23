//! Names that differ between Linux and Windows.

pub const LEFT_SUPER: &str = if cfg!(windows) {
    "Left Win"
} else {
    "Left Super"
};
pub const RIGHT_SUPER: &str = if cfg!(windows) {
    "Right Win"
} else {
    "Right Super"
};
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
    "run rimkey daemon"
} else {
    "run systemctl --user start rimkey"
};
