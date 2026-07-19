use crate::config::Config;
use crate::sync::{self, SyncOptions, SyncResult};
use crate::{backup, scheduler};
use anyhow::Result;
use iced::widget::{button, column, container, row, scrollable, text, Column};
use iced::{Element, Length, Task, Theme};

/// Launch the GUI application.
pub fn run(config: Config) -> Result<()> {
    iced::application("AzerSync", AzerSync::update, AzerSync::view)
        .theme(|_| Theme::Dark)
        .run_with(move || AzerSync::new(config))
        .map_err(|e| anyhow::anyhow!("GUI error: {}", e))?;
    Ok(())
}

/// Main application state.
struct AzerSync {
    config: Config,
    status: AppStatus,
    logs: Vec<String>,
    last_sync: Option<SyncResult>,
    next_backups: Vec<String>,
}

#[derive(Debug, Clone, Default)]
enum AppStatus {
    #[default]
    Idle,
    Syncing,
    BackingUp,
    Error(String),
}

/// Messages the GUI can send.
#[derive(Debug, Clone)]
#[allow(dead_code)]
enum Message {
    SyncPressed,
    SyncComplete(std::result::Result<SyncResult, String>),
    BackupPressed,
    BackupComplete(std::result::Result<String, String>),
    RefreshSchedule,
}

impl AzerSync {
    fn new(config: Config) -> (Self, Task<Message>) {
        let next_backups =
            scheduler::next_backup_times(&config.schedule.cron, 3).unwrap_or_default();

        let app = Self {
            config,
            status: AppStatus::Idle,
            logs: vec!["AzerSync ready.".to_string()],
            last_sync: None,
            next_backups,
        };

        (app, Task::none())
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::SyncPressed => {
                self.status = AppStatus::Syncing;
                self.logs.push("Starting sync...".to_string());

                let source = self.config.source_path();
                let dest = self.config.destination_path();
                let exclude = self.config.sync.exclude.clone();

                Task::perform(
                    async move {
                        let options = SyncOptions {
                            delete: false,
                            dry_run: false,
                            exclude,
                        };
                        // Run sync in a blocking thread since it's filesystem I/O
                        tokio::task::spawn_blocking(move || {
                            sync::sync_directories(&source, &dest, &options)
                        })
                        .await
                        .map_err(|e| format!("Task join error: {}", e))?
                        .map_err(|e| format!("{:#}", e))
                    },
                    Message::SyncComplete,
                )
            }

            Message::SyncComplete(result) => {
                match result {
                    Ok(sync_result) => {
                        self.logs.push(format!(
                            "Sync complete: {} copied, {} skipped, {:.2} MB",
                            sync_result.files_copied,
                            sync_result.files_skipped,
                            sync_result.bytes_copied as f64 / (1024.0 * 1024.0)
                        ));
                        self.last_sync = Some(sync_result);
                        self.status = AppStatus::Idle;
                    }
                    Err(e) => {
                        self.logs.push(format!("Sync failed: {}", e));
                        self.status = AppStatus::Error(e);
                    }
                }
                Task::none()
            }

            Message::BackupPressed => {
                self.status = AppStatus::BackingUp;
                self.logs.push("Starting backup...".to_string());

                let source = self.config.source_path();
                let backup_config = self.config.backup.clone();

                Task::perform(
                    async move {
                        let client = backup::create_s3_client(
                            &backup_config.region,
                            backup_config.endpoint_url.as_deref(),
                            backup_config.access_key_id.as_deref(),
                            backup_config.secret_access_key.as_deref(),
                        )
                            .await
                            .map_err(|e| format!("{:#}", e))?;
                        let result = backup::perform_backup(&source, &backup_config, &client)
                            .await
                            .map_err(|e| format!("{:#}", e))?;
                        Ok(format!(
                            "Backup uploaded: {} ({:.2} MB)",
                            result.s3_key,
                            result.archive_size as f64 / (1024.0 * 1024.0)
                        ))
                    },
                    Message::BackupComplete,
                )
            }

            Message::BackupComplete(result) => {
                match result {
                    Ok(msg) => {
                        self.logs.push(msg);
                        self.status = AppStatus::Idle;
                    }
                    Err(e) => {
                        self.logs.push(format!("Backup failed: {}", e));
                        self.status = AppStatus::Error(e);
                    }
                }
                Task::none()
            }

            Message::RefreshSchedule => {
                self.next_backups =
                    scheduler::next_backup_times(&self.config.schedule.cron, 3).unwrap_or_default();
                Task::none()
            }
        }
    }

    fn view(&self) -> Element<'_, Message> {
        let title = text("⚔ AzerSync").size(28);

        // Status section
        let status_text = match &self.status {
            AppStatus::Idle => text("Status: Idle").size(16),
            AppStatus::Syncing => text("Status: Syncing...").size(16),
            AppStatus::BackingUp => text("Status: Backing up...").size(16),
            AppStatus::Error(e) => text(format!("Status: Error - {}", e)).size(16),
        };

        // Paths info
        let paths_info = column![
            text(format!("Source: {}", self.config.sync.source)).size(14),
            text(format!("Destination: {}", self.config.sync.destination)).size(14),
            text(format!(
                "S3: s3://{}/{}",
                self.config.backup.bucket, self.config.backup.prefix
            ))
            .size(14),
        ]
        .spacing(4);

        // Action buttons
        let is_busy = !matches!(self.status, AppStatus::Idle);

        let sync_btn = if is_busy {
            button("Sync Now").padding(10)
        } else {
            button("Sync Now").padding(10).on_press(Message::SyncPressed)
        };

        let backup_btn = if is_busy {
            button("Backup Now").padding(10)
        } else {
            button("Backup Now")
                .padding(10)
                .on_press(Message::BackupPressed)
        };

        let buttons = row![sync_btn, backup_btn].spacing(10);

        // Schedule info
        let schedule_section = {
            let mut col = Column::new().spacing(4);
            col = col.push(text("Upcoming backups:").size(14));
            for time in &self.next_backups {
                col = col.push(text(format!("  • {}", time)).size(12));
            }
            col
        };

        // Log view
        let log_section = {
            let mut col = Column::new().spacing(2);
            col = col.push(text("Log:").size(14));
            // Show last 20 log entries
            let start = self.logs.len().saturating_sub(20);
            for entry in &self.logs[start..] {
                col = col.push(text(entry).size(12));
            }
            scrollable(col).height(Length::Fill)
        };

        // Last sync result
        let sync_info = if let Some(result) = &self.last_sync {
            column![text(format!(
                "Last sync: {} copied, {} skipped, {} deleted",
                result.files_copied, result.files_skipped, result.files_deleted
            ))
            .size(12)]
        } else {
            column![text("No sync performed yet").size(12)]
        };

        // Layout
        let content = column![
            title,
            status_text,
            paths_info,
            buttons,
            sync_info,
            schedule_section,
            log_section,
        ]
        .spacing(15)
        .padding(20);

        container(content)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}
