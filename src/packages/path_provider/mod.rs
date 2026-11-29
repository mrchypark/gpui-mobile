//! Standard filesystem directory paths.

#[cfg(target_os = "android")]
mod android;
#[cfg(any(target_os = "android", test))]
mod directories;
#[cfg(target_os = "ios")]
mod ios;

use std::path::PathBuf;

/// Returns the temporary directory path.
pub fn temporary_directory() -> Result<PathBuf, String> {
    #[cfg(target_os = "ios")]
    {
        ios::temporary_directory()
    }
    #[cfg(target_os = "android")]
    {
        android::temporary_directory()
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        Err("path_provider is only available on iOS and Android".into())
    }
}

/// Returns the documents directory path (user-visible, backed up).
pub fn documents_directory() -> Result<PathBuf, String> {
    #[cfg(target_os = "ios")]
    {
        ios::documents_directory()
    }
    #[cfg(target_os = "android")]
    {
        android::documents_directory()
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        Err("path_provider is only available on iOS and Android".into())
    }
}

/// Returns the cache directory path (can be cleared by OS).
pub fn cache_directory() -> Result<PathBuf, String> {
    #[cfg(target_os = "ios")]
    {
        ios::cache_directory()
    }
    #[cfg(target_os = "android")]
    {
        android::cache_directory()
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        Err("path_provider is only available on iOS and Android".into())
    }
}

/// Returns the application support directory (not user-visible, backed up).
pub fn support_directory() -> Result<PathBuf, String> {
    #[cfg(target_os = "ios")]
    {
        ios::support_directory()
    }
    #[cfg(target_os = "android")]
    {
        android::support_directory()
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        Err("path_provider is only available on iOS and Android".into())
    }
}

/// Marks a local file or directory as excluded from OS cloud backups (iOS) and
/// media-scanner indexing (Android `.nomedia` marker for directories).
pub fn set_excluded_from_backup(path: &std::path::Path, excluded: bool) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("Path does not exist: {}", path.display()));
    }
    #[cfg(target_os = "ios")]
    {
        ios::set_excluded_from_backup(path, excluded)
    }
    #[cfg(target_os = "android")]
    {
        android::set_excluded_from_backup(path, excluded)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = (path, excluded);
        Err("path_provider is only available on iOS and Android".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_excluded_from_backup_rejects_missing_path() {
        let missing = std::env::temp_dir().join("gpui-mobile-missing-backup-path-test");
        let _ = std::fs::remove_dir_all(&missing);
        let _ = std::fs::remove_file(&missing);
        assert!(set_excluded_from_backup(&missing, true).is_err());
    }
}
