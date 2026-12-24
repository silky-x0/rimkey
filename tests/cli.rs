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
