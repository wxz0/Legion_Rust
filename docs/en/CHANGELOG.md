# Changelog

[简体中文](../../CHANGELOG.md) | **English**

All notable changes to **Legion Rust** are documented in this file. The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html). Full Chinese release notes live in `release-notes/` and [GitHub Releases](https://github.com/wxz0/Legion_Rust/releases).

---

## [Unreleased]

---

## [0.1.11] - 2026-12-25

See [release-notes/v0.1.11.md](../../release-notes/v0.1.11.md).

### Added

- Check for plugin updates independently, preview changes, skip versions, and approve new permissions before installation.
- Update plugins in batches, retry failed items, and roll back to a retained previous version.

---

## [0.1.10] - 2026-12-25

See [release-notes/v0.1.10.md](../../release-notes/v0.1.10.md).

### Changed

- Game discovery combines Windows records with plugin results. Manual scans let you review uncertain matches and add or ignore them.
- The game list shows executable icons and keeps search and restore controls on a separate row in narrow windows.

---

## [0.1.9] - 2026-12-23

See [release-notes/v0.1.9.md](../../release-notes/v0.1.9.md).

### Changed

- Plugins and Extensions now has Installed, Marketplace, and Local Plugins tabs. Search plugins, view versions and status, and manage official and local plugins together under Installed. The Marketplace fetches its catalog on first entry and offers a retry if the request fails.
- Settings groups general preferences, startup, Lenovo software, and diagnostics. The update card shows the app version, update progress, and download or install controls. The Lenovo software details open automatically when a suite is running.
- The game overlay requests telemetry for enabled metrics and reduces the work needed to render text and calculate 1% low FPS. The desktop app enumerates discrete GPU processes only when it needs to display them.
- Periodic game library scans pause during gameplay and resume after a 30-second delay. The built-in game library now scans every two minutes.

### Fixed

- Real-time CPU clocks use Windows kernel processor performance data where available and fall back to the OS-reported frequency.
- Improved discrete GPU game detection when switching games. The scheduler refreshes stale process identities to avoid treating an exited game or a reused PID as an active game.

---

## [0.1.8] - 2026-12-22

See [release-notes/v0.1.8.md](../../release-notes/v0.1.8.md).

### Added

- Performance Tuning now saves named profiles with CPU and GPU power and temperature limits, fan settings, and a Windows power plan. Profiles can be edited in other modes and applied when entering Custom mode.
- The game scheduler can use the selected Custom profile or a profile assigned to a game.

### Changed

- Added batch approval for game library directories. Rescans refresh the list when the game scheduler editor is ready to accept the results.
- The desktop app respects the automatic update preference at startup and while running, with randomized intervals of about three hours between periodic checks.
- Recreate desktop power presets and game rules' previous inline power and fan settings in the new profile editor after upgrading.

### Fixed

- Game cleanup preserves Windows power plans selected manually during a game.
- A Custom profile becomes active after its settings are applied successfully. If applying the profile fails on entry to Custom mode, the desktop app offers a retry.
- New profiles no longer reuse deleted profile IDs, so existing game rules cannot resolve to an unrelated new profile.

### Documentation

- Expanded bilingual contributor and maintainer guides, community policies, and issue templates. Updated the Lua Plugin SDK v3, custom installation paths, and 82WM hardware interface documentation.

---

## [0.1.7] - 2026-12-22

See [release-notes/v0.1.7.md](../../release-notes/v0.1.7.md).

### Changed & Optimized
- **Hardware Telemetry**: Fixed an issue where some CPUs always reported base clock; Dashboard and game OSD now refresh real-time dynamic CPU clock frequencies every second with automatic fallback.
- **Idle Agent Memory Optimization**: After monitoring stops and the game scheduler stays idle for ~10 seconds, `LegionAgent` releases reclaimable memory and idle WMI components, automatically canceling/deferring reclamation upon reconnect, telemetry resume, or game launch.
- **Multi-Source Distribution Reliability**: Decoupled main release publishing from Gitee and Cloudflare R2 mirror syncs; strengthened periodic R2 plugin catalog checks, SHA-256 verification, and retry backfill.

### Fixed
- Fixed plugin game-discovery integration tests to consistently use isolated mock directories and improved test coverage.

---

## [0.1.6] - 2026-12-19

See [release-notes/v0.1.6.md](../../release-notes/v0.1.6.md).

### Added
- **Lua Plugin SDK v3 & Game Discovery**: Added declarative game discovery providers, registry hints, and safe well-known directory placeholders; added bounded JSON/XML parsing, isolated plugin KV storage, and explicit user directory approvals.
- Updated desktop plugin UI and game scheduler editor to support custom plugin discovery settings.
- Improved Steam, Epic, EA, and Ubisoft game library discovery flows and regression coverage.

### Changed
- Improved state synchronization across plugin discovery, runtime, and game scheduling, plus desktop UI error handling.

---

## [0.1.5] - 2026-12-19

See [release-notes/v0.1.5.md](../../release-notes/v0.1.5.md).

### Added
- **Cloudflare R2 Multi-Source Distribution**: Official GitHub Actions releases mirror to Cloudflare R2; client supports automatic failover across GitHub, R2, and Gitee while preserving Ed25519 signature and SHA-256 verification.
- Plugin mirror backfill workflow now supports both Gitee and R2 with tiered cache headers.

---

## [0.1.4] - 2026-12-18

See [release-notes/v0.1.4.md](../../release-notes/v0.1.4.md).

### Added
- **GPU Overclocking**: Added GPU OC tab under Performance Tuning with core/memory clock offsets, factory defaults, zero reset, firmware range/step discovery, and safety guards on unplug, mode switch, resume, and abnormal exit.
- **CPU Overclocking**: Added CPU OC tab supporting Legion Zone protocol and AMD PBO parameters (Scalar, Boost Clock Override, Curve Optimizer) with capability/read-only state reporting.
- **Lenovo Service Management**: Added autostart disable/restore support for `LenovoLightingService`.
- **NVML + NVAPI Dual-Channel Telemetry**: Prioritizes NVML for GPU power with automatic NVAPI fallback, adds NVML backup reads for temperature/utilization/clocks/VRAM, while preserving on-demand dGPU polling.

### Changed & Fixed
- Unified desktop visual design, segmented tabs, and game scheduler form layout.
- Fixed OSD `--` GPU power readings on some models, missing GPU OC tab, OC toggle desync with driver state, and CPU OC feature ID detection.

---

## [0.1.3] - 2026-12-17

See [release-notes/v0.1.3.md](../../release-notes/v0.1.3.md).

### Added
- Periodic background sync of Windows-recognized games into the game list while preserving active edits and deletion history.
- In-app update notifications and changelog preview under Settings.
- Installer support for custom verified installation directories and desktop/Start Menu shortcuts; uninstaller options to retain personal configs and optionally restore disabled Lenovo startup entries.

---

## [0.1.0] ~ [0.1.2] - 2026-12-16 ~ 2026-12-17

- Initial public releases establishing the zero-custom-kernel-driver privilege-separated architecture (`LegionAgent` / `LegionUI` / `LegionCLI`), core thermal/power/fan/display/battery/keyboard controls, automation pipelines & game scheduler, BIOS Quirks, Lua plugin sandbox, Inno Setup packaging, and Ed25519 signed release pipeline.

---

[Unreleased]: https://github.com/wxz0/Legion_Rust/compare/v0.1.11...HEAD
[0.1.11]: https://github.com/wxz0/Legion_Rust/compare/v0.1.10...v0.1.11
[0.1.10]: https://github.com/wxz0/Legion_Rust/compare/v0.1.9...v0.1.10
[0.1.9]: https://github.com/wxz0/Legion_Rust/compare/v0.1.8...v0.1.9
[0.1.8]: https://github.com/wxz0/Legion_Rust/compare/v0.1.7...v0.1.8
[0.1.7]: https://github.com/wxz0/Legion_Rust/compare/v0.1.6...v0.1.7
[0.1.6]: https://github.com/wxz0/Legion_Rust/compare/v0.1.5...v0.1.6
[0.1.5]: https://github.com/wxz0/Legion_Rust/compare/v0.1.4...v0.1.5
[0.1.4]: https://github.com/wxz0/Legion_Rust/compare/v0.1.3...v0.1.4
[0.1.3]: https://github.com/wxz0/Legion_Rust/compare/v0.1.2...v0.1.3
[0.1.0]: https://github.com/wxz0/Legion_Rust/releases/tag/v0.1.0
