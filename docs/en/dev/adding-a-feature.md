# Adding a Hardware Control Feature (Vertical-Slice Guide)

[简体中文](../../dev/adding-a-feature.md) | **English**

Legion Rust uses a strictly layered Rust workspace (3 executables + 12 library crates). This guide walks through adding a typical hardware toggle or control (such as a peripheral lock, power policy, or display option) from the lowest HAL layer up to the desktop UI and CLI—so you know exactly which files to touch and which invariants to preserve.

> Before diving in, skim the [Architecture Overview](../../architecture/overview.md) and [Contributing Guide](../CONTRIBUTING.md).

---

## 1. End-to-End Data Flow

```mermaid
flowchart LR
    COMMON["1. legion-common<br/>Models / Actions / Validators"] --> HAL["2. legion-hal<br/>Hardware trait / Backends / MockHardware"]
    HAL --> DEVICE["3. legion-device<br/>Dynamic Probing / Quirks"]
    DEVICE --> PROTO["4. legion-protocol<br/>Call / Outcome / Capability Filtering"]
    PROTO --> SERVICE["5. legion-service<br/>Arbitration / Safety Gates / Snapshot"]
    SERVICE --> APP["6. legion-app<br/>Client API / Diagnostics"]
    APP --> CLI["7a. legion-cli<br/>Subcommands"]
    APP --> UI["7b. legion-ui<br/>Slint model & page / bindings"]
```

---

## 2. Layer-by-Layer Checklist (Recommended Order)

### Step 1: `crates/legion-common` (Domain Models & Shared Validators)
- **Key file**: `crates/legion-common/src/lib.rs`
- **What to do**:
  1. Add read-only state fields to `Snapshot` or `AdvancedState` (prefer `Option<T>` so unsupported hardware cleanly reports `None` and the UI hides/disables the control);
  2. Add the corresponding variant to `AdvancedAction` (and update classification helpers such as `is_peripheral_lock()`, `is_display_extension()`, or `is_power_setting()` when applicable);
  3. Put pure range/step/format validators here so the service, CLI, and plugin host share identical validation logic.
- **Invariant**: Keep `legion-common` free of Windows APIs and async runtimes.

### Step 2: `crates/legion-hal` (Hardware Backends + `MockHardware`)
- **Key files**: `crates/legion-hal/src/lib.rs`, `crates/legion-hal/src/backends/`
- **What to do**:
  1. **Start with `MockHardware`**: Add in-memory defaults to `MockHardware` and handle the new action in `Hardware::apply_advanced`. This lets you exercise IPC, CLI, and UI end-to-end under `--mock` even before touching real hardware;
  2. **Implement the real backend**: Add read/write calls under `crates/legion-hal/src/backends/` (WMI / `EnergyDrv` / HID / Win32 / NVAPI) and read back hardware state after writes whenever possible;
  3. **Zero custom kernel drivers**: Use only signed Lenovo WMI / `EnergyDrv`, standard HID, official NVIDIA APIs, or native Windows APIs.
- **Red line**: Never load NVAPI unconditionally during startup or routine `refresh()`; respect on-demand dGPU polling subscriptions.

### Step 3: `crates/legion-device` (Dynamic Probing & BIOS Quirks)
- **Key files**: `crates/legion-device/src/hardware.rs`, `detection.rs`, `quirks.rs`, `features/`
- **What to do**:
  1. Wire dynamic capability detection in `WindowsHardware` (degrade gracefully to `None` if unsupported without failing other features);
  2. For multi-generation Lenovo interfaces (e.g., V1 vs. V2 WMI), place fallback strategies under `features/`;
  3. If faulty BIOS firmware may require disabling the feature, update the `disable_features` allowlist in `quirks.rs` and document it in [BIOS Quirks](../../hardware/quirks.md).

### Step 4: `crates/legion-protocol` (Versioned IPC & Client Adaptation)
- **Key file**: `crates/legion-protocol/src/lib.rs`
- **What to do**:
  1. If reusing `Call::ApplyAdvanced(AdvancedAction)`, verify serialization and capability filtering in `adapt_state` / `supports_rule_with_overclock`;
  2. If a dedicated request/response is needed, extend `Call` / `Outcome` within existing frame size limits;
  3. Add unit tests for serialization and legacy client adaptation.

### Step 5: `crates/legion-service` (Orchestration & Write Safety Gates)
- **Key files**: `crates/legion-service/src/lib.rs`, `arbitration.rs`, `automation.rs`
- **What to do**:
  1. Route the command in `LegionService<H>` through all required safety checks:
     - **Driver health & runtime capability**;
     - **Power preconditions** (e.g., AC required for custom power limits / OC / specific power settings);
     - **Conflicting Lenovo services** (block writes when Vantage / Legion Zone / Legion Space are actively contending);
     - **Manual priority** (track `ControlOrigin` via `Arbiter`).
  2. Broadcast the updated `Snapshot` through `watch::Sender<Snapshot>` so UI and CLI subscribers refresh immediately;
  3. Optionally expose the action in `automation.rs` or `game_scheduler/` if useful for automation rules.

### Step 6: `crates/legion-app` (Client Wrapper & Sanitized Diagnostics)
- **Key files**: `crates/legion-app/src/lib.rs`, `crates/legion-app/src/diagnose.rs`
- **What to do**:
  1. Expose an async helper on `Client` shared by both `LegionUI` and `LegionCLI`;
  2. Include capability/readout summaries in `diagnose.rs` when helpful for troubleshooting (**never leak usernames, serial numbers, or personal file paths**).

### Step 7: Expose in Clients (CLI & Desktop UI)

#### 7a. `apps/legion-cli`
- **Key file**: `apps/legion-cli/src/main.rs`
- Add the subcommand and argument parsing, keep structured JSON output, and update [LegionCLI Reference](../../guide/cli.md).

#### 7b. `crates/legion-ui`
- **Key files**: `crates/legion-ui/ui/model.slint`, `ui/pages/*.slint`, `src/bindings.rs`, `src/window.rs`, `src/tests.rs`
- **Must read first**: [crates/legion-ui/AGENTS.md](../../../crates/legion-ui/AGENTS.md) and [Desktop UI Pitfalls](../../ui/pitfalls.md).
- **Key rules**:
  1. Add properties and callbacks to the `Device` global in `model.slint`; render controls only when supported;
  2. Map `Snapshot` to `Device` in `bindings.rs`—for list models, **always diff in place with `sync_model`** instead of replacing `VecModel` instances;
  3. Prefer inline Slint confirmations; never call synchronous Win32 `MessageBoxW` directly inside Slint click callbacks;
  4. If adding a page route, verify `window::page_demand` in `window.rs`: **only `Page::Dashboard` and `Page::Gpu` may request dGPU polling**;
  5. Add headless UI regression tests in `crates/legion-ui/src/tests.rs` using `i_slint_backend_testing::init_no_event_loop()`.

---

## 3. Pre-PR Verification

Follow the [Testing & Verification Guide](testing.md):

1. `cargo fmt --all -- --check`
2. `cargo clippy --locked --workspace --all-targets -- -D warnings`
3. `cargo test --locked --workspace`
4. Manually verify end-to-end with `legion-agent --mock` + `legion-desktop --mock` / `legion-cli --mock`;
5. Update relevant docs (CLI, Quirks, automation, or plugin SDK) when behavior changes.
