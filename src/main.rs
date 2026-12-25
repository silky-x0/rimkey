#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

use rimkey::daemon::{self, Options};
#[cfg(windows)]
use rimkey::platform::{attach_console, open_from_shell, show_problem};
use rimkey::settings;

const USAGE: &str = "usage: rimkey daemon [--dry-run] [--touchpad PATH] [--keyboard PATH]
       rimkey settings
       rimkey --help | --version";

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1).peekable();
    #[cfg(windows)]
    if args.peek().is_some() {
        attach_console();
    }
    let result = match args.next().as_deref() {
        Some("daemon") => match daemon_options(args) {
            Some(options) => daemon::run(options),
            None => return usage(),
        },
        Some("settings") => {
            settings::run().map_err(|problem| format!("rimkey settings: {problem}"))
        }
        Some("--help" | "-h") => {
            println!("{USAGE}");
            Ok(())
        }
        Some("--version") => {
            println!("rimkey {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        #[cfg(windows)]
        None => open_from_shell(),
        _ => return usage(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            show_problem(&problem);
            ExitCode::FAILURE
        }
    }
}

fn daemon_options(mut args: impl Iterator<Item = String>) -> Option<Options> {
    let mut options = Options::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--dry-run" => options.dry_run = true,
            "--touchpad" => options.only.touchpad = Some(args.next()?.into()),
            "--keyboard" => options.only.keyboard = Some(args.next()?.into()),
            _ => return None,
        }
    }
    Some(options)
}

fn usage() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

#[cfg(not(windows))]
fn show_problem(problem: &str) {
    eprintln!("{}", format_problem(problem));
}

#[cfg(not(windows))]
fn format_problem(problem: &str) -> String {
    match rimkey::words::input_group_warning(problem) {
        Some(warning) => format!("{problem}\n\n{warning}"),
        None => problem.into(),
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::format_problem;

    #[test]
    fn terminal_problem_shows_the_input_group_warning_and_way_back() {
        let input = "Rimkey may not read the touchpad and keyboard. Run\n  \
            sudo usermod -aG input $USER\nthen log out and back in.";
        let formatted = format_problem(input);
        assert!(formatted.contains("can read all your keys"), "{formatted}");
        assert!(
            formatted.contains("sudo gpasswd -d $USER input"),
            "{formatted}"
        );
        assert!(formatted.contains("and log out."), "{formatted}");
        assert!(!formatted.contains("60-rimkey.rules"), "{formatted}");

        let uinput = "Rimkey may not use /dev/uinput. Run\n  \
            echo 'KERNEL==\"uinput\"' | sudo tee /etc/udev/rules.d/60-rimkey.rules\n  \
            sudo usermod -aG input $USER\nthen restart the computer.";
        let formatted = format_problem(uinput);
        assert!(formatted.contains("can read all your keys"), "{formatted}");
        assert!(
            formatted.contains("delete /etc/udev/rules.d/60-rimkey.rules"),
            "{formatted}"
        );
        assert!(
            formatted.contains("and restart the computer."),
            "{formatted}"
        );

        assert_eq!(format_problem("No touchpad found"), "No touchpad found");
    }
}
