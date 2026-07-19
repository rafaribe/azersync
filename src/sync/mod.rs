use anyhow::{Context, Result};
use filetime::FileTime;
use std::path::Path;
use tracing::{debug, info, warn};
use walkdir::WalkDir;

/// Result of a sync operation.
#[derive(Debug, Default, Clone)]
pub struct SyncResult {
    pub files_copied: u64,
    pub files_skipped: u64,
    pub files_deleted: u64,
    pub bytes_copied: u64,
    pub errors: Vec<String>,
}

/// Sync options.
#[derive(Debug, Clone)]
pub struct SyncOptions {
    /// Delete files in destination that don't exist in source
    pub delete: bool,
    /// Dry run — don't actually copy/delete
    pub dry_run: bool,
    /// File patterns to exclude
    pub exclude: Vec<String>,
}

impl Default for SyncOptions {
    fn default() -> Self {
        Self {
            delete: false,
            dry_run: false,
            exclude: Vec::new(),
        }
    }
}

/// Perform an rsync-style sync from source to destination.
///
/// Compares files by modification time and size. Only copies files that:
/// - Don't exist in the destination, OR
/// - Have a newer mtime in the source, OR
/// - Have a different file size
pub fn sync_directories(source: &Path, dest: &Path, options: &SyncOptions) -> Result<SyncResult> {
    let mut result = SyncResult::default();

    if !source.exists() {
        anyhow::bail!("Source directory does not exist: {}", source.display());
    }

    // Create destination if it doesn't exist
    if !options.dry_run {
        std::fs::create_dir_all(dest)
            .with_context(|| format!("Failed to create destination: {}", dest.display()))?;
    }

    info!(
        "Syncing {} -> {}{}",
        source.display(),
        dest.display(),
        if options.dry_run { " (dry run)" } else { "" }
    );

    // Walk source and sync each file
    for entry in WalkDir::new(source).follow_links(true) {
        let entry = match entry {
            Ok(e) => e,
            Err(err) => {
                let msg = format!("Error walking source: {}", err);
                warn!("{}", msg);
                result.errors.push(msg);
                continue;
            }
        };

        let src_path = entry.path();
        let relative = src_path
            .strip_prefix(source)
            .context("Failed to compute relative path")?;

        // Skip if matches exclude pattern
        if should_exclude(relative, &options.exclude) {
            debug!("Excluding: {}", relative.display());
            continue;
        }

        let dest_path = dest.join(relative);

        if entry.file_type().is_dir() {
            // Ensure directory exists at destination
            if !options.dry_run && !dest_path.exists() {
                std::fs::create_dir_all(&dest_path).with_context(|| {
                    format!("Failed to create directory: {}", dest_path.display())
                })?;
            }
            continue;
        }

        // It's a file — check if we need to copy
        if needs_copy(src_path, &dest_path)? {
            if options.dry_run {
                info!("Would copy: {}", relative.display());
            } else {
                copy_file(src_path, &dest_path)?;
                info!("Copied: {}", relative.display());
            }
            result.bytes_copied += entry.metadata().map(|m| m.len()).unwrap_or(0);
            result.files_copied += 1;
        } else {
            debug!("Skipping (unchanged): {}", relative.display());
            result.files_skipped += 1;
        }
    }

    // Handle deletions if requested
    if options.delete {
        delete_extra_files(source, dest, options, &mut result)?;
    }

    info!(
        "Sync complete: {} copied, {} skipped, {} deleted, {:.2} MB transferred",
        result.files_copied,
        result.files_skipped,
        result.files_deleted,
        result.bytes_copied as f64 / (1024.0 * 1024.0)
    );

    Ok(result)
}

