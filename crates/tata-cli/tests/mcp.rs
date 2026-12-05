//! `tata mcp` speaks MCP over stdio: initialize, list tools, call them.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]
#![allow(
    clippy::needless_pass_by_value,
    reason = "json! literals read best passed inline"
)]

use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
};

use serde_json::{Value, json};

struct Client {
    child: std::process::Child,
    out: BufReader<std::process::ChildStdout>,
    next: u64,
}

impl Client {
    fn start(workspace: &std::path::Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tata"))
            .args(["--workspace", workspace.to_str().unwrap(), "mcp"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            out,
            next: 0,
        }
    }

    fn send(&mut self, message: &Value) {
        let stdin = self.child.stdin.as_mut().unwrap();
        writeln!(stdin, "{message}").unwrap();
        stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let mut line = String::new();
            assert!(self.out.read_line(&mut line).unwrap() > 0, "server closed");
            let reply: Value = serde_json::from_str(&line).unwrap();
            if reply["id"] == id {
                return reply;
            }
        }
    }

    fn tool(&mut self, name: &str, arguments: Value) -> Value {
        let reply = self.request("tools/call", json!({"name": name, "arguments": arguments}));
        reply["result"].clone()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

/// A fresh workspace with the server started on it.
fn workspace() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let status = Command::new(env!("CARGO_BIN_EXE_tata"))
        .args(["--workspace", dir.path().to_str().unwrap(), "init"])
        .status()
        .unwrap();
    assert!(status.success());
    dir
}

#[test]
fn mcp_changes_settings_and_the_library() {
    let dir = workspace();
    let mut client = Client::start(dir.path());
    client.request(
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {},
               "clientInfo": {"name": "test", "version": "0"}}),
    );
    client.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let set = client.tool(
        "set_setting",
        json!({"level": {"level": "workspace"}, "field": "publish.labels", "value": "general"}),
    );
    assert_eq!(
        set["structuredContent"]["effective"]["publish"]["labels"],
        "general"
    );

    let saved = client.tool("save_prompt", json!({"name": "tone", "text": "Be kind."}));
    assert_eq!(saved["structuredContent"]["text"], "Be kind.");
    let renamed = client.tool(
        "rename_library_item",
        json!({"kind": "prompt", "from": "tone", "to": "kind-tone"}),
    );
    assert!(
        renamed["structuredContent"]["prompts"]
            .as_array()
            .unwrap()
            .contains(&json!("kind-tone"))
    );
}

#[test]
fn mcp_server_lists_and_calls_tools() {
    let dir = workspace();
    let mut client = Client::start(dir.path());
    let init = client.request(
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {},
               "clientInfo": {"name": "test", "version": "0"}}),
    );
    assert_eq!(init["result"]["serverInfo"]["name"], "tata");
    assert!(
        init["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("run_stages")
    );
    client.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

    let tools = client.request("tools/list", json!({}));
    let tools = tools["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for expected in [
        "workspace_status",
        "run_stages",
        "set_override",
        "get_grade",
        "set_similarity_template",
        "check_course_similarity",
        "list_submissions",
        "set_submission_statuses",
        "submission_status_log",
        "get_settings",
        "set_setting",
        "get_prompt",
        "save_prompt",
        "rename_library_item",
        "delete_library_item",
        "list_model_presets",
        "list_catalog_models",
        "list_available_models",
        "test_model",
        "save_model",
        "get_canvas_rubric",
        "import_canvas_rubric",
        "link_canvas_rubric",
        "fill_rubric_notes",
        "rubric_sync_status",
        "pull_canvas_rubric",
        "push_rubric_to_canvas",
    ] {
        assert!(names.contains(&expected), "{names:?}");
    }
    let grade_tool = tools.iter().find(|t| t["name"] == "get_grade").unwrap();
    assert_eq!(grade_tool["annotations"]["readOnlyHint"], true);
    assert!(grade_tool["inputSchema"]["properties"]["student_id"].is_object());

    let publish = tools
        .iter()
        .find(|t| t["name"] == "publish_grades")
        .unwrap();
    for option in [
        "plan_id",
        "verify_only",
        "student_id",
        "ungraded_only",
        "no_rubric",
        "replace_rubric",
        "overwrite",
        "no_mark_missing",
        "allow_unmuted",
    ] {
        assert!(
            publish["inputSchema"]["properties"][option].is_object(),
            "publish_grades lacks {option}"
        );
    }

    let status = client.tool("workspace_status", json!({}));
    assert_eq!(status["structuredContent"]["rubrics"], json!(["example"]));

    let check = client.tool(
        "validate_rubric",
        json!({"toml": "[[criterion]]\nname='A'\ndesc='d'\nrating='binary'\npts=-1\n"}),
    );
    assert_eq!(check["structuredContent"]["valid"], false);

    let missing = client.tool(
        "assignment_status",
        json!({"course_id": 1, "assignment_id": 2}),
    );
    assert_eq!(missing["isError"], true);
    assert!(
        missing["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("no course with id 1")
    );
}
