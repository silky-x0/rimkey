#[cfg(target_os = "linux")]
mod compositor;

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

#[cfg(target_os = "linux")]
mod without_a_usable_desktop {
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::process::Command;
    use std::{env, fs, process};

    use super::compositor;

    const NO_WAYLAND: &str = "Rimkey needs a Wayland session, but cannot connect to one.\n";
    const NO_LAYER_SHELL: &str = "Rimkey cannot work on this desktop, because it has no Wayland \
         layer shell (zwlr_layer_shell_v1) for the Overlay.\n";

    const DAEMON: [&str; 5] = ["daemon", "--touchpad", "/nowhere", "--keyboard", "/nowhere"];

    struct Session(PathBuf);

    impl Session {
        fn new(name: &str) -> Self {
            let folder = env::temp_dir().join(format!("rimkey-cli-{}-{name}", process::id()));
            fs::create_dir_all(&folder).unwrap();
            Self(folder)
        }

        /// What Rimkey says before it ends with exit code 1.
        fn problem(&self, args: &[&str], wayland_display: Option<&str>) -> String {
            let mut command = Command::new(env!("CARGO_BIN_EXE_rimkey"));
            command
                .args(args)
                .env("XDG_RUNTIME_DIR", &self.0)
                .env("XDG_CONFIG_HOME", &self.0)
                .env("DISPLAY", ":99")
                .env_remove("WAYLAND_SOCKET")
                .env_remove("WAYLAND_DISPLAY");
            if let Some(name) = wayland_display {
                command.env("WAYLAND_DISPLAY", name);
            }
            let output = command.output().unwrap();
            let problem = String::from_utf8(output.stderr).unwrap();
            assert_eq!(output.status.code(), Some(1), "{problem}");
            problem
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_missing_wayland_session_is_named_before_a_device_is_opened() {
        let session = Session::new("none");
        drop(UnixListener::bind(session.0.join("stale")).unwrap());
        for display in [None, Some(""), Some("wayland-7"), Some("stale")] {
            assert_eq!(session.problem(&DAEMON, display), NO_WAYLAND);
            let problem = session.problem(&["settings"], display);
            assert_eq!(problem, format!("rimkey settings: {NO_WAYLAND}"));
        }
    }

    #[test]
    fn a_desktop_without_layer_shell_is_refused_before_a_device_is_opened() {
        let session = Session::new("shell");
        compositor::start(&session.0.join("gnome"), &[("wl_compositor", 5)], 1);
        assert_eq!(session.problem(&DAEMON, Some("gnome")), NO_LAYER_SHELL);
        compositor::start(&session.0.join("sway"), &[compositor::LAYER_SHELL], 1);
        let problem = session.problem(&DAEMON, Some("sway"));
        assert!(!problem.contains("Wayland"), "{problem}");
    }

    #[test]
    fn a_wrong_path_and_a_dry_run_need_no_wayland() {
        let session = Session::new("path");
        let args = [&DAEMON[..], &["--dry-run"]].concat();
        assert_eq!(session.problem(&args, None), "/nowhere does not exist.\n");
    }
}
