use std::process::Command;

/// Exit code, standard output and standard error.
fn rimkey(arg: &str) -> (Option<i32>, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_rimkey"))
        .arg(arg)
        .output()
        .unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (
        output.status.code(),
        text(output.stdout),
        text(output.stderr),
    )
}

#[test]
fn help_and_version_are_answers_and_a_wrong_argument_is_an_error() {
    let (code, help, problem) = rimkey("--help");
    assert_eq!((code, problem.as_str()), (Some(0), ""));
    assert!(help.starts_with("usage: rimkey daemon"), "{help}");
    assert_eq!(rimkey("-h"), (Some(0), help.clone(), String::new()));
    assert_eq!(rimkey("--nonsense"), (Some(2), String::new(), help));
    let version = format!("rimkey {}\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(rimkey("--version"), (Some(0), version, String::new()));
}

/// Windows runs the startup entry up to minutes after the login.
#[cfg(windows)]
#[test]
fn a_startup_entry_ends_quietly_if_rimkey_runs() {
    use std::os::windows::process::CommandExt;
    use std::time::{Duration, Instant};
    use windows::Win32::System::Threading::{CreateMutexW, DETACHED_PROCESS};
    use windows::core::w;

    // SAFETY: the name is static. The mark lasts as long as this process.
    let _running = unsafe { CreateMutexW(None, false, w!("Local\\RimkeyDaemon")) }.unwrap();
    // Without a console, as Explorer starts it.
    let mut entry = Command::new("cmd")
        .raw_arg(format!(
            "/c start \"\" /wait \"{}\" daemon",
            env!("CARGO_BIN_EXE_rimkey")
        ))
        .creation_flags(DETACHED_PROCESS.0)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = entry.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > deadline {
            let id = entry.id().to_string();
            let _ = Command::new("taskkill")
                .args(["/f", "/t", "/pid", &id])
                .status();
            panic!("it waits for an answer");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(status.code(), Some(0));
}
