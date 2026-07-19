# ⚔ AzerSync

Sync your World of Warcraft installation between drives and backup to S3.

Built with Rust. Cross-platform (Linux + Windows). Simple iced GUI inspired by [ajour](https://github.com/ajour/ajour).

## Features

- **Rsync-style sync** — copies only changed files (by mtime/size) between two drives
- **S3 backups** — compressed tar.gz uploads of WTF, AddOns, Screenshots
- **Cron scheduling** — daemon mode with configurable backup schedule
- **GUI** — simple iced-based interface with sync/backup buttons and log view
- **CLI** — full command-line interface for scripting and headless use
- **Config** — YAML config with environment variable overrides

## Usage

```bash
# Copy example config and edit
cp azersync.example.yaml azersync.yaml

# Validate config
azersync check

# Sync between drives
azersync sync
azersync sync --dry-run
azersync sync --delete  # remove extra files from destination

# One-time backup to S3
azersync backup

# Run daemon (cron-scheduled backups)
azersync daemon

# Launch GUI
azersync gui

# Show next scheduled backups
azersync next
```

## Build

```bash
# With GUI (default)
cargo build --release

# Without GUI (headless/server)
cargo build --release --no-default-features
```

## Configuration

See [azersync.example.yaml](azersync.example.yaml) for all options.

### Environment Variable Overrides

| Variable | Overrides |
|----------|-----------|
| `AZERSYNC_SOURCE` | `sync.source` |
| `AZERSYNC_DESTINATION` | `sync.destination` |
| `AZERSYNC_S3_BUCKET` | `backup.bucket` |
| `AZERSYNC_S3_PREFIX` | `backup.prefix` |
| `AZERSYNC_S3_REGION` | `backup.region` |
| `AWS_REGION` | `backup.region` (fallback) |
| `AZERSYNC_CRON` | `schedule.cron` |

## License

MIT
