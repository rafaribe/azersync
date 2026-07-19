use anyhow::{Context, Result};
use aws_sdk_s3::Client as S3Client;
use aws_sdk_s3::primitives::ByteStream;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use tar::Builder;
use tokio::sync::watch;
use tracing::{debug, info, warn};
use walkdir::WalkDir;

use crate::config::BackupConfig;

/// Upload progress information.
#[derive(Debug, Clone)]
pub struct UploadProgress {
    pub bytes_sent: u64,
    pub total_bytes: u64,
}

impl UploadProgress {
    #[allow(dead_code)]
    pub fn percentage(&self) -> f64 {
        if self.total_bytes == 0 {
            0.0
        } else {
            (self.bytes_sent as f64 / self.total_bytes as f64) * 100.0
        }
    }
}

/// Result of a backup operation.
#[derive(Debug, Clone)]
pub struct BackupResult {
    pub archive_size: u64,
    pub s3_key: String,
    pub files_archived: u64,
    pub backup_type: BackupType,
}

/// Type of backup performed.
#[derive(Debug, Clone)]
pub enum BackupType {
    /// Full base backup (all files)
    Base,
    /// Incremental backup (only changed files since last backup)
    Incremental { changes: u64, deletions: u64 },
}

/// Manifest tracking the state of all backed-up files.
/// Stored in S3 alongside backups to enable incremental diffs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupManifest {
    /// Timestamp of this manifest
    pub timestamp: String,
    /// Type: "base" or "incremental"
    pub backup_type: String,
    /// The S3 key of the archive this manifest corresponds to
    pub archive_key: String,
    /// File entries: relative path -> metadata
    pub files: HashMap<String, FileEntry>,
}

/// Metadata for a single file in the manifest.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEntry {
    pub size: u64,
    pub mtime: i64,
}

/// Perform an incremental backup.
/// - If no previous manifest exists in S3, performs a full base backup.
/// - Otherwise, compares current state to last manifest and only backs up changes.
pub async fn perform_backup(
    source: &Path,
    config: &BackupConfig,
    s3_client: &S3Client,
) -> Result<BackupResult> {
    let (progress_tx, _) = watch::channel(UploadProgress {
        bytes_sent: 0,
        total_bytes: 0,
    });

    perform_backup_with_progress(source, config, s3_client, progress_tx).await
}

/// Perform backup with progress reporting.
pub async fn perform_backup_with_progress(
    source: &Path,
    config: &BackupConfig,
    s3_client: &S3Client,
    progress_tx: watch::Sender<UploadProgress>,
) -> Result<BackupResult> {
    let manifest_key = format!("{}manifest.json", config.prefix);

    // Try to fetch the latest manifest from S3
    let previous_manifest = fetch_manifest(s3_client, &config.bucket, &manifest_key).await?;

    // Scan current state of backup directories
    let current_state = scan_directories(source, &config.directories)?;

    let timestamp = Utc::now().format("%Y%m%d_%H%M%S").to_string();

    let (result, new_manifest) = if let Some(prev) = previous_manifest {
        // Incremental: find what changed
        let (changed, deleted) = diff_state(&prev.files, &current_state);

        if changed.is_empty() && deleted.is_empty() {
            info!("No changes detected since last backup, skipping.");
            return Ok(BackupResult {
                archive_size: 0,
                s3_key: String::new(),
                files_archived: 0,
                backup_type: BackupType::Incremental {
                    changes: 0,
                    deletions: 0,
                },
            });
        }

        info!(
            "Incremental backup: {} changed/new files, {} deleted",
            changed.len(),
            deleted.len()
        );

        let archive_name = format!("azersync_incremental_{}.tar.zst", timestamp);
        let archive_path = std::env::temp_dir().join(&archive_name);

        // Create archive with only changed files
        let files_archived = create_incremental_archive(source, &archive_path, &changed)?;

        let archive_size = std::fs::metadata(&archive_path)
            .context("Failed to read archive metadata")?
            .len();

        // Upload
        let s3_key = format!("{}{}", config.prefix, archive_name);
        upload_with_progress(
            s3_client,
            &config.bucket,
            &s3_key,
            &archive_path,
            archive_size,
            &progress_tx,
        )
        .await?;

        // Clean up
        let _ = std::fs::remove_file(&archive_path);

        // Also upload a deletion manifest if files were deleted
        if !deleted.is_empty() {
            let deletions_key = format!("{}deletions_{}.json", config.prefix, timestamp);
            let deletions_json = serde_json::to_string_pretty(&deleted)
                .context("Failed to serialize deletions")?;
            upload_bytes(s3_client, &config.bucket, &deletions_key, deletions_json.as_bytes())
                .await?;
        }

        let manifest = BackupManifest {
            timestamp: timestamp.clone(),
            backup_type: "incremental".to_string(),
            archive_key: s3_key.clone(),
            files: current_state,
        };

        (
            BackupResult {
                archive_size,
                s3_key,
                files_archived,
                backup_type: BackupType::Incremental {
                    changes: changed.len() as u64,
                    deletions: deleted.len() as u64,
                },
            },
            manifest,
        )
    } else {
        // No previous manifest — full base backup
        info!("No previous backup found, performing full base backup.");

        let archive_name = format!("azersync_base_{}.tar.zst", timestamp);
        let archive_path = std::env::temp_dir().join(&archive_name);

        let files_archived = create_full_archive(source, &archive_path, &config.directories)?;

        let archive_size = std::fs::metadata(&archive_path)
            .context("Failed to read archive metadata")?
            .len();

        let s3_key = format!("{}{}", config.prefix, archive_name);
        upload_with_progress(
            s3_client,
            &config.bucket,
            &s3_key,
            &archive_path,
            archive_size,
            &progress_tx,
        )
        .await?;

        let _ = std::fs::remove_file(&archive_path);

        let manifest = BackupManifest {
            timestamp: timestamp.clone(),
            backup_type: "base".to_string(),
            archive_key: s3_key.clone(),
            files: current_state,
        };

        (
            BackupResult {
                archive_size,
                s3_key,
                files_archived,
                backup_type: BackupType::Base,
            },
            manifest,
        )
    };

    // Upload updated manifest
    let manifest_json =
        serde_json::to_string_pretty(&new_manifest).context("Failed to serialize manifest")?;
    upload_bytes(s3_client, &config.bucket, &manifest_key, manifest_json.as_bytes()).await?;
    info!("Manifest updated in S3.");

    info!(
        "Backup complete: {} -> s3://{}/{}",
        match &result.backup_type {
            BackupType::Base => "base".to_string(),
            BackupType::Incremental { changes, deletions } =>
                format!("incremental ({} changes, {} deletions)", changes, deletions),
        },
        config.bucket,
        result.s3_key
    );

    Ok(result)
}

