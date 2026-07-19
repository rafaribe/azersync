use anyhow::{Context, Result};
use chrono::Utc;
use cron::Schedule;
use std::str::FromStr;
use std::sync::Arc;
use tokio::sync::Notify;
use tracing::{error, info};

use crate::backup;
use crate::config::Config;

/// Run the backup scheduler as a daemon.
/// Parses the cron expression and triggers backups at the scheduled times.
pub async fn run_scheduler(config: Config, shutdown: Arc<Notify>) -> Result<()> {
    let schedule = Schedule::from_str(&config.schedule.cron)
        .with_context(|| format!("Invalid cron expression: {}", config.schedule.cron))?;

    info!("Scheduler started with cron: {}", config.schedule.cron);

    // Show next few scheduled times
    let upcoming: Vec<_> = schedule.upcoming(Utc).take(3).collect();
    for time in &upcoming {
        info!("Next scheduled backup: {}", time);
    }

    let s3_client = backup::create_s3_client(
        &config.backup.region,
        config.backup.endpoint_url.as_deref(),
        config.backup.access_key_id.as_deref(),
        config.backup.secret_access_key.as_deref(),
    ).await?;

    loop {
        let now = Utc::now();
        let next = schedule
            .upcoming(Utc)
            .next()
            .context("No upcoming schedule times")?;

        let duration = (next - now).to_std().unwrap_or(std::time::Duration::from_secs(60));
        info!("Next backup in: {:?}", duration);

        // Wait for either the next scheduled time or a shutdown signal
        tokio::select! {
            _ = tokio::time::sleep(duration) => {
                info!("Triggering scheduled backup...");
                let source = config.source_path();
                match backup::perform_backup(&source, &config.backup, &s3_client).await {
                    Ok(result) => {
                        info!(
                            "Scheduled backup complete: {} files, {:.2} MB -> s3://{}",
                            result.files_archived,
                            result.archive_size as f64 / (1024.0 * 1024.0),
                            result.s3_key
                        );
                    }
                    Err(e) => {
                        error!("Scheduled backup failed: {:#}", e);
                    }
                }
            }
            _ = shutdown.notified() => {
                info!("Scheduler shutting down");
                break;
            }
        }
    }

    Ok(())
}

/// Validate a cron expression without running the scheduler.
pub fn validate_cron(expr: &str) -> Result<()> {
    Schedule::from_str(expr)
        .with_context(|| format!("Invalid cron expression: {}", expr))?;
    Ok(())
}

/// Get the next N upcoming backup times for display.
pub fn next_backup_times(expr: &str, count: usize) -> Result<Vec<String>> {
    let schedule =
        Schedule::from_str(expr).with_context(|| format!("Invalid cron expression: {}", expr))?;

    let times: Vec<String> = schedule
        .upcoming(Utc)
        .take(count)
        .map(|t| t.format("%Y-%m-%d %H:%M:%S UTC").to_string())
        .collect();

    Ok(times)
}
