<div align="center">

<img src="assets/legion.png" width="72" alt="Legion Rust" />

# Legion Rust

**Ultra-low-memory Windows performance & hardware control utility for Lenovo Legion laptops**

[简体中文](README.md) | **English**

[![Windows CI](https://github.com/wxz0/Legion_Rust/actions/workflows/ci.yml/badge.svg)](https://github.com/wxz0/Legion_Rust/actions/workflows/ci.yml)
[![Latest Release](https://img.shields.io/github/v/release/wxz0/Legion_Rust)](https://github.com/wxz0/Legion_Rust/releases)
[![License: GPL-3.0-only](https://img.shields.io/badge/License-GPL--3.0--only-blue.svg)](LICENSE)
[![Platform: Windows 10/11 x64](https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-0078D6.svg)](#installation--usage)

</div>

---

**Legion Rust** is a lightweight, native Rust alternative to heavy OEM control suites for Lenovo Legion laptops. It already covers **most official Lenovo Vantage / Legion Zone core features** while maintaining an **ultra-low memory footprint** and relying almost exclusively on **official Lenovo/NVIDIA/Windows interfaces with zero custom kernel drivers**.

## Why Legion Rust?

### 1. Ultra-Low Memory Footprint & Power Efficiency
- **Pure Native Rust**: No Electron, WebView2, or .NET runtime overhead; the resident `LegionAgent` runs on a single-threaded `tokio` (`current_thread`) runtime.
- **Process Separation — Zero Idle UI Memory**: Only the lightweight `LegionAgent.exe` stays in the system tray; closing the software-rendered Slint desktop window (`LegionUI.exe`) immediately releases 100% of UI memory.
- **Automatic Idle Memory Reclamation**: After telemetry stops and the game scheduler stays idle for ~10 seconds, `LegionAgent` proactively trims reclaimable memory and releases idle WMI components.
- **Strict On-Demand dGPU Polling**: Software UI rendering never wakes the dGPU. NVIDIA dGPU telemetry is requested only while viewing Dashboard or GPU & Display, and subscriptions are released on page switch, minimize, or window close. NVAPI is never loaded when the dGPU is asleep or power state is unknown, and Battery / Plugins pages never poll the dGPU.

### 2. Most Official OEM Features Already Implemented

| Category | Implemented Capabilities |
| --- | --- |
| **Performance & Cooling** | Quiet / Balanced / Performance / Custom mode switching; custom power limits (PL1 / PL2 / Peak / CrossLoad / TGP / Dynamic Boost, etc.) & thermal limits; named power presets; 10-point firmware fan curve editing & full-speed fan toggle |
| **CPU / GPU Overclocking** | Official Legion Zone protocol support: GPU core & memory clock offsets, factory defaults, and safe zero-reset (with AC-unplug, mode-change, resume, and exit guards); AMD PBO parameter inspection & firmware-exposed tuning (Scalar / Boost Clock Override / Curve Optimizer) |
| **Graphics, Display & OSD** | Hybrid / Discrete / iGPU-only switching and hybrid dGPU restart; internal panel refresh rate & brightness; HDR / Overdrive toggles; NVML + NVAPI dual-channel GPU telemetry, real-time dynamic CPU clock frequency, and floating OSD overlay (always / in-game only) |
| **Battery & Power Policies** | Mutually exclusive battery conservation & rapid charge, night charge, Always-On USB, Flip-to-Start, Instant Boot, plus battery health, full/design capacity, cycle count, and charge/discharge rate |
| **Keyboard & Peripherals** | Capability-gated white backlight, 4-zone RGB static color, or Spectrum brightness; lid Logo light; Fn lock / Win key lock / Touchpad lock |
| **Automation & Game Scheduler** | TOML rule pipelines; per-game automatic profile switching with delayed restore (manual control always takes priority); game library discovery & memory cleanup |
| **Plugins & Conflict Control** | Sandboxed Lua 5.4 plugin host (SDK v3: events, declarative UI slots, game discovery); lossless pause/restore of conflicting Lenovo Vantage / Legion Zone / Legion Space services and startup entries; elevated scheduled-task autostart |

### 3. Official Underlying Interfaces — Zero Custom Kernel Drivers

Legion Rust **ships zero custom `.sys` kernel drivers**, staying compatible with Windows Memory Integrity (HVCI) and game anti-cheat systems:

| Subsystem | Official / Native Underlying Interface |
| --- | --- |
| Thermal modes, custom power/temp limits, fan tables, CPU OC | **Official Lenovo ACPI WMI** (`root\WMI`: `LENOVO_GAMEZONE_DATA`, `LENOVO_OTHER_METHOD`, `LENOVO_CAPABILITY_DATA_00/01`, `LENOVO_FAN_TABLE_DATA`, `LENOVO_CPU_OVERCLOCKING_DATA`, etc.) |
| Battery conservation/rapid charge, extended battery info, white backlight, power policies | **Official Signed Lenovo Power Driver** (`\\.\EnergyDrv` / `ACPIVPC` IOCTL) |
| 4-zone RGB & Spectrum keyboard backlight | **Standard Windows USB HID** |
| dGPU telemetry & GPU clock offset OC | **Official NVIDIA Driver Interfaces** (NVML + NVAPI dual-channel, loaded on demand) |
| Refresh rate, HDR, brightness, battery stats, process & memory ops | **Native Windows APIs** (CCD `DisplayConfig`, `WmiMonitorBrightness`, Battery Class IOCTL, Win32 APIs) |

> Every real-hardware write enforces **manual priority** and validates driver health, AC power preconditions, conflicting Lenovo services, and real-time firmware min/max/step limits, backed by dynamic per-model capability probing and TOML BIOS Quirks.

---

## Installation & Usage

1. Download the latest `Legion-Setup.exe` from [GitHub Releases](https://github.com/wxz0/Legion_Rust/releases) (supports custom verified installation directories and clean uninstall/config retention options).
2. Built-in updater verifies every release with Ed25519 signatures and SHA-256 checksums across GitHub, Cloudflare R2, and Gitee mirrors.
3. If Lenovo Vantage, Legion Zone, or Legion Space is installed, use **Settings & Diagnostics → Conflicting Lenovo Components / Lenovo Autostart** to safely pause or disable them without destructive removal (restorable at any time or on uninstall).

---

## Build from Source & Contribute

Contributions are warmly welcome! **No Lenovo Legion laptop is required to contribute**—the built-in `--mock` mode lets you develop and test UI, CLI, automation, and plugins safely on any Windows 10/11 PC.

Prerequisites: Windows 10/11 (x64), Rust 1.85+ (Edition 2024), Visual Studio Build Tools (MSVC + Windows SDK). See [Contributing Guide](docs/en/CONTRIBUTING.md) for the full onboarding workflow.

### 1. Mock Device Mode (Recommended for Development)

Mock state lives in the Agent's process memory without touching real hardware. Run in two PowerShell terminals:

```powershell
# Terminal 1: Start the mock Agent
cargo run -p legion-agent -- --mock
```

```powershell
# Terminal 2: Launch the desktop UI or run CLI commands
cargo run -p legion-desktop -- --mock
cargo run -p legion-cli -- --mock status
cargo run -p legion-cli -- --mock set-mode quiet
cargo run -p legion-cli -- --mock battery-conservation on
cargo run -p legion-cli -- --mock watch
```

### 2. Real Hardware Probing & Execution

```powershell
# Read-only hardware probe (prints model, BIOS, driver health, capabilities, and conflicts without writing)
cargo run -p legion-agent -- --probe
```

In the same Windows logon session, run `cargo run -p legion-agent` (or `LegionAgent.exe`) **as Administrator**, then run `cargo run -p legion-desktop` or `cargo run -p legion-cli -- status` **as a standard user**.

### 3. Pre-PR Verification

```powershell
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

When modifying game auto-scheduling or desktop editor sync logic, also run the isolated regression script:

```powershell
.\apps\legion-agent\tests\mock_scheduler.ps1 -DesktopEditor
```

---

## Documentation & Community

- **Community, Developer & Maintainer Docs (English)**
  - [English Documentation Hub](docs/en/README.md) ([简体中文](docs/README.md))
  - [Supported Devices & Compatibility](docs/en/guide/supported-devices.md) & [Contributing Hardware Support](docs/en/hardware/contributing-hardware.md)
  - [Contributing Guide](docs/en/CONTRIBUTING.md) ([简体中文](CONTRIBUTING.md))
  - [Adding a Hardware Control Feature](docs/en/dev/adding-a-feature.md) & [Testing Guide](docs/en/dev/testing.md)
  - [Maintainer Release & Signing Guide](docs/en/maintainers/release-and-signing.md)
  - [Security Policy](docs/en/SECURITY.md), [Changelog](docs/en/CHANGELOG.md), and [Code of Conduct](docs/en/CODE_OF_CONDUCT.md)
- **Technical Documentation (Chinese primary; translations welcome)**
  - [Full Documentation Index](docs/README.md)
  - [Software Architecture Overview](docs/architecture/overview.md) (3 executables + 12 layered crates, Named Pipe IPC & safety boundaries)
  - [Getting Started & Host Setup](docs/guide/getting-started.md)
  - [LegionCLI Reference](docs/guide/cli.md)
  - [Automation & Game Scheduler](docs/guide/automation.md)
  - [Troubleshooting & Diagnostics](docs/guide/troubleshooting.md)
  - [BIOS Quirks](docs/hardware/quirks.md) & [82WM Hardware Interfaces](docs/hardware/hardware_interfaces_82wm.md)
  - [Lua Plugin SDK v3](docs/plugin-sdk/README.md) & [Plugins Repository](https://github.com/wxz0/legion-rust-plugins)
  - [Desktop UI Pitfalls & Regression Notes](docs/ui/pitfalls.md)

---

## License & Acknowledgments

- Licensed under **`GPL-3.0-only`**. See [LICENSE](LICENSE) and [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
- WMI methods and `EnergyDrv` battery protocols reference [Lenovo Legion Toolkit (`ab16eb1`)](https://github.com/LenovoLegionToolkit-Team/LenovoLegionToolkit/tree/ab16eb1b7972eee998cd845a7ca0b2c5c5e67997) ([upstream license](https://github.com/LenovoLegionToolkit-Team/LenovoLegionToolkit/blob/ab16eb1b7972eee998cd845a7ca0b2c5c5e67997/LICENSE)).