/// Scan directories and build a map of relative_path -> FileEntry.
fn scan_directories(source: &Path, directories: &[String]) -> Result<HashMap<String, FileEntry>> {
    let mut state = HashMap::new();

    for dir_name in directories {
        let dir_path = source.join(dir_name);
        if !dir_path.exists() {
            warn!("Directory does not exist, skipping: {}", dir_path.display());
            continue;
        }

        for entry in WalkDir::new(&dir_path).follow_links(true) {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    warn!("Error scanning: {}", e);
                    continue;
                }
            };

            if !entry.file_type().is_file() {
                continue;
            }

            let relative = entry
                .path()
                .strip_prefix(source)
                .context("Failed to strip prefix")?
                .to_string_lossy()
                .to_string();

            let metadata = entry.metadata().context("Failed to read metadata")?;
            let mtime = filetime::FileTime::from_last_modification_time(&metadata).unix_seconds();

            state.insert(
                relative,
                FileEntry {
                    size: metadata.len(),
                    mtime,
                },
            );
        }
    }

    Ok(state)
}

/// Compare previous and current state, return (changed_files, deleted_files).
fn diff_state(
    previous: &HashMap<String, FileEntry>,
    current: &HashMap<String, FileEntry>,
) -> (Vec<String>, Vec<String>) {
    let mut changed = Vec::new();
    let mut deleted = Vec::new();

    // Find new or modified files
    for (path, entry) in current {
        match previous.get(path) {
            None => {
                debug!("New file: {}", path);
                changed.push(path.clone());
            }
            Some(prev_entry) => {
                if entry.size != prev_entry.size || entry.mtime != prev_entry.mtime {
                    debug!("Modified: {}", path);
                    changed.push(path.clone());
                }
            }
        }
    }

    // Find deleted files
    for path in previous.keys() {
        if !current.contains_key(path) {
            debug!("Deleted: {}", path);
            deleted.push(path.clone());
        }
    }

    (changed, deleted)
}

