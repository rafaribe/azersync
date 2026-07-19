use anyhow::{Context, Result};
use aws_sdk_s3::Client as S3Client;
use std::path::Path;
use tar::Builder;
use tracing::{info, warn};

use crate::config::BackupConfig;

/// Result of a backup operation.
#[derive(Debug, Clone)]
pub struct BackupResult {
    pub archive_size: u64,
    pub s3_key: String,
    pub files_archived: u64,
}

/// Create a compressed tar archive of the specified directories and upload to S3.
pub async fn perform_backup(
    source: &Path,
    config: &BackupConfig,
    s3_client: &S3Client,
) -> Result<BackupResult> {
    let timestamp = chrono::Utc::now().format("%Y%m%d_%H%M%S");
    let archive_name = format!("azersync_backup_{}.tar.zst", timestamp);

    // Create archive in a temp directory
    let temp_dir = std::env::temp_dir();
    let archive_path = temp_dir.join(&archive_name);

    info!("Creating backup archive: {}", archive_path.display());

    let files_archived = create_archive(source, &archive_path, &config.directories)?;

    let archive_size = std::fs::metadata(&archive_path)
        .context("Failed to read archive metadata")?
        .len();

    info!(
        "Archive created: {:.2} MB, {} files",
        archive_size as f64 / (1024.0 * 1024.0),
        files_archived
    );

    // Upload to S3
    let s3_key = format!("{}{}", config.prefix, archive_name);
    upload_to_s3(s3_client, &config.bucket, &s3_key, &archive_path).await?;

    // Clean up temp archive
    if let Err(e) = std::fs::remove_file(&archive_path) {
        warn!("Failed to remove temp archive: {}", e);
    }

    info!("Backup uploaded to s3://{}/{}", config.bucket, s3_key);

    Ok(BackupResult {
        archive_size,
        s3_key,
        files_archived,
    })
}

/// Create a .tar.zst archive of specified directories relative to the source path.
fn create_archive(source: &Path, archive_path: &Path, directories: &[String]) -> Result<u64> {
    let file = std::fs::File::create(archive_path)
        .with_context(|| format!("Failed to create archive: {}", archive_path.display()))?;

    // Use zstd compression (level 3 is a good balance of speed/ratio)
    let encoder = zstd::Encoder::new(file, 3)
        .context("Failed to create zstd encoder")?;
    let mut archive = Builder::new(encoder);
    let mut files_archived: u64 = 0;

    for dir_name in directories {
        let dir_path = source.join(dir_name);
        if !dir_path.exists() {
            warn!(
                "Backup directory does not exist, skipping: {}",
                dir_path.display()
            );
            continue;
        }

        info!("Adding to archive: {}", dir_name);
        files_archived += add_directory_to_archive(&mut archive, &dir_path, dir_name)?;
    }

    // Finish the archive: first finalize tar, then finish zstd
    let encoder = archive
        .into_inner()
        .context("Failed to finalize tar archive")?;
    encoder.finish().context("Failed to finish zstd stream")?;

    Ok(files_archived)
}

/// Recursively add a directory to the tar archive.
fn add_directory_to_archive(
    archive: &mut Builder<zstd::Encoder<'static, std::fs::File>>,
    dir_path: &Path,
    prefix: &str,
) -> Result<u64> {
    let mut count: u64 = 0;

    archive
        .append_dir_all(prefix, dir_path)
        .with_context(|| format!("Failed to add directory to archive: {}", dir_path.display()))?;

    // Count files for reporting
    for entry in walkdir::WalkDir::new(dir_path) {
        if let Ok(entry) = entry {
            if entry.file_type().is_file() {
                count += 1;
            }
        }
    }

    Ok(count)
}

/// Upload a file to S3.
async fn upload_to_s3(
    client: &S3Client,
    bucket: &str,
    key: &str,
    file_path: &Path,
) -> Result<()> {
    info!("Uploading to s3://{}/{}", bucket, key);

    let body = aws_sdk_s3::primitives::ByteStream::from_path(file_path)
        .await
        .with_context(|| format!("Failed to read file for upload: {}", file_path.display()))?;

    client
        .put_object()
        .bucket(bucket)
        .key(key)
        .body(body)
        .send()
        .await
        .with_context(|| format!("Failed to upload to S3: s3://{}/{}", bucket, key))?;

    Ok(())
}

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

    // Use static credentials from config if provided
    if let (Some(key_id), Some(secret)) = (access_key_id, secret_access_key) {
        let creds = aws_sdk_s3::config::Credentials::new(key_id, secret, None, None, "azersync");
        config_loader = config_loader.credentials_provider(creds);
    }

    let config = config_loader.load().await;

    let mut s3_config = aws_sdk_s3::config::Builder::from(&config);

    // Force path-style addressing for S3-compatible services (Garage, MinIO, etc.)
    if endpoint_url.is_some() {
        s3_config = s3_config.force_path_style(true);
    }

    Ok(S3Client::from_conf(s3_config.build()))
}

/// List existing backups in S3 (for status/GUI).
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
