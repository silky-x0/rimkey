use std::process::ExitCode;

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        Some(command @ ("daemon" | "settings")) => {
            eprintln!("rimkey {command}: not built yet");
            ExitCode::FAILURE
        }
        _ => {
            eprintln!("usage: rimkey daemon | settings");
            ExitCode::from(2)
        }
    }
}
