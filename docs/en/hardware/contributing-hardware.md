# Contributing Hardware Support & BIOS Quirks

[简体中文](../../hardware/contributing-hardware.md) | **English**

Even if you do not write Rust, sharing **read-only probe diagnostics** from your Lenovo Legion laptop is one of the highest-impact ways to help improve model compatibility. This guide walks through safe data collection, filing a hardware report, and validating BIOS Quirks.

---

## 1. Step 1: Collect Read-Only Diagnostics Safely

Both commands below are **strictly read-only** and never write to BIOS, EC, or GPU hardware:

- **Option A (while `LegionAgent` is running — recommended)**:
  - Open **Settings & Diagnostics** in `LegionUI` and export diagnostics; or
  - Run from PowerShell:
    ```powershell
    LegionCLI diagnose > diagnose.json
    ```
- **Option B (offline probe without starting the background Agent)**:
  ```powershell
  # Running as Administrator allows probing elevated Lenovo WMI capability tables too
  LegionAgent --probe > probe.json
  ```

> Note: `diagnose*.json` is ignored by `.gitignore`, so exporting inside a local clone will not accidentally pollute git commits.

---

## 2. Step 2: Pre-Submission Check

Before pasting probe output onto GitHub:

1. **Sanity-check privacy**: `diagnose` and `--probe` emit sanitized data by default, but still skim the JSON to confirm no personal usernames, serial numbers, or private paths appear.
2. **Note system state**: Mention whether AC power was connected and whether Lenovo Vantage / Legion Zone / Legion Space services were paused.
3. **List what works vs. what fails**:
   - Working controls (e.g., thermal modes, battery conservation, refresh rate, keyboard backlight, OSD);
   - Missing, grayed-out, or erroring controls (include exact error messages).

---

## 3. Step 3: Open a Hardware Support Issue

Open a new issue using the **[Hardware Support & BIOS Quirks](https://github.com/wxz0/Legion_Rust/issues/new?template=hardware_support.yml)** form with:
- Laptop model & Machine Type (e.g., `Legion Y9000P IRX9 / 83DF`);
- BIOS version (e.g., `N0CN24WW`);
- Observed behavior and the full sanitized JSON output.

Maintainers will use your report to:
- Add verified models to [Supported Devices & Compatibility](../guide/supported-devices.md);
- Author targeted BIOS Quirks for confirmed firmware bugs;
- Implement fallback probing in `legion-hal` / `legion-device` for newer WMI / HID / `EnergyDrv` revisions.

---

## 4. Step 4 (Advanced): Author & Validate a BIOS Quirk

If you confirmed a firmware bug on a specific BIOS version range (for example, an older BIOS rejecting custom fan tables), you can draft and validate a TOML quirk locally:

1. Review [BIOS Quirks](../../hardware/quirks.md) for all supported fields and the `disable_features` allowlist.
2. Create a local rule file (e.g., `my-quirk.toml`):
   ```toml
   [[quirk]]
   id = "example-bios-disable-fan"
   model_prefix = "83DF"
   bios_prefix = "N0CN"
   bios_version_lt = 25
   disable_features = ["custom_fan_curve"]
   reason = "N0CN24WW and earlier firmware ignore 10-point fan table writes"
   ```
3. Validate syntax and test matching in read-only mode:
   ```powershell
   # 1. Validate TOML schema and feature names
   LegionAgent --validate-quirks my-quirk.toml

   # 2. Check whether your machine matches the quirk ID (read-only)
   LegionAgent --probe --quirks my-quirk.toml

   # 3. Optionally test live behavior with the quirk loaded
   LegionAgent --quirks my-quirk.toml
   ```
4. Submit a PR or paste the validated TOML in a Hardware Support issue so maintainers can bundle it and add unit tests.

---

## 5. Step 5 (Developers): Contributing Interface Docs & HAL Fallbacks

If you are comfortable inspecting Windows WMI / `EnergyDrv` / HID protocols and writing Rust:
- Use [82WM Hardware Interface Reference](../../hardware/hardware_interfaces_82wm.md) as a template for documenting newly probed WMI classes, capability IDs, and privilege requirements;
- Follow [Adding a Hardware Control Feature](../dev/adding-a-feature.md) and keep model-specific differences isolated inside `legion-hal` and `legion-device` (never hardcode model checks in UI or service layers);
- Ensure `--mock` mode and `cargo test --locked --workspace` pass cleanly.
