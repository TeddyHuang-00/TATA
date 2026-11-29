//! Content hashes that decide whether a pipeline stage must rerun.
//!
//! A stage's input hash covers everything that could change its output (the
//! submission bytes, the rubric, the prompt, the provider, hook scripts). If
//! the hash matches the stored one, the cached result is reused.

use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::Mutex,
    time::SystemTime,
};

/// Builds a hash from labelled parts. Parts are length-prefixed, so
/// `["ab", "c"]` and `["a", "bc"]` hash differently.
#[derive(Default)]
pub struct InputHash(blake3::Hasher);

impl InputHash {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds raw bytes.
    #[must_use]
    pub fn bytes(mut self, part: &[u8]) -> Self {
        self.0.update(&(part.len() as u64).to_le_bytes());
        self.0.update(part);
        self
    }

    /// Adds a string.
    #[must_use]
    pub fn text(self, part: &str) -> Self {
        self.bytes(part.as_bytes())
    }

    /// Adds a file's content digest (memoized through `digests`).
    pub fn file(self, digests: &FileDigests, path: &Path) -> io::Result<Self> {
        let digest = digests.digest(path)?;
        Ok(self.bytes(digest.as_bytes()))
    }

    /// Hex digest.
    pub fn finish(&self) -> String {
        self.0.finalize().to_hex().to_string()
    }
}

/// Memoizes file digests by `(path, modified time, size)` so polling the
/// pipeline state does not re-read unchanged files.
#[derive(Default)]
pub struct FileDigests {
    memo: Mutex<HashMap<PathBuf, (SystemTime, u64, blake3::Hash)>>,
}

impl FileDigests {
    pub fn new() -> Self {
        Self::default()
    }

    /// The memo; a panic elsewhere cannot leave it inconsistent (entries are
    /// inserted whole), so a poisoned lock is still usable.
    fn memo(&self) -> std::sync::MutexGuard<'_, HashMap<PathBuf, (SystemTime, u64, blake3::Hash)>> {
        self.memo
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// blake3 of the file's bytes.
    pub fn digest(&self, path: &Path) -> io::Result<blake3::Hash> {
        let meta = std::fs::metadata(path)?;
        let stamp = (meta.modified()?, meta.len());
        if let Some((modified, len, hash)) = self.memo().get(path)
            && (*modified, *len) == stamp
        {
            return Ok(*hash);
        }
        let mut hasher = blake3::Hasher::new();
        hasher.update_mmap(path)?;
        let hash = hasher.finalize();
        self.memo()
            .insert(path.to_owned(), (stamp.0, stamp.1, hash));
        Ok(hash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_are_length_prefixed() {
        let a = InputHash::new().text("ab").text("c").finish();
        let b = InputHash::new().text("a").text("bc").finish();
        assert_ne!(a, b);
        assert_eq!(a, InputHash::new().text("ab").text("c").finish());
    }

    #[test]
    fn file_digest_follows_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.txt");
        let digests = FileDigests::new();
        std::fs::write(&path, "one").unwrap();
        let first = digests.digest(&path).unwrap();
        assert_eq!(first, digests.digest(&path).unwrap());
        std::fs::write(&path, "two!").unwrap(); // size changes, so the memo misses
        assert_ne!(first, digests.digest(&path).unwrap());
        assert!(digests.digest(&dir.path().join("missing")).is_err());
    }
}
