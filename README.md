# ⚔ AzerSync

Sync your World of Warcraft installation between drives and perform incremental backups to S3-compatible storage.

Built with Rust. Cross-platform (Linux + Windows).

## Features

- **Rsync-style sync** — copies only changed files (compared by modification time and size)
- **Incremental backups** — only uploads files that changed since the last backup (like CloudNativePG's WAL archiving approach)
- **Full base backups** — on-demand with `--full` flag
- **Progress bar** — real-time upload progress with multipart support
- **Cron scheduling** — daemon mode with configurable schedule
- **Windows Task Scheduler** — built-in `install-task` command
- **S3-compatible** — works with AWS S3, Garage, MinIO, or any S3 endpoint
- **Config** — YAML configuration with environment variable overrides

## How incremental backups work

AzerSync follows a strategy similar to [CloudNativePG](https://cloudnative-pg.io/)'s backup approach:

1. **First run** → performs a full base backup (all files archived as `.tar.zst`)
2. **Subsequent runs** → compares current files against a manifest stored in S3, only uploads changed/new files
3. **Manifest** → a `manifest.json` in your S3 prefix tracks every file's path, size, and mtime
4. **Deletions** → tracked in separate `deletions_<timestamp>.json` files

To restore: apply the base backup, then layer incrementals on top in order.

To force a fresh full backup at any time:
```bash
azersync backup --full
```

## Installation

### Prerequisites

- [mise](https://mise.jdx.dev/) (recommended) or Rust 1.97.1+

### Build

```bash
# Install toolchain via mise
mise install

# Build
mise run build
```

The binary will be at `target/release/azersync`.

## Configuration

```bash
cp azersync.example.yaml azersync.yaml
```

### Example config

```yaml
sync:
  source: "/mnt/windows/World of Warcraft/_retail_"
  destination: "/home/user/games/wow/_retail_"
  exclude:
    - "Cache"
    - "Logs"
    - "*.log"
    - "GPUCache"

backup:
  bucket: "azersync"
  prefix: "backups/"
  region: "us-east-1"
  endpoint_url: "https://s3.example.com"  # for Garage/MinIO
  access_key_id: "GKxxxxx"
  secret_access_key: "xxxxx"
  directories:
    - "WTF"
    - "Interface/AddOns"
    - "Screenshots"

schedule:
  cron: "0 0 2 * * * *"  # daily at 2 AM
```

### Environment variable overrides

| Variable | Overrides |
|----------|-----------|
| `AZERSYNC_SOURCE` | `sync.source` |
| `AZERSYNC_DESTINATION` | `sync.destination` |
| `AZERSYNC_S3_BUCKET` | `backup.bucket` |
| `AZERSYNC_S3_PREFIX` | `backup.prefix` |
| `AZERSYNC_S3_REGION` | `backup.region` |
| `AZERSYNC_S3_ENDPOINT` | `backup.endpoint_url` |
| `AWS_REGION` | `backup.region` (fallback) |
| `AZERSYNC_CRON` | `schedule.cron` |

## Usage

### CLI Commands

```bash
# Validate config
azersync check

# Sync between drives
azersync sync --dry-run
azersync sync
azersync sync --delete  # remove extra files from dest

# Incremental backup (default)
azersync backup

# Force full base backup
azersync backup --full

# Run as daemon (cron-scheduled backups)
azersync daemon

# Show next scheduled backup times
azersync next
azersync next -c 10

# Install as Windows Scheduled Task
azersync install-task
azersync install-task --time 03:00
azersync install-task --name "WoW Backup" --time 02:30
```

### Scheduling

**Linux (cron):**
```bash
# Edit crontab
crontab -e

# Add (daily at 2 AM):
0 2 * * * /path/to/azersync --config /path/to/azersync.yaml backup
```

**Linux (systemd timer):**
```bash
azersync daemon  # runs with built-in cron scheduler
```

**Windows (Task Scheduler):**
```bash
azersync install-task --time 02:00
```

This creates a Windows Scheduled Task that runs `azersync backup` daily at the specified time.

## What gets synced

The entire source directory (typically `_retail_`) is synced to the destination, excluding cache/log patterns. This keeps your addons, settings, and screenshots in sync between Windows and Linux.

## What gets backed up

Only the directories listed in `backup.directories`:

- `WTF` — character settings, saved variables, addon configs
- `Interface/AddOns` — addon files
- `Screenshots` — in-game screenshots

Compressed with **zstd** as `.tar.zst` archives.

## S3 bucket structure

After a few backups, your bucket looks like:

```
backups/
├── manifest.json                          # current state (updated each run)
├── azersync_base_20260719_020000.tar.zst  # full base backup
├── azersync_incremental_20260720_020000.tar.zst  # only changed files
├── azersync_incremental_20260721_020000.tar.zst
└── deletions_20260721_020000.json         # files deleted since last backup
```

## Development

```bash
mise run check      # cargo check
mise run clippy     # lint
mise run fmt        # format
mise run test       # run tests
mise run build      # release build
mise run clean      # clean artifacts
```

## License

MIT
