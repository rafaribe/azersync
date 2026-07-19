# ⚔ AzerSync

Sync your World of Warcraft installation between drives and backup to S3-compatible storage.

Built with Rust. Cross-platform (Linux + Windows). Simple [iced](https://github.com/iced-rs/iced) GUI inspired by [ajour](https://github.com/ajour/ajour).

## Features

- **Rsync-style sync** — copies only changed files (compared by modification time and size)
- **S3 backups** — zstd-compressed tar archives uploaded to any S3-compatible storage (AWS, Garage, MinIO)
- **Cron scheduling** — daemon mode with configurable backup schedule
- **GUI** — dark-themed iced interface with sync/backup buttons and scrollable log
- **CLI** — full command-line interface for scripting and headless use
- **Config** — YAML configuration with environment variable overrides
- **Custom endpoints** — supports self-hosted S3 (Garage, MinIO) with static credentials

## Installation

### Prerequisites

- [mise](https://mise.jdx.dev/) (recommended) or Rust 1.97.1+

### Build

```bash
# Install toolchain via mise
mise install

# Build with GUI (default)
mise run build

# Build without GUI (headless/server)
mise run build-headless
```

The binary will be at `target/release/azersync`.

## Configuration

Copy the example config and edit it:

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
  bucket: "my-wow-backups"
  prefix: "backups/"
  region: "us-east-1"
  endpoint_url: "https://s3.example.com"  # optional, for Garage/MinIO
  access_key_id: "GKxxxxx"               # optional, for Garage/MinIO
  secret_access_key: "xxxxx"             # optional, for Garage/MinIO
  directories:
    - "WTF"
    - "Interface/AddOns"
    - "Screenshots"

schedule:
  cron: "0 0 2 * * * *"  # daily at 2 AM
```

### Environment variable overrides

All config values can be overridden with environment variables:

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

For AWS S3, standard `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` env vars work too.

## Usage

### CLI Commands

```bash
# Validate your config
azersync check

# Sync between drives (dry-run first to see what would change)
azersync sync --dry-run
azersync sync
azersync sync --delete  # also remove files from dest that don't exist in source

# One-time backup to S3
azersync backup

# Run as daemon (cron-scheduled backups)
azersync daemon

# Launch the GUI
azersync gui

# Show next scheduled backup times
azersync next
azersync next -c 10  # show next 10
```

### Options

```
-c, --config <CONFIG>  Path to config file [default: azersync.yaml]
-h, --help             Print help
-V, --version          Print version
```

### GUI

Launch with `azersync gui`. The interface shows:

- Current sync source/destination and S3 target
- **Sync Now** — triggers an immediate sync between drives
- **Backup Now** — creates a zstd-compressed archive and uploads to S3
- Scrollable log view with operation details
- Upcoming scheduled backup times

### Daemon mode

Run `azersync daemon` to start the scheduler. It will:

1. Parse your cron expression
2. Wait until the next scheduled time
3. Perform a backup to S3
4. Repeat

Handles `Ctrl+C` gracefully.

## What gets synced

By default, AzerSync syncs the entire WoW `_retail_` directory between two drives, excluding cache and log files. This keeps your:

- **WTF/** — character settings, saved variables, addon configs
- **Interface/AddOns/** — all installed addons
- **Screenshots/** — in-game screenshots
- **Fonts/** — custom fonts

...in sync between your Windows and Linux installs.

## What gets backed up

Backups are selective — only the directories listed in `backup.directories` are archived. By default:

- `WTF` — your UI layout, keybinds, macros, addon settings
- `Interface/AddOns` — your addon files
- `Screenshots` — your screenshots

Backups are compressed with **zstd** and uploaded as `.tar.zst` files with timestamps (e.g., `azersync_backup_20260719_020000.tar.zst`).

## Development

```bash
mise run check      # cargo check
mise run clippy     # lint
mise run fmt        # format
mise run test       # run tests
mise run sync       # dry-run sync
mise run gui        # launch GUI in dev mode
```

## License

MIT
