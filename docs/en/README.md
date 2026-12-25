# Legion Rust Documentation Index

[简体中文](../README.md) | **English**

Welcome to the **Legion Rust** documentation hub. Core community, onboarding, developer, and maintainer guides are maintained in both Chinese (primary) and English; detailed user/hardware reference docs are linked below (community translations welcome!).

## English Guides

| Category | Document | Description |
| --- | --- | --- |
| Overview | [README (English)](../../README.en.md) | Low-memory architecture, OEM feature parity, official interfaces, and quick start |
| User Guide | [Supported Devices & Compatibility](guide/supported-devices.md) | Dynamic probing requirements, verified Legion models, and expected firmware differences |
| Community | [Contributing Guide](CONTRIBUTING.md) | Prerequisites, `--mock` workflow, codebase map, safety invariants, and PR process |
| Community | [Security Policy](SECURITY.md) | Supported versions, private vulnerability reporting, and security boundaries |
| Community | [Changelog](CHANGELOG.md) | Version history and highlights (`v0.1.0` ~ `v0.1.11`) |
| Community | [Code of Conduct](CODE_OF_CONDUCT.md) | Contributor Covenant v2.1 |
| Developer | [Adding a Hardware Control Feature](dev/adding-a-feature.md) | Vertical-slice walkthrough from `legion-common` & `legion-hal` to `legion-ui` / `legion-cli` |
| Developer | [Testing & Verification Guide](dev/testing.md) | Workspace tests, headless Slint UI tests, `--mock` runs, scheduler & plugin fixture regressions |
| Hardware | [Contributing Hardware Support & BIOS Quirks](hardware/contributing-hardware.md) | Read-only probe workflow, privacy checks, hardware issue reporting, and TOML quirk validation |
| Maintainer | [Build, Packaging, Signing & Release](maintainers/release-and-signing.md) | Static-CRT builds, Inno Setup, separated Ed25519 keys, CI gates, and Gitee/R2 mirroring |

## Full Technical Reference (Chinese Primary)

| Category | Document | Description |
| --- | --- | --- |
| User Guide | [Getting Started & Host Setup](../guide/getting-started.md) | Mock mode, real-hardware run, tray, conflicting Lenovo components, and autostart |
| User Guide | [LegionCLI Reference](../guide/cli.md) | All CLI subcommands, arguments, and mock examples |
| User Guide | [Automation & Game Scheduler](../guide/automation.md) | TOML pipelines, game profiles, memory cleanup, and regression script |
| User Guide | [Troubleshooting & Diagnostics](../guide/troubleshooting.md) | `--probe` / `diagnose`, permission errors, conflict services, and dGPU polling checks |
| Architecture | [Software Architecture Overview](../architecture/overview.md) | 3 executables + 12 crates, Named Pipe IPC, on-demand dGPU polling, and technical constraints |
| Hardware | [BIOS Quirks](../hardware/quirks.md) | Firmware quirk format, `--validate-quirks`, and community submissions |
| Hardware | [82WM Hardware Interface Reference](../hardware/hardware_interfaces_82wm.md) | Legion R9000P ARX8 (82WM) WMI / `EnergyDrv` / display & peripheral interface notes |
| Plugins | [Lua Plugin SDK v3](../plugin-sdk/README.md) | Event plugins, declarative UI slots, private KV storage, and game discovery sandbox |
| Desktop UI | [UI Pitfalls & Regression Notes](../ui/pitfalls.md) | Slint 1.19 + winit 0.30 real-world pitfalls and headless UI regression tests |

## Related Repositories & Agent Guidelines

- AI Coding Agent rules: [AGENTS.md](../../AGENTS.md) and [crates/legion-ui/AGENTS.md](../../crates/legion-ui/AGENTS.md).
- Dedicated plugins repository: [wxz0/legion-rust-plugins](https://github.com/wxz0/legion-rust-plugins) and its [Plugin Contributing Guide](https://github.com/wxz0/legion-rust-plugins/blob/main/CONTRIBUTING.md).
