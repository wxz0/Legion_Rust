# Contributing Guide

[简体中文](../../CONTRIBUTING.md) | **English**

Thank you for your interest in contributing to **Legion Rust**! Whether you are a Rust / Slint developer, a Lenovo Legion owner helping verify hardware compatibility, or a Lua plugin author, there are clear and safe ways to get involved.

> If you use AI coding agents while contributing, please also follow [AGENTS.md](../../AGENTS.md) and the desktop UI guidelines in [crates/legion-ui/AGENTS.md](../../crates/legion-ui/AGENTS.md).

---

## 1. Ways to Contribute

| Area | Legion Hardware Required? | Where to Start |
| --- | --- | --- |
| **Desktop UI, CLI, Automation, Mock Tests, Docs** | **No** (`--mock` mode works on any Windows PC) | Follow the Local Development setup below |
| **New Model Support & BIOS Quirks** | Yes (read-only probing is safe) | Follow [Contributing Hardware Support & BIOS Quirks](hardware/contributing-hardware.md) and [BIOS Quirks](../hardware/quirks.md) to submit a Hardware Support issue or PR |
| **Hardware Backends (WMI / EnergyDrv / HID / NVAPI)** | Recommended (or sanitized probe logs) | Review [Architecture Overview](../architecture/overview.md) and [82WM Interface Reference](../hardware/hardware_interfaces_82wm.md) |
| **Lua Plugins (Events / UI / Game Discovery)** | No (validated in `--mock` mode) | Submit PRs to [wxz0/legion-rust-plugins](https://github.com/wxz0/legion-rust-plugins) (see [Lua Plugin SDK v3](../plugin-sdk/README.md)) |

---

## 2. Prerequisites

Legion Rust targets **Windows 10 / 11 (x86_64)**. To build locally, install:

1. **Rust Toolchain**: Stable Rust supporting **Edition 2024** and **Cargo Resolver v3** (**Rust 1.85+**), with `rustfmt` and `clippy`:
   ```powershell
   rustup toolchain install stable --component rustfmt,clippy
   ```
2. **MSVC Build Tools**: Visual Studio Build Tools (**Desktop development with C++** + Windows 10/11 SDK) required to link `windows-sys`, `hidapi`, and Slint.
3. **Optional (for local installer packaging & release verification only)**:
   - [Inno Setup 6](https://jrsoftware.org/isinfo.php) (`ISCC.exe`)
   - OpenSSL (for Ed25519 signature verification workflows)

---

## 3. Clone & Run Safely (Mock-First)

```powershell
git clone https://github.com/wxz0/Legion_Rust.git
cd Legion_Rust
```

### 3.1 Develop in `--mock` Mode (Recommended Default)

Mock mode keeps all simulated device state in the Agent's process memory and **never touches real hardware, drivers, or Lenovo services**. Run in two separate PowerShell terminals:

```powershell
# Terminal 1: Start the mock background Agent (optional: --mock-power ac|battery|unknown)
cargo run -p legion-agent -- --mock
```

```powershell
# Terminal 2: Launch the desktop UI or execute CLI commands
cargo run -p legion-desktop -- --mock
cargo run -p legion-cli -- --mock status
cargo run -p legion-cli -- --mock set-mode quiet
```

### 3.2 Real Hardware Probing & Windows File Locks

- **Read-only probing** (safe, writes nothing):
  ```powershell
  cargo run -p legion-agent -- --probe
  ```
- **Real hardware testing**: Only run on your own machine when you understand the implications—start `LegionAgent` **as Administrator** and `LegionUI` / `LegionCLI` **as a standard user** in the same logon session.
- **Avoid Windows `.exe` file locks**: Before running `cargo build` or `cargo run`, verify that no existing `LegionAgent.exe`, `LegionUI.exe`, or `LegionCLI.exe` process (such as the tray agent) is locking the binaries:
  ```powershell
  Get-Process -Name LegionAgent, LegionUI, LegionCLI -ErrorAction SilentlyContinue | Select-Object Name, Id, Path
  ```

---

## 4. Codebase Map

See [docs/architecture/overview.md](../architecture/overview.md) for the full diagram and details:

- **`apps/` (3 executables)**
  - `legion-agent` → `LegionAgent.exe` (elevated background service, Named Pipe server, tray, OSD, game scheduler, plugin host)
  - `legion-desktop` → `LegionUI.exe` (thin Slint desktop UI entry point with single-instance mutex)
  - `legion-cli` → `LegionCLI.exe` (CLI client, sanitized diagnostics export, offline plugin validation)
- **`crates/` (12 layered library crates)**
  - `legion-common` (domain models & validators) → `legion-protocol` (versioned IPC protocol) → `legion-ipc` (Named Pipe + explicit DACL)
  - `legion-hal` (WMI / EnergyDrv / HID / Win32 / NVAPI / `MockHardware`) → `legion-device` (dynamic capability probing & BIOS Quirks)
  - `legion-service` (orchestration, manual-priority arbitration, automation & game scheduler)
  - `legion-app` (client IPC wrapper & diagnostics) → `legion-ui` (Slint software-rendered desktop UI)
  - `legion-plugin` / `legion-plugin-sdk` (restricted Lua 5.4 sandbox & contracts)
  - `legion-trust` / `legion-update` (Ed25519 signature verification & multi-source update checks)

Adding a cross-cutting hardware feature typically follows:
**`legion-common` → `legion-hal` (including `MockHardware`) → `legion-device` → `legion-protocol` → `legion-service` → `legion-app` → `legion-cli` / `legion-ui`**, paired with unit tests. See [Adding a Hardware Control Feature](dev/adding-a-feature.md) for the step-by-step checklist.

---

## 5. Architectural & Safety Invariants

Pull requests are reviewed against these core invariants:

1. **Zero Custom Kernel Drivers**: Use only native Windows APIs, signed OEM drivers (Lenovo WMI, `\\.\EnergyDrv`), standard USB HID, and official NVIDIA APIs.
2. **On-Demand dGPU Polling**:
   - Only the Dashboard and GPU & Display pages may request NVIDIA dGPU telemetry;
   - Never load NVAPI when the dGPU is sleeping or its power state is unknown;
   - Release dGPU subscriptions on page switch, minimize, or window close; Battery and Plugins pages must never trigger dGPU polling.
3. **Hardware Write Safety**: Manual controls take priority over automation and plugins. Every hardware write must validate driver health, AC power preconditions, conflicting Lenovo services, and firmware min/max/step ranges, and be testable under `--mock`.
4. **Desktop UI Stability**: When editing `crates/legion-ui`, read [crates/legion-ui/AGENTS.md](../../crates/legion-ui/AGENTS.md) and [docs/ui/pitfalls.md](../ui/pitfalls.md) (update `VecModel` in place instead of replacing models; never call synchronous Win32 `MessageBoxW` inside Slint click callbacks).
5. **Dependencies & Licensing**:
   - `slint` and `slint-build` are pinned to `=1.19.1` in root `Cargo.toml`; do not upgrade them without prior maintainer discussion.
   - The workspace is **`GPL-3.0-only`**. Ensure any added dependencies are license-compatible and update [THIRD-PARTY-NOTICES.md](../../THIRD-PARTY-NOTICES.md) (`.\scripts\collect-notices.ps1` can help verify).
6. **Standard Target Directories**: Reuse `target/debug/` and `target/release/` rather than introducing custom per-task target directories in scripts or configs.

---

## 6. Local Verification Before Opening a PR

Run the same checks executed in [.github/workflows/ci.yml](../../.github/workflows/ci.yml) (see [Testing & Verification Guide](dev/testing.md) for headless UI tests, mock sessions, and fixture setup):

```powershell
# 1. Formatting, linting, and workspace tests
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

Run additional targeted regressions when applicable:

```powershell
# When modifying game auto-scheduling or desktop editor sync logic:
.\apps\legion-agent\tests\mock_scheduler.ps1 -DesktopEditor

# When modifying release mirror sync scripts:
pwsh -NoProfile -File scripts/test-release-mirrors.ps1

# When modifying plugin discovery runtime (requires cloning wxz0/legion-rust-plugins):
$env:LEGION_SCANNER_FIXTURE_DIR = "..\Legion_Rust_plugins\plugins\official\game-library-scanner"
cargo test --locked -p legion-plugin discovery::tests -- --ignored
```

---

## 7. Pull Request Workflow

1. Fork the repository and branch from `main` using a descriptive name (e.g. `feat/add-xxx`, `fix/gpu-polling`, `docs/update-quirks`).
2. Keep each PR focused on a single concern with clear commit messages (Conventional Commits such as `fix(ui): ...`, `feat(hal): ...`, `docs: ...` are encouraged).
3. Complete the [Pull Request Template](../../.github/PULL_REQUEST_TEMPLATE.md), noting motivation, verification method (mock vs. real model & BIOS), and documentation updates.
4. Never commit sensitive files or raw diagnostics (`diagnose*.json`, `*.pem`, `*.key` are ignored in `.gitignore`).

---

## 8. Code of Conduct & Security

- Participation in issues, PRs, and discussions is governed by the [Code of Conduct](CODE_OF_CONDUCT.md).
- To report a security vulnerability (privilege escalation, IPC bypass, Lua sandbox escape, signature bypass), **do not open a public issue**—follow our [Security Policy](SECURITY.md).
