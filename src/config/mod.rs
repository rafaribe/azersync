use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::{Path, PathBuf};

/// Top-level configuration for AzerSync.
#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub sync: SyncConfig,
    pub backup: BackupConfig,
    pub schedule: ScheduleConfig,
}

/// Paths configuration for syncing WoW between two drives.
#[derive(Debug, Clone, Deserialize)]
pub struct SyncConfig {
    /// Source WoW directory (e.g., "D:/Games/World of Warcraft" or "/mnt/ssd/wow")
    pub source: String,
    /// Destination directory to sync to
    pub destination: String,
    /// File patterns to exclude from sync (optional)
    #[serde(default)]
    pub exclude: Vec<String>,
}

/// S3 backup configuration.
#[derive(Debug, Clone, Deserialize)]
pub struct BackupConfig {
    /// S3 bucket name (can be overridden by AZERSYNC_S3_BUCKET env var)
    pub bucket: String,
    /// S3 key prefix for backups
    #[serde(default = "default_prefix")]
    pub prefix: String,
    /// AWS region (can be overridden by AWS_REGION env var)
    pub region: String,
    /// Custom S3 endpoint URL (for Garage, MinIO, etc.)
    /// Override: AZERSYNC_S3_ENDPOINT
    #[serde(default)]
    pub endpoint_url: Option<String>,
    /// S3 access key ID (for local/self-hosted S3)
    #[serde(default)]
    pub access_key_id: Option<String>,
    /// S3 secret access key (for local/self-hosted S3)
    #[serde(default)]
    pub secret_access_key: Option<String>,
    /// Which directories to include in the backup (relative to source)
    #[serde(default = "default_backup_dirs")]
    pub directories: Vec<String>,
}

/// Cron schedule configuration.
#[derive(Debug, Clone, Deserialize)]
pub struct ScheduleConfig {
    /// Cron expression for periodic backups (e.g., "0 0 * * *" for daily at midnight)
    pub cron: String,
}

fn default_prefix() -> String {
    "azersync-backups/".to_string()
}

fn default_backup_dirs() -> Vec<String> {
    vec![
        "WTF".to_string(),
        "Interface/AddOns".to_string(),
        "Screenshots".to_string(),
    ]
}

impl Config {
    /// Load configuration from a YAML file, with env var overrides.
    ///
    /// Env var overrides:
    /// - AZERSYNC_SOURCE → sync.source
    /// - AZERSYNC_DESTINATION → sync.destination
    /// - AZERSYNC_S3_BUCKET → backup.bucket
    /// - AZERSYNC_S3_PREFIX → backup.prefix
    /// - AZERSYNC_S3_REGION / AWS_REGION → backup.region
    /// - AZERSYNC_CRON → schedule.cron
    pub fn load(path: &Path) -> Result<Self> {
        let contents = std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read config file: {}", path.display()))?;

        let mut config: Config = serde_yaml::from_str(&contents)
            .with_context(|| format!("Failed to parse config file: {}", path.display()))?;

        // Apply env var overrides
        config.apply_env_overrides();

        // Expand shell variables/tildes in paths
        config.sync.source = expand_path(&config.sync.source);
        config.sync.destination = expand_path(&config.sync.destination);

        Ok(config)
    }

    /// Apply environment variable overrides to the config.
    fn apply_env_overrides(&mut self) {
        if let Ok(val) = std::env::var("AZERSYNC_SOURCE") {
            self.sync.source = val;
        }
        if let Ok(val) = std::env::var("AZERSYNC_DESTINATION") {
            self.sync.destination = val;
        }
        if let Ok(val) = std::env::var("AZERSYNC_S3_BUCKET") {
            self.backup.bucket = val;
        }
        if let Ok(val) = std::env::var("AZERSYNC_S3_PREFIX") {
            self.backup.prefix = val;
        }
        if let Ok(val) = std::env::var("AZERSYNC_S3_REGION") {
            self.backup.region = val;
        } else if let Ok(val) = std::env::var("AWS_REGION") {
            self.backup.region = val;
        }
        if let Ok(val) = std::env::var("AZERSYNC_S3_ENDPOINT") {
            self.backup.endpoint_url = Some(val);
        }
        if let Ok(val) = std::env::var("AZERSYNC_CRON") {
            self.schedule.cron = val;
        }
    }

    /// Get source path as PathBuf.
    pub fn source_path(&self) -> PathBuf {
        PathBuf::from(&self.sync.source)
    }

    /// Get destination path as PathBuf.
    pub fn destination_path(&self) -> PathBuf {
        PathBuf::from(&self.sync.destination)
    }
}

/// Expand shell-style variables and tilde in a path string.
fn expand_path(path: &str) -> String {
    shellexpand::full(path)
        .unwrap_or_else(|_| std::borrow::Cow::Borrowed(path))
        .to_string()
}