/// Create a full .tar.zst archive of all specified directories.
fn create_full_archive(source: &Path, archive_path: &Path, directories: &[String]) -> Result<u64> {
    let file = std::fs::File::create(archive_path)
        .with_context(|| format!("Failed to create archive: {}", archive_path.display()))?;

    let encoder = zstd::Encoder::new(file, 3).context("Failed to create zstd encoder")?;
    let mut archive = Builder::new(encoder);
    let mut files_archived: u64 = 0;

    for dir_name in directories {
        let dir_path = source.join(dir_name);
        if !dir_path.exists() {
            warn!("Skipping non-existent directory: {}", dir_path.display());
            continue;
        }

        info!("Adding to archive: {}", dir_name);
        archive
            .append_dir_all(dir_name, &dir_path)
            .with_context(|| format!("Failed to add: {}", dir_path.display()))?;

        for entry in WalkDir::new(&dir_path) {
            if let Ok(e) = entry {
                if e.file_type().is_file() {
                    files_archived += 1;
                }
            }
        }
    }

    let encoder = archive
        .into_inner()
        .context("Failed to finalize tar archive")?;
    encoder.finish().context("Failed to finish zstd stream")?;

    Ok(files_archived)
}

/// Create an incremental .tar.zst archive containing only the specified files.
fn create_incremental_archive(
    source: &Path,
    archive_path: &Path,
    changed_files: &[String],
) -> Result<u64> {
    let file = std::fs::File::create(archive_path)
        .with_context(|| format!("Failed to create archive: {}", archive_path.display()))?;

    let encoder = zstd::Encoder::new(file, 3).context("Failed to create zstd encoder")?;
    let mut archive = Builder::new(encoder);
    let mut files_archived: u64 = 0;

    for relative_path in changed_files {
        let full_path = source.join(relative_path);
        if !full_path.exists() {
            warn!("File no longer exists, skipping: {}", relative_path);
            continue;
        }

        let mut file = std::fs::File::open(&full_path)
            .with_context(|| format!("Failed to open: {}", full_path.display()))?;

        archive
            .append_file(relative_path, &mut file)
            .with_context(|| format!("Failed to add to archive: {}", relative_path))?;

        files_archived += 1;
    }

    let encoder = archive
        .into_inner()
        .context("Failed to finalize tar archive")?;
    encoder.finish().context("Failed to finish zstd stream")?;

    Ok(files_archived)
}

/// Fetch the backup manifest from S3.
async fn fetch_manifest(
    client: &S3Client,
    bucket: &str,
    key: &str,
) -> Result<Option<BackupManifest>> {
    let resp = client.get_object().bucket(bucket).key(key).send().await;

    match resp {
        Ok(output) => {
            let bytes = output
                .body
                .collect()
                .await
                .context("Failed to read manifest body")?
                .into_bytes();
            let manifest: BackupManifest =
                serde_json::from_slice(&bytes).context("Failed to parse manifest JSON")?;
            Ok(Some(manifest))
        }
        Err(e) => {
            // NoSuchKey means no previous backup
            let service_err = e.into_service_error();
            if service_err.is_no_such_key() {
                Ok(None)
            } else {
                Err(anyhow::anyhow!("Failed to fetch manifest: {}", service_err))
            }
        }
    }
}

// --- Upload helpers ---

/// Multipart upload threshold (8 MB).
const MULTIPART_THRESHOLD: u64 = 8 * 1024 * 1024;
/// Part size for multipart upload (8 MB).
const PART_SIZE: usize = 8 * 1024 * 1024;

/// Upload a file with progress reporting.
async fn upload_with_progress(
    client: &S3Client,
    bucket: &str,
    key: &str,
    file_path: &Path,
    total_size: u64,
    progress_tx: &watch::Sender<UploadProgress>,
) -> Result<()> {
    info!(
        "Uploading to s3://{}/{} ({:.2} MB)",
        bucket,
        key,
        total_size as f64 / (1024.0 * 1024.0)
    );

    let _ = progress_tx.send(UploadProgress {
        bytes_sent: 0,
        total_bytes: total_size,
    });

    if total_size < MULTIPART_THRESHOLD {
        let body = ByteStream::from_path(file_path)
            .await
            .with_context(|| format!("Failed to read file: {}", file_path.display()))?;

        client
            .put_object()
            .bucket(bucket)
            .key(key)
            .body(body)
            .send()
            .await
            .with_context(|| format!("Failed to upload: s3://{}/{}", bucket, key))?;

        let _ = progress_tx.send(UploadProgress {
            bytes_sent: total_size,
            total_bytes: total_size,
        });
    } else {
        multipart_upload(client, bucket, key, file_path, total_size, progress_tx).await?;
    }

    Ok(())
}

