# 已验证机型与兼容性说明

**简体中文** | [English](../en/guide/supported-devices.md)

Legion Rust 采用**「动态能力探测优先 + TOML Quirks 兜底」**的兼容策略，不依赖硬编码机型白名单。只要你的联想拯救者笔记本安装了官方基础驱动，程序在启动时会自动识别固件公开的能力并按实机支持情况显示对应控件。

---

## 1. 通用兼容前提

在任意联想拯救者（Legion / R7000 / R9000 / Y7000 / Y9000 / Pro / Slim / LOQ 等）Windows 10/11 设备上使用前，建议先运行只读探测确认底层通道健康：

```powershell
LegionAgent --probe
```

核心依赖通道（全部为官方或 Windows 原生组件，**零自研内核驱动**）：
1. **Lenovo ACPI WMI**（`root\WMI`）：性能模式、自定义功耗墙/温度墙、风扇曲线、显卡模式、CPU 超频等；
2. **Lenovo 电源管理驱动**（`\\.\EnergyDrv` / `ACPIVPC`）：电池养护/快充、扩展电池信息、白光键盘背光、部分电源策略；
3. **NVIDIA 官方驱动**（可选，独显机型）：NVML / NVAPI 按需遥测与 GPU 频率偏移超频；
4. **Windows 原生接口**：内屏刷新率、亮度、HDR、Overdrive、标准 USB HID（四区 RGB / Spectrum 背光）。

> 提示：如果本机同时运行了 **Lenovo Vantage**、**Legion Zone** 或 **Legion Space**，它们会与 Legion Rust 抢占硬件控制权。请先在「设置与诊断 → 联想冲突组件 / 联想开机自启」中无损暂停后再测试写入功能。

---

## 2. 已实机验证机型列表

以下记录已由维护者或社区完成实机核验的机型。**未出现在表中的拯救者机型同样可以直接通过动态探测使用**，欢迎提交你的实机探测结果来扩充本表！

| 机型名称 | Machine Type | 已验证 BIOS | 平台配置 | 验证状态 | 备注 / 接口档案 |
| --- | --- | --- | --- | --- | --- |
| **Legion R9000P ARX8**（Legion Pro 5 Gen 8 AMD） | `82WM` | `LPCN65WW` | AMD Ryzen 9 7945HX + RTX 4060 Laptop | 核心开发与全功能基线验证 | 性能模式、V2 功耗墙/温度墙、风扇曲线、GPU OC、白光背光、显示/HDR/OSD、电池/外设锁全通；CPU PBO 按固件策略只读展示。详见 [82WM 实机接口清单](../hardware/hardware_interfaces_82wm.md) |

### 内置 BIOS 兼容规则（Quirks）

| 规则 ID | 适用 BIOS 前缀 | 行为说明 | 来源 |
| --- | --- | --- | --- |
| `j2cn-quiet-to-performance` | `J2CN` | 从安静模式直切性能模式时先经均衡模式过渡，避免部分固件拒绝切换 | [profiles/quirks/j2cn.toml](../../profiles/quirks/j2cn.toml) |

---

## 3. 常见按机型/固件差异说明

不同代际联想拯救者的 BIOS / EC 固件暴露的接口存在差异，下列现象属于正常的安全降级或固件限制：

- **CPU / GPU 超频**：GPU 超频依赖机型固件范围与 NVIDIA 驱动支持；CPU 超频（如 AMD PBO）的写入权限由 BIOS/固件决定，固件未开放写入时界面会只读展示参数范围与官方预设。
- **自定义功耗墙与风扇曲线**：仅在固件暴露 V1/V2 能力表且处于自定义模式、接通交流电源时允许写入，每次写入均实时校验固件上下限与步长。
- **键盘背光类型**：仅展示本机实际探测到的背光类型（白光 2 档 / 四区 RGB / Spectrum），不显示硬件不支持的灯效控件。
- **显卡模式切换**：独显直连与混合模式切换需要重启 Windows 生效；`gpu-restart` 仅在混合模式、独显已上电且未接外接显示器时放行。
- **固件已知缺陷屏蔽**：若某版 BIOS 在特定功能上存在固件异常，可通过 [BIOS 兼容规则（Quirks）](../hardware/quirks.md) 精准屏蔽或变通处理，而无需影响其他正常机型。

---

## 4. 帮助扩充兼容列表

拥有其他型号拯救者？只需 1 分钟运行只读命令 `LegionAgent --probe` 或 `LegionCLI diagnose` 并提交反馈，即可帮助我们补充本表或优化适配！完整步骤请见 [新机型硬件探测与适配贡献指南](../hardware/contributing-hardware.md)。
