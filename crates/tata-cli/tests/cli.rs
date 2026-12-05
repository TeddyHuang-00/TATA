//! The `tata` binary as a person or a script runs it.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::process::Command;

/// A fresh workspace.
fn workspace() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let status = tata(dir.path()).arg("init").status().unwrap();
    assert!(status.success());
    dir
}

/// `tata --workspace <dir>`, with no Canvas token in its environment and,
/// on Linux, no keyring to reach (so only the workspace decides).
fn tata(workspace: &std::path::Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tata"));
    command
        .args(["--workspace", workspace.to_str().unwrap()])
        .env_remove("CANVAS_ACCESS_TOKEN")
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent");
    command
}

fn stdout(command: &mut Command) -> String {
    let out = command.output().unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn canvas_line(text: &str) -> &str {
    text.lines()
        .find(|l| l.starts_with("canvas ") || l.starts_with("Canvas:"))
        .unwrap()
}

#[test]
fn the_token_s_source_is_named_wherever_it_comes_from() {
    let dir = workspace();
    let secret = stdout(tata(dir.path()).args(["secret", "status"]));
    assert!(canvas_line(&secret).ends_with("not set"), "{secret}");
    let status = stdout(tata(dir.path()).arg("status"));
    assert!(canvas_line(&status).contains("token missing"), "{status}");

    // A token in the workspace's .env is used by every command, so both
    // say so.
    std::fs::write(dir.path().join(".env"), "CANVAS_ACCESS_TOKEN=abc\n").unwrap();
    for (secret, status) in [
        (
            stdout(tata(dir.path()).args(["secret", "status"])),
            stdout(tata(dir.path()).arg("status")),
        ),
        {
            std::fs::remove_file(dir.path().join(".env")).unwrap();
            let shell = |args: &[&str]| {
                stdout(
                    tata(dir.path())
                        .args(args)
                        .env("CANVAS_ACCESS_TOKEN", "abc"),
                )
            };
            (shell(&["secret", "status"]), shell(&["status"]))
        },
    ] {
        let (secret, status) = (canvas_line(&secret), canvas_line(&status));
        if cfg!(target_os = "linux") {
            assert!(secret.ends_with("set (environment)"), "{secret}");
            assert!(status.ends_with("(token from the environment)"), "{status}");
        } else {
            assert!(!secret.ends_with("not set"), "{secret}");
            assert!(!status.contains("missing"), "{status}");
        }
    }
    let json = stdout(tata(dir.path()).args(["--json", "secret", "status"]));
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["canvas"], false, "JSON keeps its `name: set?` shape");
}
