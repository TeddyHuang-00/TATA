//! Editing TOML files in place without losing the user's comments or layout.
//!
//! Settings screens change one key at a time; everything else in the file
//! (comments, ordering, unknown keys) is preserved.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// A TOML array value, for list settings such as prompts.
pub use toml_edit::{Array, Value};
use toml_edit::{DocumentMut, Item, Table};

/// An open TOML file being edited. Call [`TomlFile::save`] to write it back.
#[derive(Clone, Debug)]
pub struct TomlFile {
    path: PathBuf,
    doc: DocumentMut,
}

#[derive(Debug, thiserror::Error)]
pub enum EditError {
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("{path} is not valid TOML: {message}")]
    Parse { path: PathBuf, message: String },
    #[error("[{0}] exists but is not a table")]
    NotATable(String),
}

impl TomlFile {
    /// Opens `path`; a missing file starts as an empty document.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, EditError> {
        let path = path.into();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(source) => return Err(EditError::Io { path, source }),
        };
        let doc = text
            .parse()
            .map_err(|e: toml_edit::TomlError| EditError::Parse {
                path: path.clone(),
                message: e.message().to_owned(),
            })?;
        Ok(Self { path, doc })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Current value of `section.key`, if set.
    pub fn get(&self, section: &str, key: &str) -> Option<&Value> {
        self.doc.get(section)?.as_table_like()?.get(key)?.as_value()
    }

    /// Sets `section.key`, creating the section if needed. An existing value
    /// keeps its surrounding comments.
    pub fn set(
        &mut self,
        section: &str,
        key: &str,
        value: impl Into<Value>,
    ) -> Result<(), EditError> {
        let table = self.section_mut(section)?;
        let mut value = value.into();
        if let Some(Item::Value(old)) = table.get_mut(key) {
            // Replace only the value: the key keeps its leading comment and
            // the value keeps its trailing one.
            *value.decor_mut() = old.decor().clone();
            *old = value;
        } else {
            table.insert(key, Item::Value(value));
        }
        Ok(())
    }

    /// Sets a top-level `key` (for flat files such as provider definitions),
    /// keeping the comments around an existing value.
    pub fn set_top(&mut self, key: &str, value: impl Into<Value>) {
        let mut value = value.into();
        if let Some(Item::Value(old)) = self.doc.get_mut(key) {
            *value.decor_mut() = old.decor().clone();
            *old = value;
        } else {
            self.doc.insert(key, Item::Value(value));
        }
    }

    /// Removes `section.key`; drops the section if it becomes empty and has
    /// no comments of its own. Returns whether the key existed.
    pub fn remove(&mut self, section: &str, key: &str) -> bool {
        let Some(table) = self.doc.get_mut(section).and_then(Item::as_table_mut) else {
            return false;
        };
        let removed = table.remove(key).is_some();
        let decor_empty = table
            .decor()
            .prefix()
            .and_then(|p| p.as_str())
            .is_none_or(|p| p.trim().is_empty());
        if table.is_empty() && decor_empty {
            self.doc.remove(section);
        }
        removed
    }

    /// Replaces the whole document with `text` (validated as TOML first).
    pub fn replace_all(&mut self, text: &str) -> Result<(), EditError> {
        self.doc = text
            .parse()
            .map_err(|e: toml_edit::TomlError| EditError::Parse {
                path: self.path.clone(),
                message: e.message().to_owned(),
            })?;
        Ok(())
    }

    /// The document as text.
    pub fn text(&self) -> String {
        self.doc.to_string()
    }

    /// Writes the file atomically (temp file + rename).
    pub fn save(&self) -> Result<(), EditError> {
        let io_err = |path: &Path| {
            let path = path.to_owned();
            move |source| EditError::Io { path, source }
        };
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(io_err(parent))?;
        }
        let tmp = self.path.with_extension("tmp~");
        fs::write(&tmp, self.doc.to_string()).map_err(io_err(&tmp))?;
        fs::rename(&tmp, &self.path).map_err(io_err(&self.path))
    }

    fn section_mut(&mut self, section: &str) -> Result<&mut Table, EditError> {
        let item = self
            .doc
            .entry(section)
            .or_insert_with(|| Item::Table(Table::new()));
        item.as_table_mut()
            .ok_or_else(|| EditError::NotATable(section.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    const ORIGINAL: &str = "\
# Course defaults
[course]
id = 1
name = \"C\"

[grading]
# Which model to use
provider = \"ollama\" # local
max_parallel = 4
";

    fn file(text: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("course.toml");
        fs::write(&path, text).unwrap();
        (dir, path)
    }

    #[test]
    fn set_keeps_comments_and_order() {
        let (_dir, path) = file(ORIGINAL);
        let mut f = TomlFile::open(&path).unwrap();
        f.set("grading", "provider", "deepseek").unwrap();
        f.set("grading", "rubric", "lab1").unwrap();
        f.save().unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            ORIGINAL.replace("\"ollama\" # local", "\"deepseek\" # local") + "rubric = \"lab1\"\n"
        );
    }

    #[test]
    fn set_creates_missing_section_and_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new/assignment.toml");
        let mut f = TomlFile::open(&path).unwrap();
        f.set("scoring", "output_style", "html").unwrap();
        f.set("grading", "max_parallel", 3_i64).unwrap();
        f.save().unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(
            text,
            "[scoring]\noutput_style = \"html\"\n\n[grading]\nmax_parallel = 3\n"
        );
        assert_eq!(
            TomlFile::open(&path)
                .unwrap()
                .get("grading", "max_parallel")
                .and_then(Value::as_integer),
            Some(3)
        );
    }

    #[test]
    fn remove_drops_emptied_sections() {
        let (_dir, path) = file("[scoring]\noutput_style = \"html\"\n[grading]\nrubric = \"x\"\n");
        let mut f = TomlFile::open(&path).unwrap();
        assert!(f.remove("scoring", "output_style"));
        assert!(!f.remove("scoring", "output_style"));
        assert_eq!(f.text(), "[grading]\nrubric = \"x\"\n");
    }

    #[test]
    fn set_top_edits_flat_files() {
        let (_dir, path) = file("# local\nmodel = \"a\" # note\nmode = \"json\"\n");
        let mut f = TomlFile::open(&path).unwrap();
        f.set_top("model", "b");
        f.set_top("temperature", 0.0);
        assert_eq!(
            f.text(),
            "# local\nmodel = \"b\" # note\nmode = \"json\"\ntemperature = 0.0\n"
        );
    }

    #[test]
    fn invalid_toml_is_reported_with_path() {
        let (_dir, path) = file("[grading\n");
        let err = TomlFile::open(&path).unwrap_err().to_string();
        assert!(err.contains("course.toml"), "{err}");
    }
}
