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

#[cfg(target_os = "linux")]
mod without_a_usable_desktop {
    use std::io::{Read, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::{env, fs, process, thread};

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

    /// A Wayland compositor that offers one interface and answers one client.
    fn compositor(socket: &Path, interface: &'static str) {
        let listener = UnixListener::bind(socket).unwrap();
        thread::spawn(move || serve(listener.accept().unwrap().0, interface));
    }

    fn serve(mut client: UnixStream, interface: &str) {
        let mut request = [0; 12];
        while client.read_exact(&mut request).is_ok() {
            let word = |at: usize| u32::from_ne_bytes(request[at..at + 4].try_into().unwrap());
            let new = word(8);
            let mut send = |object: u32, opcode: u32, body: &[u8]| {
                let size = 8 + body.len() as u32;
                let header = [object, size << 16 | opcode].map(u32::to_ne_bytes).concat();
                client.write_all(&[&header, body].concat()).unwrap();
            };
            if word(4) & 0xffff == 1 {
                let mut name = [interface.as_bytes(), &[0]].concat();
                let length = name.len() as u32;
                name.resize(name.len().next_multiple_of(4), 0);
                let [number, length, version] = [1, length, 4].map(u32::to_ne_bytes);
                send(new, 0, &[&number, &length, &name[..], &version].concat());
            } else {
                send(new, 0, &[0; 4]);
                send(1, 1, &new.to_ne_bytes());
            }
        }
    }

    #[test]
    fn a_missing_wayland_session_is_named_before_a_device_is_opened() {
        let session = Session::new("none");
        for display in [None, Some("wayland-7")] {
            assert_eq!(session.problem(&DAEMON, display), NO_WAYLAND);
            let problem = session.problem(&["settings"], display);
            assert_eq!(problem, format!("rimkey settings: {NO_WAYLAND}"));
        }
    }

    #[test]
    fn a_desktop_without_layer_shell_is_refused_before_a_device_is_opened() {
        let session = Session::new("shell");
        compositor(&session.0.join("gnome"), "wl_compositor");
        assert_eq!(session.problem(&DAEMON, Some("gnome")), NO_LAYER_SHELL);
        compositor(&session.0.join("sway"), "zwlr_layer_shell_v1");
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
