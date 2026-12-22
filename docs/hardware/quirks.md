# BIOS 兼容规则

兼容规则用于已确认的固件差异。Agent 内置 [J2CN 规则](../../profiles/quirks/j2cn.toml)，命中后从安静切换为性能时先进入均衡模式，并重新验证供电和控制冲突。该行为来自联想设备的社区兼容记录。 [Lenovo Legion Toolkit 兼容资料](https://github.com/LenovoLegionToolkit-Team/LenovoLegionToolkit/blob/ab16eb1b7972eee998cd845a7ca0b2c5c5e67997/LenovoLegionToolkit.Lib/Utils/Compatibility.cs)

用 `--validate-quirks FILE` 检查附加规则文件，再用 `--probe --quirks FILE` 查看本机命中的 ID。正常运行时用 `--quirks FILE` 加载。

```toml
[[quirk]]
id = "example-old-firmware"
model_prefix = "16IRX8"
bios_prefix = "KWCN"
bios_version_lt = 36
disable_features = ["custom_fan_curve"]
reason = "将此说明替换为已确认的固件现象和适用版本"
```

`model_prefix` 可以匹配机器类型或产品名称中的型号。BIOS 前缀必须一致，数字版本按数值比较。当前允许在 `disable_features` 中禁用的能力包括：
- **性能与超频**：`performance_mode`、`custom_power`、`custom_fan_curve`、`cpu_overclock`、`gpu_overclock`
- **电池与电源**：`battery_conservation`、`battery_night_charge`、`always_on_usb`、`flip_to_start`、`instant_boot`
- **显卡与显示**：`graphics_mode`、`restart_discrete_gpu`、`display_refresh`、`hdr`、`overdrive`、`screen_brightness`
- **键盘与外设**：`keyboard_rgb`、`keyboard_white`、`logo_light`、`fn_lock`、`win_key_lock`、`touchpad_lock`（白光与 RGB 可独立禁用）

`reapply_custom_mode_on_resume = true` 要求同时指定型号和 BIOS 版本上界。现场重放只使用 Agent 在本次运行中成功写入并回读的自定义功耗设置，每次仍检查供电、冲突和固件范围。

提交社区规则时请附上机器类型、BIOS 版本、驱动健康和复现步骤（可用 `LegionCLI diagnose` 或 `LegionAgent --probe` 生成脱敏 JSON）。完整提交流程见 [新机型硬件探测与适配贡献指南](contributing-hardware.md)。
