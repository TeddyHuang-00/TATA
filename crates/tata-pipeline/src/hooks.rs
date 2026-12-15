//! User hook scripts (see `docs/guide.md#hooks`).
//!
//! A hook gets a JSON object on stdin and may print a replacement object on
//! stdout (empty output keeps the payload). A non-zero exit fails the step.
//! Scripts mounted as a list run in order, each receiving the previous output.
//! `.py` scripts run with Python; anything else is executed directly.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use serde_json::Value;
use tata_core::settings::{HookPoint, Hooks};
use tokio::io::AsyncWriteExt;

/// A hook that runs longer is considered hung.
pub const TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Debug, thiserror::Error)]
pub enum HookError {
    #[error("hook script '{0}' must stay inside the hooks folder")]
    Escapes(String),
    #[error("hook script not found: {0}")]
    Missing(PathBuf),
    #[error("hook {script} failed at {point:?}: {message}")]
    Failed {
        point: HookPoint,
        script: PathBuf,
        message: String,
    },
}

/// Resolved hook scripts for one assignment.
#[derive(Clone, Debug, Default)]
pub struct HookRunner {
    root: PathBuf,
    mounts: BTreeMap<HookPoint, Vec<PathBuf>>,
}

impl HookRunner {
    /// Resolves `hooks` against the workspace `root`, checking every script
    /// exists and stays inside the hooks folder.
    pub fn new(root: &Path, hooks: &Hooks) -> Result<Self, HookError> {
        let dir = root.join(&hooks.dir);
        let mut mounts = BTreeMap::new();
        for (point, scripts) in &hooks.mounts {
            let mut paths = Vec::new();
            for rel in scripts.as_slice() {
                let rel_path = Path::new(rel);
                if rel_path.is_absolute()
                    || rel_path
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir))
                {
                    return Err(HookError::Escapes(rel.clone()));
                }
                let path = dir.join(rel_path);
                if !path.is_file() {
                    return Err(HookError::Missing(path));
                }
                paths.push(path);
            }
            mounts.insert(*point, paths);
        }
        Ok(Self {
            root: root.to_owned(),
            mounts,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.mounts.is_empty()
    }

    /// Scripts mounted at `point`, for input hashing.
    pub fn scripts(&self, point: HookPoint) -> &[PathBuf] {
        self.mounts.get(&point).map_or(&[], Vec::as_slice)
    }

    /// Runs the scripts mounted at `point` over `payload`.
    pub async fn run(&self, point: HookPoint, payload: Value) -> Result<Value, HookError> {
        let mut current = payload;
        for script in self.scripts(point) {
            current = self.run_one(point, script, current).await?;
        }
        Ok(current)
    }

    async fn run_one(
        &self,
        point: HookPoint,
        script: &Path,
        payload: Value,
    ) -> Result<Value, HookError> {
        let fail = |message: String| HookError::Failed {
            point,
            script: script.to_owned(),
            message,
        };
        let point_name = serde_json::to_value(point)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default();
        let mut command = if script.extension().is_some_and(|e| e == "py") {
            let mut c = tokio::process::Command::new(python());
            c.arg(script);
            c
        } else {
            tokio::process::Command::new(script)
        };
        let mut child = command
            .env("TATA_HOOK_MOUNT_POINT", point_name)
            .env("TATA_HOOK_PROJECT_ROOT", &self.root)
            .current_dir(&self.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| fail(format!("could not start: {e}")))?;
        let input = payload.to_string();
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| fail("its input could not be opened".to_owned()))?;
        let write = async move {
            // A script that never reads stdin closes the pipe; that is fine.
            let _ = stdin.write_all(input.as_bytes()).await;
            drop(stdin);
        };
        // Cover the stdin write too: a child left holding stdin open outlives a
        // wait-only timeout.
        let output = tokio::time::timeout(TIMEOUT, async move {
            tokio::join!(write, child.wait_with_output()).1
        })
        .await
        .map_err(|_| fail(format!("timed out after {}s", TIMEOUT.as_secs())))?
        .map_err(|e| fail(e.to_string()))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(fail(format!(
                "exit {}: {}",
                output.status.code().unwrap_or(-1),
                if stderr.trim().is_empty() {
                    "<no stderr>"
                } else {
                    stderr.trim()
                }
            )));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        if stdout.trim().is_empty() {
            return Ok(payload);
        }
        match serde_json::from_str(stdout.trim()) {
            Ok(value @ Value::Object(_)) => Ok(value),
            Ok(_) => Err(fail("must print a JSON object".to_owned())),
            Err(e) => Err(fail(format!("printed invalid JSON ({e})"))),
        }
    }
}

