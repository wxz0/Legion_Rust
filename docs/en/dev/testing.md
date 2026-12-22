# Testing & Verification Guide

[简体中文](../../dev/testing.md) | **English**

Legion Rust is designed so that **almost all testing and integration workflows can run safely on any Windows 10/11 PC without Lenovo Legion hardware**. Every command below mirrors [.github/workflows/ci.yml](../../../.github/workflows/ci.yml).

---

## 1. Check for Windows File Locks Before Building

On Windows, Cargo fails to overwrite binaries if `LegionAgent.exe`, `LegionUI.exe`, or `LegionCLI.exe` from the workspace is currently running. Check first:

```powershell
Get-Process -Name LegionAgent, LegionUI, LegionCLI -ErrorAction SilentlyContinue | Select-Object Name, Id, Path
```

Exit any running instance from the system tray or via `LegionCLI shutdown` before rebuilding. Reuse the standard `target/debug/` and `target/release/` directories.

---

## 2. Standard Quality Gate (Required for Every PR)

```powershell
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

For faster iteration on a single crate:

```powershell
cargo test -p legion-common
cargo test -p legion-protocol
cargo test -p legion-service
cargo test -p legion-ui
cargo test -p legion-plugin
```

---

## 3. Headless Desktop UI Tests (`legion-ui`)

`crates/legion-ui` uses `i_slint_backend_testing::init_no_event_loop()` to run fast, offline UI regression tests without opening a window or touching hardware (see `crates/legion-ui/src/tests.rs`, `src/release_controls.rs`, and `src/game_scheduler_editor/`):

```powershell
cargo test -p legion-ui
```

Important UI testing conventions (see [crates/legion-ui/AGENTS.md](../../../crates/legion-ui/AGENTS.md) and [UI Pitfalls](../../ui/pitfalls.md)):
- When clicking a `ToggleRow` switch, `ElementHandle::find_by_accessible_label` matches both the label `Text` and the `ToggleSwitch`. Always filter by `el.accessible_role() == Some(AccessibleRole::Switch)`.
- Whenever fixing flicker, duplicate refetches, model replacement, or modal deadlock bugs, add an offline regression test.

---

## 4. End-to-End `--mock` Testing

Requires no Administrator privileges and touches no real hardware or Lenovo services:

```powershell
# Terminal 1: Start the mock Agent (simulate power state: ac | battery | unknown)
cargo run -p legion-agent -- --mock --mock-power ac

# Optional: Load a plugins folder or custom Quirks file
cargo run -p legion-agent -- --mock --plugins ..\Legion_Rust_plugins\plugins\examples --quirks profiles\quirks\j2cn.toml
```

```powershell
# Terminal 2: Launch the desktop UI or run CLI commands
cargo run -p legion-desktop -- --mock
cargo run -p legion-cli -- --mock status
cargo run -p legion-cli -- --mock diagnose
```

> Isolated Named Pipe tip: Set `$env:LEGION_MOCK_INSTANCE = "my-test"` in matching terminals to isolate your mock Agent/UI/CLI session on its own private Named Pipe.

### Offline Quirks & Plugin Validation

```powershell
# Validate a BIOS Quirks TOML file
cargo run -p legion-agent -- --validate-quirks profiles\quirks\j2cn.toml

# Validate a Lua v3 plugin package offline (manifest, syntax, sandbox, discovery)
cargo run -p legion-cli -- plugin-validate ..\Legion_Rust_plugins\plugins\examples\quick-controls --json
```

---

## 5. Isolated Game Scheduler Regression Script

When modifying `legion-service` game scheduling, `legion-agent` runtime, or `legion-ui` game scheduler editor sync logic, run the isolated end-to-end smoke script. It spins up a private temp directory, isolated Named Pipe (`LEGION_MOCK_INSTANCE`), and a mock game process without affecting real configs:

```powershell
# Build Agent and CLI first (the script invokes target/debug/LegionAgent.exe and LegionCLI.exe)
cargo build -p legion-agent -p legion-cli

# Core scheduler regression
.\apps\legion-agent\tests\mock_scheduler.ps1

# Include desktop editor discovery, draft saving, and revision conflict tests:
.\apps\legion-agent\tests\mock_scheduler.ps1 -DesktopEditor
```

---

## 6. Cross-Repo Official Plugin Scanner Fixture Tests

[ci.yml](../../../.github/workflows/ci.yml) checks out [wxz0/legion-rust-plugins](https://github.com/wxz0/legion-rust-plugins) and runs the official `game-library-scanner` fixture against the host discovery runtime:

```powershell
# Clone the plugins repo alongside Legion_Rust (skip if already cloned)
git clone https://github.com/wxz0/legion-rust-plugins.git ..\Legion_Rust_plugins

# Run host discovery integration tests
$env:LEGION_SCANNER_FIXTURE_DIR = (Resolve-Path ..\Legion_Rust_plugins\plugins\official\game-library-scanner).Path
cargo test --locked -p legion-plugin discovery::tests -- --ignored
```

---

## 7. Offline Release Mirror Sync Script Tests

When editing `scripts/sync-published-release.ps1` or Gitee/R2 mirroring logic, run the offline PowerShell test suite (no network or credentials required):

```powershell
pwsh -NoProfile -File scripts/test-release-mirrors.ps1
```

---

## 8. Real Hardware Probing & Safety Notes

- **Read-only probing (safe default)**:
  ```powershell
  cargo run -p legion-agent -- --probe
  # Test how a custom Quirks file matches your machine:
  cargo run -p legion-agent -- --probe --quirks path\to\quirks.toml
  ```
- **Real hardware write testing**: Only perform on your own Legion hardware when you understand the exact impact. Never commit local `diagnose*.json`, logs, or scratch patches.
