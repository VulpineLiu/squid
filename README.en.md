# Squid

[中文](README.md) | **English**

A local system-care app for macOS and Windows. Built with Rust and React + Tauri 2, with the desktop app, CLI and TUI sharing one scanning, deletion and safety engine.

## Features

- **Space cleaning**: 38 built-in rules on macOS and 30 on Windows for caches, logs, crash reports, developer data, upgrade installers and Trash; duplicate files, large files, and rebuildable project artifacts, disk images and stale downloads with project-age protection.
- **App uninstall & system maintenance**: one plan for the app itself plus preferences, caches, containers or AppData leftovers; Windows also adds one-click repair, privacy cleaning and system optimization.
- **Security & permissions**: read-only XProtect / Defender status, quick / full / custom scans, confirmed / suspicious / advisory findings, reversible quarantine and a trust allowlist; startup items, background programs and Windows context-menu and popup rules are managed by ownership.
- **Live monitoring & floating toolbar**: CPU, memory, GPU, network, disk, battery and processes, with signature status and startup source in the process list; live status can live on the desktop in a focus-free floating toolbar.
- **History, restore & updates**: real deletions are written to a local ledger, and anything still in the Trash or Recycle Bin can be restored; in-app updates verify file size and SHA-256.
- **Local and private**: no cloud service and no root required; no daemon, kernel extension or privileged helper is installed, and file names, hashes, scan findings and quarantined files are never uploaded.

The interface follows the system language by default and can be switched to Simplified Chinese or English in Settings.

## Download & Install

Installers are published on [GitHub Releases](https://github.com/VulpineLiu/squid/releases) and in the [origin release directory](https://git.unissense.tech/mula/nex_squid/src/branch/releases):

- macOS 12+: `Squid-<version>-macOS-universal.dmg` (universal binary for Intel + Apple Silicon)
- Windows 10/11 x64: `Squid-Setup-<version>-win-x64.exe`

The GitHub repository mirrors source and does not carry the `releases` branch; installers are also attached to GitHub Releases, while in-app updates still check the origin channel. Builds on both platforms are currently unsigned. On macOS, right-click the app → Open if Gatekeeper blocks the first launch; on Windows, choose More info → Run anyway when SmartScreen appears. See the [Usage Guide](docs/USAGE.md) for details.

## Documentation

- Usage Guide: [English](docs/USAGE.md) · [中文](docs/USAGE.zh-CN.md)
- Changelog: [中文](CHANGELOG.md)
- Architecture: [中文](docs/ARCHITECTURE.md)
- Desktop: [中文](docs/DESKTOP.md)
- Security: [中文](docs/SECURITY.md)
- Release & updates: [中文](docs/RELEASE.md)
- Design standard: [中文](docs/DESIGN.md)

Project documentation other than the Usage Guide is currently written in Chinese.

## Build from Source

Prerequisites:

- Common: Node.js 20+, pnpm, Rust stable, Git
- macOS: Xcode Command Line Tools
- Windows: MSVC Build Tools, WebView2 Runtime

```bash
pnpm install
pnpm desktop:dev      # development
pnpm desktop:build    # build an installer for the current platform
```

CLI / TUI:

```bash
cargo build --release -p squid-cli
```

## Project Structure

```text
src/            React desktop interface
src-tauri/      Tauri shell, native commands, tray, permissions and updater
crates/         Rust core, platform layer, rules, monitoring, security, CLI and TUI
docs/           Usage, architecture, desktop, security and release documentation
scripts/        Build, verification and dual-platform release scripts
```

## License

Licensed under [GPL-3.0-only](LICENSE). Copyright © 2026 [mula.liu](https://github.com/VulpineLiu). See [`COPYRIGHT`](COPYRIGHT) for the full attribution.