/// Multipart upload with per-part progress.
async fn multipart_upload(
    client: &S3Client,
    bucket: &str,
    key: &str,
    file_path: &Path,
    total_size: u64,
    progress_tx: &watch::Sender<UploadProgress>,
) -> Result<()> {
    use aws_sdk_s3::types::{CompletedMultipartUpload, CompletedPart};
    use tokio::io::AsyncReadExt;

    let create_resp = client
        .create_multipart_upload()
        .bucket(bucket)
        .key(key)
        .send()
        .await
        .context("Failed to initiate multipart upload")?;

    let upload_id = create_resp
        .upload_id()
        .context("No upload ID returned")?
        .to_string();

    let mut file = tokio::fs::File::open(file_path)
        .await
        .with_context(|| format!("Failed to open: {}", file_path.display()))?;

    let mut part_number: i32 = 1;
    let mut bytes_sent: u64 = 0;
    let mut completed_parts: Vec<CompletedPart> = Vec::new();

    loop {
        let mut buf = vec![0u8; PART_SIZE];
        let mut bytes_read = 0;

        loop {
            let n = file
                .read(&mut buf[bytes_read..])
                .await
                .context("Failed to read file")?;
            if n == 0 {
                break;
            }
            bytes_read += n;
            if bytes_read >= PART_SIZE {
                break;
            }
        }

        if bytes_read == 0 {
            break;
        }

        buf.truncate(bytes_read);

        let body = ByteStream::from(buf);
        let upload_resp = client
            .upload_part()
            .bucket(bucket)
            .key(key)
            .upload_id(&upload_id)
            .part_number(part_number)
            .body(body)
            .send()
            .await
            .with_context(|| format!("Failed to upload part {}", part_number))?;

        let etag = upload_resp
            .e_tag()
            .context("No ETag for part")?
            .to_string();

        completed_parts.push(
            CompletedPart::builder()
                .part_number(part_number)
                .e_tag(etag)
                .build(),
        );

        bytes_sent += bytes_read as u64;
        let _ = progress_tx.send(UploadProgress {
            bytes_sent,
            total_bytes: total_size,
        });

        info!(
            "Part {} uploaded ({:.1}%)",
            part_number,
            (bytes_sent as f64 / total_size as f64) * 100.0
        );

        part_number += 1;
    }

    let completed_upload = CompletedMultipartUpload::builder()
        .set_parts(Some(completed_parts))
        .build();

    client
        .complete_multipart_upload()
        .bucket(bucket)
        .key(key)
        .upload_id(&upload_id)
        .multipart_upload(completed_upload)
        .send()
        .await
        .context("Failed to complete multipart upload")?;

    Ok(())
}

/// Upload raw bytes to S3 (for manifests, deletion lists).
async fn upload_bytes(client: &S3Client, bucket: &str, key: &str, data: &[u8]) -> Result<()> {
    let body = ByteStream::from(data.to_vec());
    client
        .put_object()
        .bucket(bucket)
        .key(key)
        .body(body)
        .send()
        .await
        .with_context(|| format!("Failed to upload: s3://{}/{}", bucket, key))?;
    Ok(())
}

// --- S3 Client ---

/// Create an S3 client from config.
pub async fn create_s3_client(
    region: &str,
    endpoint_url: Option<&str>,
    access_key_id: Option<&str>,
    secret_access_key: Option<&str>,
) -> Result<S3Client> {
    let mut config_loader = aws_config::defaults(aws_config::BehaviorVersion::latest())
        .region(aws_sdk_s3::config::Region::new(region.to_string()));

    if let Some(endpoint) = endpoint_url {
        config_loader = config_loader.endpoint_url(endpoint);
    }

    if let (Some(key_id), Some(secret)) = (access_key_id, secret_access_key) {
        let creds = aws_sdk_s3::config::Credentials::new(key_id, secret, None, None, "azersync");
        config_loader = config_loader.credentials_provider(creds);
    }

    let config = config_loader.load().await;

    let mut s3_config = aws_sdk_s3::config::Builder::from(&config);
    if endpoint_url.is_some() {
        s3_config = s3_config.force_path_style(true);
    }

    Ok(S3Client::from_conf(s3_config.build()))
}

/// List existing backups in S3 (for status display).
#[allow(dead_code)]
pub async fn list_backups(
    client: &S3Client,
    bucket: &str,
    prefix: &str,
) -> Result<Vec<BackupInfo>> {
    let resp = client
        .list_objects_v2()
        .bucket(bucket)
        .prefix(prefix)
        .send()
        .await
        .context("Failed to list S3 objects")?;

    let mut backups = Vec::new();

    for object in resp.contents() {
        if let (Some(key), Some(size)) = (object.key(), Some(object.size().unwrap_or(0))) {
            // Skip manifest and deletion files
            if key.ends_with(".tar.zst") {
                backups.push(BackupInfo {
                    key: key.to_string(),
                    size: size as u64,
                    last_modified: object
                        .last_modified()
                        .map(|t| t.to_string())
                        .unwrap_or_default(),
                });
            }
        }
    }

    Ok(backups)
}

/// Information about an existing backup.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct BackupInfo {
    pub key: String,
    pub size: u64,
    pub last_modified: String,
}
