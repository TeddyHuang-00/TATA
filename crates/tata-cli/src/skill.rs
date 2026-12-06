//! The agent skill built into this binary (`skills/tata` in the repository),
//! so an agent can learn TATA with `tata skill`, matched to this version.

use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result};

/// The skill's folder name.
pub(crate) const NAME: &str = "tata";

/// Each file of the skill: its path inside the skill folder, and its text.
pub(crate) const FILES: &[(&str, &str)] = &[
    ("SKILL.md", include_str!("../../../skills/tata/SKILL.md")),
    (
        "references/commands.md",
        include_str!("../../../skills/tata/references/commands.md"),
    ),
    (
        "references/publishing.md",
        include_str!("../../../skills/tata/references/publishing.md"),
    ),
];

/// The whole skill as one Markdown document: SKILL.md, then each reference
/// under a heading naming its path.
pub(crate) fn text() -> String {
    let mut out = String::new();
    for (i, (path, body)) in FILES.iter().enumerate() {
        if i > 0 {
            let _ = write!(out, "\n\n---\n\n<!-- {NAME}/{path} -->\n\n");
        }
        out.push_str(body.trim_end());
    }
    out.push('\n');
    out
}

/// Writes the skill to `<dir>/tata/`, replacing its files, and returns that
/// folder.
pub(crate) fn install(dir: &Path) -> Result<PathBuf> {
    let root = dir.join(NAME);
    for (path, body) in FILES {
        let file = root.join(path);
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("could not create {}", parent.display()))?;
        }
        std::fs::write(&file, body)
            .with_context(|| format!("could not write {}", file.display()))?;
    }
    Ok(root)
}