/// Check if a source file needs to be copied to the destination.
/// Returns true if:
/// - Destination doesn't exist
/// - Source is newer (higher mtime)
/// - File sizes differ
fn needs_copy(src: &Path, dest: &Path) -> Result<bool> {
    if !dest.exists() {
        return Ok(true);
    }

    let src_meta = std::fs::metadata(src).context("Failed to read source metadata")?;
    let dest_meta = std::fs::metadata(dest).context("Failed to read destination metadata")?;

    // Different size → copy
    if src_meta.len() != dest_meta.len() {
        return Ok(true);
    }

    // Source is newer → copy
    let src_mtime = FileTime::from_last_modification_time(&src_meta);
    let dest_mtime = FileTime::from_last_modification_time(&dest_meta);

    if src_mtime > dest_mtime {
        return Ok(true);
    }

    Ok(false)
}

/// Copy a file, preserving modification time.
fn copy_file(src: &Path, dest: &Path) -> Result<()> {
    // Ensure parent directory exists
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create parent dir: {}", parent.display()))?;
    }

    std::fs::copy(src, dest)
        .with_context(|| format!("Failed to copy {} -> {}", src.display(), dest.display()))?;

    // Preserve mtime
    let src_meta = std::fs::metadata(src)?;
    let mtime = FileTime::from_last_modification_time(&src_meta);
    filetime::set_file_mtime(dest, mtime)
        .with_context(|| format!("Failed to set mtime on {}", dest.display()))?;

    Ok(())
}

/// Delete files in destination that don't exist in source.
fn delete_extra_files(
    source: &Path,
    dest: &Path,
    options: &SyncOptions,
    result: &mut SyncResult,
) -> Result<()> {
    for entry in WalkDir::new(dest).follow_links(false) {
        let entry = match entry {
            Ok(e) => e,
            Err(err) => {
                warn!("Error walking destination: {}", err);
                continue;
            }
        };

        if entry.file_type().is_dir() {
            continue;
        }

        let dest_path = entry.path();
        let relative = dest_path
            .strip_prefix(dest)
            .context("Failed to compute relative path")?;

        let src_path = source.join(relative);

        if !src_path.exists() {
            if options.dry_run {
                info!("Would delete: {}", relative.display());
            } else {
                std::fs::remove_file(dest_path).with_context(|| {
                    format!("Failed to delete: {}", dest_path.display())
                })?;
                info!("Deleted: {}", relative.display());
            }
            result.files_deleted += 1;
        }
    }

    Ok(())
}

/// Check if a relative path matches any exclusion pattern.
/// Simple glob-style matching (supports * wildcard).
fn should_exclude(path: &Path, patterns: &[String]) -> bool {
    let path_str = path.to_string_lossy();
    for pattern in patterns {
        if pattern_matches(&path_str, pattern) {
            return true;
        }
    }
    false
}

/// Simple glob pattern matching.
/// Supports:
/// - * matches any sequence of non-separator characters
/// - Direct substring match as fallback
fn pattern_matches(path: &str, pattern: &str) -> bool {
    if pattern.contains('*') {
        // Simple wildcard: split on * and check if parts appear in order
        let parts: Vec<&str> = pattern.split('*').collect();
        let mut remaining = path;
        for part in &parts {
            if part.is_empty() {
                continue;
            }
            match remaining.find(part) {
                Some(idx) => remaining = &remaining[idx + part.len()..],
                None => return false,
            }
        }
        true
    } else {
        // Direct match: check if path contains the pattern or ends with it
        path.contains(pattern)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn test_pattern_matches() {
        assert!(pattern_matches("WTF/Account/SavedVariables", "WTF"));
        assert!(pattern_matches("Cache/ADB", "Cache"));
        assert!(pattern_matches("foo.log", "*.log"));
        assert!(!pattern_matches("foo.txt", "*.log"));
    }

    #[test]
    fn test_should_exclude() {
        let patterns = vec!["Cache".to_string(), "*.log".to_string()];
        assert!(should_exclude(Path::new("Cache/ADB/enUS"), &patterns));
        assert!(should_exclude(Path::new("debug.log"), &patterns));
        assert!(!should_exclude(Path::new("WTF/Account"), &patterns));
    }
}
