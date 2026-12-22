# Supported Devices & Compatibility

[简体中文](../../guide/supported-devices.md) | **English**

Legion Rust follows a **dynamic capability probing first + TOML BIOS Quirks fallback** strategy rather than maintaining a rigid allowlist. On any Lenovo Legion laptop with standard official drivers installed, Legion Rust automatically discovers supported firmware features at startup and hides unsupported controls.

---

## 1. General Requirements

Before testing on any Lenovo Legion model (Legion 5 / Pro / Slim / 7 / 9 / R7000 / R9000 / Y7000 / Y9000 / LOQ, etc.) running Windows 10/11, run the read-only probe to verify underlying driver health:

```powershell
LegionAgent --probe
```

Core underlying channels (all official OEM or native Windows interfaces—**zero custom kernel drivers**):
1. **Lenovo ACPI WMI** (`root\WMI`): thermal modes, custom power/temp limits, fan curves, graphics mode, CPU overclocking;
2. **Lenovo Signed Power Driver** (`\\.\EnergyDrv` / `ACPIVPC`): battery conservation & rapid charge, extended battery telemetry, white keyboard backlight, power policies;
3. **Official NVIDIA Driver** (dGPU models): on-demand NVML / NVAPI telemetry and GPU clock offset overclocking;
4. **Native Windows APIs**: internal panel refresh rate, brightness, HDR, Overdrive, and standard USB HID (4-zone RGB / Spectrum keyboards).

> Tip: If **Lenovo Vantage**, **Legion Zone**, or **Legion Space** is running simultaneously, it can contend for hardware control. Pause conflicting components cleanly under **Settings & Diagnostics → Conflicting Lenovo Components / Lenovo Autostart** before testing hardware writes.

---

## 2. Verified Models

The table below lists models verified on real hardware by maintainers or contributors. **Models not listed here should still work via dynamic probing**—please submit your sanitized probe output to help grow this matrix!

| Model | Machine Type | Verified BIOS | Platform | Status | Notes / Interface Reference |
| --- | --- | --- | --- | --- | --- |
| **Legion R9000P ARX8** (Legion Pro 5 Gen 8 AMD) | `82WM` | `LPCN65WW` | AMD Ryzen 9 7945HX + RTX 4060 Laptop | Primary development & full baseline | Thermal modes, V2 power/temp limits, fan curves, GPU OC, white backlight, display/HDR/OSD, battery & peripheral locks verified; AMD PBO displayed read-only per firmware policy. See [82WM Interface Reference](../../hardware/hardware_interfaces_82wm.md) |

### Bundled BIOS Quirks

| Quirk ID | BIOS Prefix | Behavior | Source |
| --- | --- | --- | --- |
| `j2cn-quiet-to-performance` | `J2CN` | Transitions Quiet → Balanced → Performance so firmware does not reject direct transitions | [profiles/quirks/j2cn.toml](../../../profiles/quirks/j2cn.toml) |

---

## 3. Expected Per-Model / Firmware Differences

Firmware capabilities vary across Legion generations; the following behaviors are expected safety boundaries:

- **CPU / GPU Overclocking**: GPU OC depends on firmware limits and NVIDIA driver support. CPU OC (e.g., AMD PBO) write access depends on BIOS/firmware unlock status; when locked, parameters and factory defaults remain inspectable read-only.
- **Custom Power Limits & Fan Curves**: Writable only when firmware exposes V1/V2 capability tables, Custom mode is active, and AC power is connected; every write re-validates live firmware min/max/step limits.
- **Keyboard Backlight**: Only the detected hardware backlight type is displayed (2-level white / 4-zone RGB / Spectrum).
- **Graphics Mode Switching**: Switching between Hybrid and Discrete modes requires a Windows reboot; `gpu-restart` is only permitted in Hybrid mode when the dGPU is powered on and no external display is attached.
- **Firmware Bug Workarounds**: Confirmed firmware issues on specific BIOS versions can be isolated cleanly via [BIOS Quirks](../../hardware/quirks.md) without affecting other models.

---

## 4. Help Expand This Matrix

Own another Lenovo Legion laptop? Running read-only `LegionAgent --probe` or `LegionCLI diagnose` takes under a minute and directly helps improve device support! Follow [Contributing Hardware Support & BIOS Quirks](../hardware/contributing-hardware.md).
