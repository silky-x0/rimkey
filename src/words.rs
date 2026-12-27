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

/// The shell commands in a problem message, which are its indented lines.
pub fn commands(problem: &str) -> Option<String> {
    let commands: Vec<_> = problem
        .lines()
        .filter_map(|line| line.strip_prefix("  "))
        .collect();
    (!commands.is_empty()).then(|| commands.join("\n"))
}

/// Whoever is in the `input` group reads every key, so the way back belongs next to the way in.
pub fn input_group_warning(problem: &str) -> Option<&'static str> {
    let commands = commands(problem)?;
    if !commands.contains(" input ") {
        return None;
    }
    Some(if commands.contains("60-rimkey.rules") {
        "In this group, every program you run can read all your keys.\nTo undo it, run sudo gpasswd -d $USER input, delete /etc/udev/rules.d/60-rimkey.rules and restart the computer."
    } else {
        "In this group, every program you run can read all your keys.\nTo undo it, run sudo gpasswd -d $USER input and restart the computer."
    })
}