const fn python() -> &'static str {
    if cfg!(windows) { "python" } else { "python3" }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use pretty_assertions::assert_eq;
    use serde_json::json;
    use tata_core::settings::OneOrMany;

    use super::*;

    /// Held by every test that writes and runs scripts. A child forked while
    /// another test is still writing its script inherits the open file, and
    /// running that script then fails with "Text file busy".
    static SCRIPTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn script(dir: &Path, name: &str, body: &str) {
        let path = dir.join("hooks").join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn hooks(mounts: &[(HookPoint, OneOrMany)]) -> Hooks {
        Hooks {
            dir: "hooks".into(),
            mounts: mounts.iter().cloned().collect(),
        }
    }

    #[tokio::test]
    async fn scripts_chain_and_empty_output_keeps_payload() {
        let _guard = SCRIPTS.lock().await;
        let dir = tempfile::tempdir().unwrap();
        script(
            dir.path(),
            "add.sh",
            "#!/bin/sh\nread x\necho \"{\\\"n\\\": 2, \\\"point\\\": \\\"$TATA_HOOK_MOUNT_POINT\\\"}\"\n",
        );
        script(dir.path(), "quiet.sh", "#!/bin/sh\ncat > /dev/null\n");
        let runner = HookRunner::new(
            dir.path(),
            &hooks(&[(
                HookPoint::BeforeGrade,
                OneOrMany::Many(vec!["add.sh".into(), "quiet.sh".into()]),
            )]),
        )
        .unwrap();
        let out = runner
            .run(HookPoint::BeforeGrade, json!({"n": 1}))
            .await
            .unwrap();
        assert_eq!(out, json!({"n": 2, "point": "before_grade"}));
        let untouched = runner
            .run(HookPoint::AfterGrade, json!({"n": 1}))
            .await
            .unwrap();
        assert_eq!(untouched, json!({"n": 1}));
    }

    #[tokio::test]
    async fn failures_and_bad_output_are_errors() {
        let _guard = SCRIPTS.lock().await;
        let dir = tempfile::tempdir().unwrap();
        script(dir.path(), "fail.sh", "#!/bin/sh\necho oops >&2\nexit 3\n");
        script(dir.path(), "list.sh", "#!/bin/sh\necho '[1]'\n");
        for name in ["fail.sh", "list.sh"] {
            let runner = HookRunner::new(
                dir.path(),
                &hooks(&[(HookPoint::AfterScore, OneOrMany::One(name.into()))]),
            )
            .unwrap();
            let err = runner
                .run(HookPoint::AfterScore, json!({}))
                .await
                .unwrap_err()
                .to_string();
            assert!(err.contains("oops") || err.contains("JSON object"), "{err}");
        }
    }

    #[test]
    fn scripts_must_exist_inside_the_hooks_folder() {
        let dir = tempfile::tempdir().unwrap();
        let escape = hooks(&[(HookPoint::BeforeGrade, OneOrMany::One("../x.sh".into()))]);
        assert!(matches!(
            HookRunner::new(dir.path(), &escape),
            Err(HookError::Escapes(_))
        ));
        let missing = hooks(&[(HookPoint::BeforeGrade, OneOrMany::One("nope.sh".into()))]);
        assert!(matches!(
            HookRunner::new(dir.path(), &missing),
            Err(HookError::Missing(_))
        ));
    }
}
