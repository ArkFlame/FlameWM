use std::path::Path;

#[cfg(test)]
use std::fs;
#[cfg(test)]
use std::path::PathBuf;

use flamewm_api::{ErrorCode, FlameError, FlameResult};

pub fn write_text(path: &Path, owner: &str, text: &str) -> FlameResult<()> {
    if path.parent().is_none() {
        return Err(FlameError::invalid(format!("{owner} path has no parent")));
    }
    flamewm_api::safe_config::atomic_write_text(path, text)
        .map_err(|error| io_error(&format!("commit {owner}"), error))
}

#[must_use]
pub fn io_error(operation: &str, error: std::io::Error) -> FlameError {
    FlameError::new(ErrorCode::IoFailure, format!("{operation}: {error}"))
}

#[cfg(test)]
pub(crate) fn unique_test_root(prefix: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_removes_temp_file_when_commit_fails() {
        let root = unique_test_root("flamewm-atomic");
        let target = root.join("layout.txt");
        // A directory at the target makes rename(file, dir) fail with EISDIR after the temp file exists.
        fs::create_dir_all(&target).unwrap();
        let error =
            write_text(&target, "test owner", "payload").expect_err("commit onto directory fails");
        assert_eq!(error.code, ErrorCode::IoFailure);
        assert!(
            error.message.starts_with("commit test owner:"),
            "{}",
            error.message
        );
        assert!(!root.join("layout.txt.tmp").exists(), "temp file leaked");
        let _ = fs::remove_dir_all(&root);
    }
}
