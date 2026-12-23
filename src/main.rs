use std::process::ExitCode;

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        Some("settings") => match rimkey::settings::run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(problem) => {
                eprintln!("rimkey settings: {problem}");
                ExitCode::FAILURE
            }
        },
        Some("daemon") => {
            eprintln!("rimkey daemon: not built yet");
            ExitCode::FAILURE
        }
        _ => {
            eprintln!("usage: rimkey daemon | settings");
            ExitCode::from(2)
        }
    }
}
