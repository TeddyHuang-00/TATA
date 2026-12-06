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

#[test]
fn the_skill_prints_and_installs() {
    let dir = tempfile::tempdir().unwrap();
    let text = stdout(tata(dir.path()).arg("skill"));
    assert!(text.starts_with("---\nname: tata\n"), "{text}");
    assert!(text.contains("<!-- tata/references/publishing.md -->"));

    let skills = dir.path().join("skills");
    stdout(tata(dir.path()).args(["skill", "--install", skills.to_str().unwrap()]));
    let installed = std::fs::read_to_string(skills.join("tata/SKILL.md")).unwrap();
    assert_eq!(installed, include_str!("../../../skills/tata/SKILL.md"));
    assert!(skills.join("tata/references/commands.md").is_file());
}

/// Every `tata <command> [<subcommand>]` the skill mentions is one the CLI
/// accepts, so the skill cannot drift from the commands.
#[test]
fn the_skill_only_names_real_commands() {
    let dir = workspace();
    let files = [
        include_str!("../../../skills/tata/SKILL.md"),
        include_str!("../../../skills/tata/references/commands.md"),
        include_str!("../../../skills/tata/references/publishing.md"),
    ];
    let word = |w: &str| !w.is_empty() && w.chars().all(|c| c.is_ascii_lowercase() || c == '-');
    let mut seen = std::collections::BTreeSet::new();
    for text in files {
        for (i, _) in text.match_indices("`tata ") {
            let rest = &text[i + 6..];
            let span = &rest[..rest.find('`').unwrap_or(rest.len())];
            let mut words = span
                .split([' ', '|', '['])
                .take(2)
                .take_while(|w| word(w))
                .map(str::to_owned);
            let command: Vec<String> = words.by_ref().collect();
            if !command.is_empty() {
                seen.insert(command);
            }
        }
    }
    assert!(seen.len() > 30, "{seen:?}");
    for command in seen {
        let out = tata(dir.path())
            .args(&command)
            .arg("--help")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "the skill names `tata {}`: {out:?}",
            command.join(" ")
        );
    }
}
