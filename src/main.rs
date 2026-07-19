mod backup;
mod config;
#[cfg(feature = "gui")]
mod gui;
mod scheduler;
mod sync;

use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Notify;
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

    /// Perform a one-time backup to S3
    Backup,

    /// Run as a daemon with scheduled backups
    Daemon,

    /// Launch the GUI
    #[cfg(feature = "gui")]
    Gui,

    /// Validate the config file
    Check,

    /// Show next scheduled backup times
    Next {
        /// How many upcoming times to show
        #[arg(short, long, default_value = "5")]
        count: usize,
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

        Commands::Backup => {
            let config = config::Config::load(&cli.config)?;
            let s3_client = backup::create_s3_client(
                &config.backup.region,
                config.backup.endpoint_url.as_deref(),
                config.backup.access_key_id.as_deref(),
                config.backup.secret_access_key.as_deref(),
            ).await?;
            let result =
                backup::perform_backup(&config.source_path(), &config.backup, &s3_client).await?;

            println!("Backup complete:");
            println!("  Files archived: {}", result.files_archived);
            println!(
                "  Archive size:   {:.2} MB",
                result.archive_size as f64 / (1024.0 * 1024.0)
            );
            println!("  S3 key:         {}", result.s3_key);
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

        #[cfg(feature = "gui")]
        Commands::Gui => {
            let config = config::Config::load(&cli.config)?;
            gui::run(config)?;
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
    }

    Ok(())
}
