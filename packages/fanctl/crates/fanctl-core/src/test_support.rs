//! Small test helpers shared by `fanctl-core` unit tests and `fanctld`
//! integration tests.
//!
//! Not part of the stable public API.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

/// A uniquely named temporary directory that is removed when dropped.
///
/// Names are kept short so that Unix-domain socket paths placed inside remain
/// well below the platform `sun_path` limit (104 bytes on macOS).
#[derive(Debug)]
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    /// Creates a new temporary directory whose name starts with `prefix`.
    pub fn new(prefix: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let path =
            std::env::temp_dir().join(format!("{prefix}-{}-{:x}-{id}", std::process::id(), nanos));
        std::fs::create_dir_all(&path).expect("create temporary directory");
        Self { path }
    }

    /// Returns the directory path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Joins `name` onto the directory path.
    pub fn join(&self, name: impl AsRef<Path>) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_dir_is_created_uniquely_and_removed_on_drop() {
        let first = TempDir::new("fctl");
        let second = TempDir::new("fctl");
        assert!(first.path().is_dir());
        assert!(second.path().is_dir());
        assert_ne!(first.path(), second.path());

        let first_path = first.path().to_path_buf();
        let nested = first.join("a/b.txt");
        std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
        std::fs::write(&nested, b"hi").unwrap();
        drop(first);
        assert!(!first_path.exists());
    }
}
