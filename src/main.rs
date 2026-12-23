use std::process::ExitCode;

use rimkey::daemon::{self, Options};
use rimkey::settings;

const USAGE: &str = "usage: rimkey daemon [--dry-run] [--touchpad PATH] [--keyboard PATH]
       rimkey settings";

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let result = match args.next().as_deref() {
        Some("daemon") => match daemon_options(args) {
            Some(options) => daemon::run(options),
            None => return usage(),
        },
        Some("settings") => {
            settings::run().map_err(|problem| format!("rimkey settings: {problem}"))
        }
        _ => return usage(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            eprintln!("{problem}");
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
