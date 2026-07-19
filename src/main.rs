mod backup;
mod config;
mod scheduler;
mod sync;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use indicatif::{ProgressBar, ProgressStyle};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{watch, Notify};
use tracing::info;

#[derive(Parser)]
#[command(
    name = "azersync",
    about = "Sync WoW installations between drives and backup to S3",
    version
)]
struct Cli {
    /// Path to config file
    #[arg(short, long, default_value = "azersync.yaml")]
    config: PathBuf,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Sync WoW directory from source to destination
    Sync {
        /// Delete files in destination that don't exist in source
        #[arg(long)]
        delete: bool,

        /// Dry run — show what would be done without making changes
        #[arg(long)]
        dry_run: bool,
    },

    /// Perform a backup to S3 (incremental by default, full base with --full)
    Backup {
        /// Force a full base backup instead of incremental
        #[arg(long)]
        full: bool,
    },

    /// Run as a daemon with scheduled backups
    Daemon,

    /// Validate the config file
    Check,

    /// Show next scheduled backup times
    Next {
        /// How many upcoming times to show
        #[arg(short, long, default_value = "5")]
        count: usize,
    },

    /// Install as a Windows Scheduled Task (Windows only)
    InstallTask {
        /// Task name in Windows Task Scheduler
        #[arg(long, default_value = "AzerSync Backup")]
        name: String,

        /// Cron-style schedule (overrides config). Format: HH:MM
        #[arg(long)]
        time: Option<String>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    // Initialize tracing
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();

    match cli.command {
        Commands::Sync { delete, dry_run } => {
            let config = config::Config::load(&cli.config)?;
            let options = sync::SyncOptions {
                delete,
                dry_run,
                exclude: config.sync.exclude.clone(),
            };

            let result =
                sync::sync_directories(&config.source_path(), &config.destination_path(), &options)?;

            println!("Sync complete:");
            println!("  Files copied:  {}", result.files_copied);
            println!("  Files skipped: {}", result.files_skipped);
            println!("  Files deleted: {}", result.files_deleted);
            println!(
                "  Data transferred: {:.2} MB",
                result.bytes_copied as f64 / (1024.0 * 1024.0)
            );

            if !result.errors.is_empty() {
                println!("\nErrors:");
                for err in &result.errors {
                    println!("  - {}", err);
                }
            }
        }

        Commands::Backup { full } => {
            let config = config::Config::load(&cli.config)?;
            let s3_client = backup::create_s3_client(
                &config.backup.region,
                config.backup.endpoint_url.as_deref(),
                config.backup.access_key_id.as_deref(),
                config.backup.secret_access_key.as_deref(),
            )
            .await?;

            // If --full, delete the manifest to force a base backup
            if full {
                let manifest_key = format!("{}manifest.json", config.backup.prefix);
                let _ = s3_client
                    .delete_object()
                    .bucket(&config.backup.bucket)
                    .key(&manifest_key)
                    .send()
                    .await;
                info!("Forcing full base backup (manifest cleared)");
            }

            // Set up progress channel
            let (progress_tx, mut progress_rx) = watch::channel(backup::UploadProgress {
                bytes_sent: 0,
                total_bytes: 0,
            });

            // Spawn progress bar updater
            let pb = Arc::new(ProgressBar::new(0));
            pb.set_style(
                ProgressStyle::default_bar()
                    .template("{spinner:.green} [{bar:40.cyan/blue}] {bytes}/{total_bytes} ({eta}) {msg}")
                    .unwrap()
                    .progress_chars("█▓░"),
            );

            let pb_clone = pb.clone();
            let progress_handle = tokio::spawn(async move {
                while progress_rx.changed().await.is_ok() {
                    let progress = progress_rx.borrow().clone();
                    if progress.total_bytes > 0 {
                        pb_clone.set_length(progress.total_bytes);
                        pb_clone.set_position(progress.bytes_sent);
                    }
                }
                pb_clone.finish_with_message("done");
            });

            let result = backup::perform_backup_with_progress(
                &config.source_path(),
                &config.backup,
                &s3_client,
                progress_tx,
            )
            .await?;

            let _ = progress_handle.await;

            if result.files_archived == 0 {
                println!("\nNo changes since last backup — nothing to upload.");
            } else {
                println!("\nBackup complete:");
                match &result.backup_type {
                    backup::BackupType::Base => println!("  Type:           full base backup"),
                    backup::BackupType::Incremental { changes, deletions } => {
                        println!("  Type:           incremental");
                        println!("  Changes:        {} files", changes);
                        println!("  Deletions:      {} files", deletions);
                    }
                }
                println!("  Files archived: {}", result.files_archived);
                println!(
                    "  Archive size:   {:.2} MB",
                    result.archive_size as f64 / (1024.0 * 1024.0)
                );
                println!("  S3 key:         {}", result.s3_key);
            }
        }

        Commands::Daemon => {
            let config = config::Config::load(&cli.config)?;
            let shutdown = Arc::new(Notify::new());
            let shutdown_clone = shutdown.clone();

            // Handle Ctrl+C gracefully
            tokio::spawn(async move {
                tokio::signal::ctrl_c()
                    .await
                    .expect("Failed to listen for ctrl+c");
                info!("Received shutdown signal");
                shutdown_clone.notify_one();
            });

            println!("AzerSync daemon started. Press Ctrl+C to stop.");
            scheduler::run_scheduler(config, shutdown).await?;
        }

        Commands::Check => {
            let config = config::Config::load(&cli.config)?;
            scheduler::validate_cron(&config.schedule.cron)?;

            println!("✓ Config file is valid: {}", cli.config.display());
            println!("  Source:      {}", config.sync.source);
            println!("  Destination: {}", config.sync.destination);
            println!("  S3 bucket:   {}", config.backup.bucket);
            println!("  S3 prefix:   {}", config.backup.prefix);
            println!("  Cron:        {}", config.schedule.cron);
            println!("  Excludes:    {:?}", config.sync.exclude);
        }

        Commands::Next { count } => {
            let config = config::Config::load(&cli.config)?;
            let times = scheduler::next_backup_times(&config.schedule.cron, count)?;

            println!("Next {} scheduled backups:", count);
            for (i, time) in times.iter().enumerate() {
                println!("  {}. {}", i + 1, time);
            }
        }

        Commands::InstallTask { name, time } => {
            let config = config::Config::load(&cli.config)?;
            install_windows_task(&name, &cli.config, time.as_deref(), &config)?;
        }
    }

    Ok(())
}

/// Install AzerSync as a Windows Scheduled Task.
fn install_windows_task(
    task_name: &str,
    config_path: &Path,
    time: Option<&str>,
    _config: &config::Config,
) -> Result<()> {
    let exe_path = std::env::current_exe().context("Failed to get current executable path")?;
    let config_path = std::fs::canonicalize(config_path)
        .unwrap_or_else(|_| config_path.to_path_buf());

    let schedule_time = time.unwrap_or("02:00");

    // Generate the schtasks command
    let command = format!(
        r#"schtasks /create /tn "{}" /tr "\"{}\" --config \"{}\" backup" /sc daily /st {} /f"#,
        task_name,
        exe_path.display(),
        config_path.display(),
        schedule_time,
    );

    if cfg!(windows) {
        // On Windows, execute it directly
        println!("Creating Windows Scheduled Task...");
        let output = std::process::Command::new("cmd")
            .args(["/C", &command])
            .output()
            .context("Failed to run schtasks")?;

        if output.status.success() {
            println!("✓ Task '{}' created successfully!", task_name);
            println!("  Schedule: Daily at {}", schedule_time);
            println!("  Command:  azersync --config \"{}\" backup", config_path.display());
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            anyhow::bail!("Failed to create task: {}", stderr);
        }
    } else {
        // On Linux, just print the command for the user
        println!("This command is for Windows. Run this in PowerShell or CMD:");
        println!();
        println!("  {}", command);
        println!();
        println!("Or for a sync + backup combo task:");
        println!();
        println!(
            r#"  schtasks /create /tn "{}" /tr "\"{}\" --config \"{}\" sync && \"{}\" --config \"{}\" backup" /sc daily /st {} /f"#,
            task_name,
            exe_path.display(),
            config_path.display(),
            exe_path.display(),
            config_path.display(),
            schedule_time,
        );
        println!();
        println!("Or use cron on Linux:");
        println!("  crontab -e");
        println!(
            "  0 2 * * * {} --config {} backup",
            exe_path.display(),
            config_path.display()
        );
    }

    Ok(())
}
