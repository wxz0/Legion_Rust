# 本机硬件可用接口清单（Legion R9000P ARX8 / 82WM）

> 文档定位：结合 [Lenovo Legion Toolkit（LLT）](https://github.com/LenovoLegionToolkit-Team/LenovoLegionToolkit) 的硬件协议定义、[软件架构概览](../architecture/overview.md) 以及本机实测探测结果，汇总 82WM 机型所有可用的底层硬件接口、精确常量、结构体布局、权限要求与已知硬件踩坑点，供 `legion-hal` / `legion-device` / `legion-service` 开发时直接查阅，避免重复逆向与试错。  
> 探测时间：2026-12-15  
> 参考上游：LLT `master`（及 `README.md` 固定基线 `ab16eb1`）

---

## 1. 本机硬件画像与驱动状态

### 1.1 系统身份（`MachineInformation`）

| 字段 | 实机值 | 采集接口 |
|---|---|---|
| Manufacturer / Vendor | `LENOVO` | `Win32_ComputerSystem` / `Win32_ComputerSystemProduct` |
| Machine Type（Model） | `82WM` | `Win32_ComputerSystem.Model` |
| SystemFamily / Product | `Legion R9000P ARX8` | `Win32_ComputerSystem.SystemFamily` |
| SKU | `LENOVO_MT_82WM_BU_idea_FM_Legion R9000P ARX8` | `Win32_ComputerSystem.SystemSKUNumber` |
| 主板（BaseBoard） | `LNVNB161216` | `HKLM\HARDWARE\DESCRIPTION\System\BIOS\BaseBoardProduct` |
| BIOS 版本 | `LPCN65WW`（`prefix="LPCN"`, `version=65`, `1.65`, 发布 `2026-03-25`） | `Win32_BIOS.SMBIOSBIOSVersion` / 注册表 `BIOSVersion` |
| EC 版本 | `1.61` | `Win32_BIOS.EmbeddedControllerMajor/MinorVersion` |
| LLT 机型画像分类 | `LegionSeries::Legion_Pro_5`、`Gen = 8`、`IsAmdDevice = true`、`IsChineseModel = true` | LLT `Compatibility.cs`（`MachineTypeMap["82WM"]`） |
| CPU | `AMD Ryzen 9 7945HX with Radeon Graphics`（16C / 32T，Base 2501 MHz） | `Win32_Processor` |
| 独显（dGPU） | `NVIDIA GeForce RTX 4060 Laptop GPU`（`PCI\VEN_10DE&DEV_28E0&SUBSYS_3C5117AA`，VBIOS `95.07.18.00.e0`，驱动 `621.24`） | `Win32_VideoController` / `nvidia-smi` / NVAPI |
| 核显（iGPU） | 当前为 **独显直连（Discrete / G-Sync On）**，iGPU 未枚举 | 切换混合模式后枚举 AMD Radeon 610M |
| 内屏面板 | `CSO161B`（eDP `0x0B`，`2560×1600`，当前 `240 Hz`，8 bpc，支持 HDR） | CCD `DisplayConfig` / `WmiMonitorBrightness` |
| 电池 | `ACPI\PNP0C0A\1`（设计 `80000 mWh`，满充 `71540 mWh`，循环 `64`，温度 `23.8 °C`） | Windows Battery IOCTL + `EnergyDrv 0x83102138` |
| 内置键盘控制器 | `ITE Device(8910)`（`VID=0x048D`, `PID=0xC103`, 白光 2 档） | HID + `EnergyDrv 0x83102144` |
| 触控板 | Synaptics I2C Precision Touchpad（`VID=0x06CB`, `PID=0xCEFE`, `SYNA2BA6`） | HID + 注册表 `PrecisionTouchPad` |
| 系统睡眠模式 | 仅支持 **S3 待机**（固件不支持 S0 低电量现代待机） | `powercfg /a` |

### 1.2 驱动健康与权限矩阵

| 底层通道 / 设备 | 驱动 / 提供程序 | 实机状态 | 普通权限 | 管理员权限 |
|---|---|---|---|---|
| `\\.\EnergyDrv` | `ACPIVPC`（Lenovo Virtual Power Controller Driver，Running） | **Ready** | **可直接 R/W 打开并调用 IOCTL** | **Ready** |
| `\\.\IBMPmDrv` | ThinkPad/ThinkBook 电源驱动 | **Unavailable** (`Win32Error=2`) | 不存在 | 不存在 |
| `root\WMI`（`LENOVO_CAPABILITY_DATA_01`、`LENOVO_FAN_TABLE_DATA`） | ACPI WMI (`ACPI\PNP0C14\GMZN_*`) | **Ready** | **可直接只读查询** | **Ready** |
| `root\WMI`（`LENOVO_GAMEZONE_DATA`、`LENOVO_OTHER_METHOD`、`LENOVO_CAPABILITY_DATA_00`、`LENOVO_DISCRETE_DATA`、`LENOVO_FAN_METHOD`、`LENOVO_LIGHTING_*`、`LENOVO_UTILITY_DATA` 等） | ACPI WMI | **Ready**（已在管理员 `LegionAgent` 验证） | `AccessDenied`（拒绝访问） | **Ready** |
| `root\WMI`（`WmiMonitorBrightness*`） | Windows Monitor WMI | **Ready** | **可读可写** | **Ready** |
| USB HID（`hidapi` / `SetupDi`） | Windows HID | **Ready** | **可枚举与读写** | **Ready** |
| NVAPI（`C:\Windows\System32\nvapi64.dll`） | NVIDIA 驱动 | **Ready** | **可读** | **Ready** |
| Windows Display / CCD / Battery IOCTL | Win32 GDI / User32 / Battery Class | **Ready** | **可读可写** | **Ready** |
| UEFI 变量（`Get/SetFirmwareEnvironmentVariableW`） | Windows 内核固件接口 | 需权限 | `Win32Error=1314`（无权限） | 需启用 `SeSystemEnvironmentPrivilege` |

---

## 2. 硬件协议关键发现与避坑清单（2026-12-15 实机基线记录）

> [!NOTE]
> 以下 6 项为 `2026-12-15` 首次全量实机扫描时记录的底层协议细节与早期实现避坑点，其中多项已在后续版本中修复或接入。保留本节作为 `legion-hal` / `legion-device` 硬件协议注意事项参考，实际代码现状请以当前仓库源码与 `LegionAgent --probe` 输出为准。

1. **【核心 Bug】自定义功耗 V2 在 82WM 上被误判为 V1 且 `limits` 为空**
   - **现状**：`LegionCLI diagnose` 输出 `"custom_power": { "limits": [], "version": "v1" }`。
   - **根因**：本机 `LENOVO_CAPABILITY_DATA_01` 实际暴露了 **70 行完整的 V2 动态范围数据**（14 项能力 × 5 个模式）。但 [tuning.rs](../../crates/legion-hal/src/backends/wmi/tuning.rs) 在调用 `LENOVO_OTHER_METHOD.GetFeatureValue(IDs)` 和 `SetFeatureValue(IDs, value)` 时，直接传入了带模式字节的 `0x0102FF00`，**漏掉了 LLT 的掩码 `id & 0xFFFF00FF`**（应传 `0x01020000`）。
   - **修复方案**：查表（`LENOVO_CAPABILITY_DATA_01` / `LENOVO_DISCRETE_DATA`）使用完整 ID（如 `0x0102FF00`），读写（`GetFeatureValue` / `SetFeatureValue`）必须使用 `id & 0xFFFF00FF`（如 `0x01020000`）；且当 `Step == 0` 时从 `LENOVO_DISCRETE_DATA` 读取离散步进值。
2. **【探测缺失】`firmware_feature_mask` 在 82WM 上始终为 `null`**
   - **根因**：[wmi.rs](../../crates/legion-hal/src/backends/wmi.rs) 仅调用 `LENOVO_OTHER_METHOD.Get_Legion_Device_Support_Feature`，但 **82WM 的 `LENOVO_OTHER_METHOD` 没有这个方法**（仅保留 V2 的 4 个方法：`GetFeatureValue`、`SetFeatureValue`、`GetDataByCommand`、`GetDataByPackage`）。
   - **修复方案**：按 LLT `Compatibility.cs` 顺序，**优先读取 `LENOVO_CAPABILITY_DATA_00`** 构建能力集合，失败时再回退到旧方法 `Get_Legion_Device_Support_Feature`。
3. **【模式覆盖】82WM 存在 `0xE0`（224，Extreme/超能）与 `0xFF`（255，Custom/自定义）双扩展表**
   - 本机 `LENOVO_CAPABILITY_DATA_01` 与 `LENOVO_FAN_TABLE_DATA` 均包含 5 套模式记录：`1`（安静）、`2`（均衡）、`3`（野兽）、`255/0xFF`（自定义）、`224/0xE0`（超能/Extreme）。切模式或读取其他模式默认值时需按 `SupportedPowerModes (0x00070000)` 的 bit 4（Extreme）与 bit 16（Custom）判断。
4. **【IOCTL 长度细节】`EnergyDrv` 电池扩展信息返回 `83` 字节而非 `84` 字节**
   - `IOCTL_ENERGY_BATTERY_INFORMATION (0x83102138)` 在本机实测输出缓冲区传入 84 字节（C# 默认对齐）时，驱动实际返回 `lpBytesReturned = 83` 字节，且 `idx = 0 / 1` 均可读出准确的电池温度（`23.8 °C`）、出厂日期（`2023-12-11`）和首用日期（`2024-06-04`）。Rust 侧校验返回长度应允许 `>= 19`（或 `== 83 || == 84`），并注意 `Bytes1[13]` 后 `Temperature` 位于对齐偏移（C# `Sequential` 默认 `Pack` 使 `ushort Temperature` 在偏移 `14`）。
5. **【冲突服务漏检】原版软件仍在后台运行多项冲突服务/进程**
   - 当前 `wmi.rs` 仅检测 `LenovoVantageService`、`LegionZoneService`、`LZService`（本机这几个已停，故报告 `[]`），但本机实际正在运行：`ImControllerService`、`LenovoFnAndFunctionKeys`（`LenovoUtilityService`）、`GAService`（Lenovo Gaming AI）、`LenovoLighting.exe` + `LenovoLightingService`、`AMDRyzenMasterDriverV19`。开发 `ConflictService` 与快捷键接管时必须纳入完整清单。
6. **【虚拟显示器干扰】内屏检测需过滤虚拟显卡**
   - 本机装有 `OrayIddDriver Device`（向日葵）和 `GameViewer Virtual Display Adapter`（网易 UU 远程）。枚举内屏刷新率/HDR 时不能仅依赖主屏 `NULL`，建议结合 CCD `QueryDisplayConfig` 过滤 `outputTechnology == DISPLAYPORT_EMBEDDED (0x0B)` 锁定 `CSO161B`。

---

## 3. 功能模块 × 实机接口总览矩阵

对照 [软件架构概览](../architecture/overview.md) 中的硬件与业务分层（下表「当前代码状态」列为 `2026-12-15` 探测当日快照，仅供参考）：

| 业务服务 | 功能项 | 本机可用性 | 推荐主通道（实机有效） | 备选 / 多机型回退通道 | 当前代码状态 |
|---|---|---|---|---|---|
| **PerformanceService** | 性能模式（安静/均衡/野兽/自定义） | **可用** | WMI `LENOVO_GAMEZONE_DATA.Get/SetSmartFanMode` + `SupportedPowerModes (0x00070000)` | `GetSupportThermalMode` | 基础 3 模式已实现；Custom/Extreme 待补 |
| **PerformanceService** | 自定义功耗（PL1/PL2/Peak/CrossLoad/TGP/Boost/TPP/DynamicBoost） | **可用（V2 完整范围已实测读出）** | WMI `LENOVO_CAPABILITY_DATA_01` + `LENOVO_OTHER_METHOD.Get/SetFeatureValue(id & 0xFFFF00FF)` | V1 `LENOVO_CPU_METHOD` / `LENOVO_GPU_METHOD`（82WM 无） | **存在掩码 Bug，修复即用** |
| **PerformanceService** | CPU/GPU 温度墙 | **可用（CPU 85–100°C / GPU 75–87°C）** | 同上 V2 `0x0104FF00` / `0x0203FF00`（读写掩码后 `0x01040000` / `0x02030000`） | V1 方法 | 待接入 |
| **PerformanceService** | AMD PBO / Curve Optimizer | **可查看 3 项，当前只读** | `LENOVO_CPU_OVERCLOCKING_DATA` 与 `LENOVO_GAMEZONE_DATA` | — | 管理员只读探测通过，本机禁写 |
| **ThermalService** | 10 点风扇曲线读取与写入 | **可用（3 组曲线已读出）** | 读：`LENOVO_FAN_TABLE_DATA` + `LENOVO_FAN_METHOD.Fan_Get_Table`；写：`Fan_Set_Table(64B)` | — | 仅实现只读；写入与回读校验待做 |
| **ThermalService** | 风扇全速（Fan Full Speed） | **接口存在（需管理员实测）** | WMI `LENOVO_OTHER_METHOD.Get/SetFeatureValue(0x04020000)` | `LENOVO_FAN_METHOD.Fan_Get/Set_FullSpeed`（82WM 无此方法） | 未实现 |
| **MonitorService** | CPU 温度 / 双风扇转速 / 主板温度 | **可用** | WMI `LENOVO_OTHER_METHOD.GetFeatureValue`（CPU `0x05040000` / Fan1 `0x04030001` / Fan2 `0x04030002` / MB `0x05010000`） | `LENOVO_GAMEZONE_DATA.GetCPUTemp/GetFan1Speed` | CPU 温度与双风扇已实现 |
| **MonitorService** | CPU 利用率 / 频率 | **可用** | Win32 `GetSystemTimes` + `CallNtPowerInformation(ProcessorInformation)` | — | 已实现 |
| **MonitorService** | NVIDIA 独显温度 / 利用率 / 频率 / 显存 / 功耗 / 进程 | **可用** | 功耗优先 NVML，其他项目优先 NVAPI | 温度、利用率、频率、显存和功耗逐项回退 | 进程列表仍由 NVAPI 提供 |
| **BatteryService** | 电池养护 / 快充 | **可用（已实机验证）** | `\\.\EnergyDrv` IOCTL `0x831020F8` | — | 已实现 |
| **BatteryService** | 电池健康 / 容量 / 循环 / 功率 | **可用（已实机验证）** | Windows Battery Class IOCTL（`GUID_DEVICE_BATTERY`） | — | 已实现 |
| **BatteryService** | 电池温度 / 出厂日期 / 首用日期 | **可用（已实测 `23.8 °C`）** | `\\.\EnergyDrv` IOCTL `0x83102138`（`idx=0..2`） | — | **待接入（直接可用）** |
| **BatteryService** | 夜间充电（Battery Night Charge） | **可用（已实测 `Supported=True`）** | `\\.\EnergyDrv` IOCTL `0x83102150` | — | **待接入（直接可用）** |
| **BatteryService** | 关机 USB 供电（Always-On USB） | **可用（已实测 `0x831020E8` 可读）** | `\\.\EnergyDrv` IOCTL `0x831020E8`（in `0x02`） | — | **待接入（直接可用）** |
| **BatteryService** | 翻盖开机（Flip to Start） | **接口存在（需管理员实测）** | 优先 WMI `CapabilityID::FlipToStart (0x00030000)` | 回退 UEFI 变量 `FBSWIF` | 未实现 |
| **BatteryService** | 通电自动开机（Instant Boot） | **需管理员查 `CAPABILITY_DATA_00`** | WMI `0x03010001` (AC) + `0x03010002` (USB PD) | — | 未实现 |
| **GpuService** | 混合模式 / 独显直连（GSync / MUX） | **可用（当前独显直连）** | WMI `LENOVO_GAMEZONE_DATA.IsSupportGSync / GetGSyncStatus / SetGSyncStatus` | — | 已实现 |
| **GpuService** | 纯核显 / 自动混合（iGPU Mode） | **需管理员查 `IsSupportIGPUMode`** | 优先 WMI `CapabilityID::IGPUMode (0x00010000)` + `IGPUModeChangeStatus (0x000F0000)` | 回退 `LENOVO_GAMEZONE_DATA.Get/SetIGPUModeStatus` | 未实现 |
| **GpuService** | 独显进程监控 / 独显睡眠检测 / 重启独显 | **可用** | NVAPI 进程与 GC6 状态 + `pnputil /restart-device "<PNPDeviceID>"` | — | 未实现 |
| **DisplayService** | 刷新率切换 | **可用（`30/48/60/100/120/240 Hz`）** | Win32 `EnumDisplaySettingsW` / `ChangeDisplaySettingsW` | CCD `DisplayConfig` 过滤内屏 | 已实现 |
| **DisplayService** | 内屏亮度 | **可用（101 级，`0–100`）** | WMI `WmiMonitorBrightness` / `WmiMonitorBrightnessMethods.WmiSetBrightness` | — | 已实现 |
| **DisplayService** | HDR 开关 | **可用（实测 `HDRSupported=True`）** | Win32 CCD `DisplayConfigGetDeviceInfo(type=9)` / `DisplayConfigSetDeviceInfo(type=10)` | — | **待接入（直接可用）** |
| **DisplayService** | 屏幕超频（OverDrive / OD） | **需管理员实测** | 优先 WMI `CapabilityID::OverDrive (0x001A0000)` | 回退 `LENOVO_GAMEZONE_DATA.IsSupportOD / GetODStatus / SetODStatus` | 未实现 |
| **KeyboardService** | 白光键盘背光（0 / 1 / 2 档） | **可用（已实机验证）** | 优先 `\\.\EnergyDrv` IOCTL `0x83102144` | 回退 `LENOVO_LIGHTING_DATA/METHOD` (`ID=0, IF=0, Type=1`) | 已实现 |
| **KeyboardService** | 4 区 RGB / Spectrum 单键 RGB | **本机硬件不支持**（`PID=0xC103` 为白光控制器） | USB HID `VID=0x048D`（4区 `0xC9xx/33B`；Spectrum `960B`） | — | 已保留多机型实现 |
| **KeyboardService** | Fn 锁（Fn Lock） | **可用（已实测 `0x831020E8` bit10）** | `\\.\EnergyDrv` IOCTL `0x831020E8`（in `0x02`，写 `0x0E`/`0x0F`） | — | **待接入（直接可用）** |
| **KeyboardService** | Win 键锁（Win Key Lock） | **接口存在（需管理员实测）** | WMI `LENOVO_GAMEZONE_DATA.IsSupportDisableWinKey / GetWinKeyStatus / SetWinKeyStatus` | — | 未实现 |
| **KeyboardService** | 触控板锁（Touchpad Lock） | **可用（本机为 Precision Touchpad）** | 优先 `PrecisionTouchPad`（`LENOVO_UTILITY_DATA` + 注册表 + `Ctrl+Win+F24`） | 回退 `LENOVO_GAMEZONE_DATA.IsSupportDisableTP / GetTPStatus / SetTPStatus` | 未实现 |
| **Listeners** | 电源 / 休眠 / 显示变化 | **可用** | Win32 隐藏窗口 `WM_POWERBROADCAST` / `WM_DISPLAYCHANGE` + `Win32_PowerManagementEvent` | — | 已实现 |
| **Listeners** | 热键（`Fn+Q`、`Fn+R`、`Fn+Esc`、`Fn+Space`） | **可用** | WMI `LENOVO_GAMEZONE_THERMAL_MODE_EVENT` + `LENOVO_UTILITY_EVENT` + `EnergyDrv 0x831020D8/0x831020CC` | 需禁用 `LenovoFnAndFunctionKeys` 避免抢占 | 仅实现 `THERMAL_MODE_EVENT` |

---

## 4. 通道一：Lenovo WMI（`root\WMI`）完整接口参考

### 4.1 本机已注册的全部 44 个 `LENOVO*` WMI 类

通过 `Get-CimClass -Namespace root\WMI -ClassName *LENOVO*` 扫描，本机共暴露 **44 个** 联想 WMI 类：

| 分类 | WMI 类名 | 非管理员实例读取结果 | 用途说明 |
|---|---|---|---|
| **核心方法类** | `LENOVO_GAMEZONE_DATA` | `拒绝访问`（管理员 Ready） | 性能模式、G-Sync、iGPU、OD、Win键锁、触控板锁、BIOS OC、温度/风扇 |
| | `LENOVO_OTHER_METHOD` | `拒绝访问`（管理员 Ready） | V2 通用键值读写（`GetFeatureValue` / `SetFeatureValue` / `GetDataByCommand` / `GetDataByPackage`） |
| | `LENOVO_FAN_METHOD` | `拒绝访问`（管理员 Ready） | 读写 10 点自定义风扇曲线（`Fan_Get_Table` / `Fan_Set_Table`） |
| | `LENOVO_LIGHTING_METHOD` | `拒绝访问` | 读写背光/Logo/接口灯状态（`Get/Set_Lighting_Current_Status`） |
| | `LENOVO_UTILITY_DATA` | `拒绝访问` | 查询热键/精密触控板支持版本（`GetIfSupportOrVersion`） |
| | `LENOVO_CPU_METHOD` | 仅 1 个方法 | 仅含 `CPU_Set_OC_Data(mode, TuneID, value)`（**无 V1 功耗方法**） |
| | `LENOVO_GPU_METHOD` | 空类（0 方法） | **无 V1 GPU 功耗方法** |
| | `LENOVO_PANEL_METHOD` | `不支持` | 外接/内屏 OSD 辅助（PIP/FPS/准星等，本机固件未实现） |
| | `LENOVO_MEMORY_METHOD` | 未启用 | 内存超频（`MEM_Get/Set_OC_Status`、`MEM_Set_OC_Data`） |
| **能力与数据类** | `LENOVO_CAPABILITY_DATA_00` | `拒绝访问` | **V2 支持的开关/特征 ID 清单**（替代旧 `Get_Legion_Device_Support_Feature`） |
| | `LENOVO_CAPABILITY_DATA_01` | **普通权限可读（70 行）** | **V2 动态参数范围表**（Min/Max/Step/Default × 5 模式） |
| | `LENOVO_CAPABILITY_DATA_02` | `不支持` | 二进制能力扩展表（本机未实现） |
| | `LENOVO_DISCRETE_DATA` | `拒绝访问` | V2 离散步进值表（当 `CAPABILITY_DATA_01.Step == 0` 时查阅） |
| | `LENOVO_FAN_TABLE_DATA` | **普通权限可读（15 行）** | 5 种模式 × 3 组风扇/传感器 10 点默认温控转速表 |
| | `LENOVO_LIGHTING_DATA` | `拒绝访问` | 灯光区域能力表（键盘白光/A面 Logo/尾灯） |
| | `LENOVO_INTERNAL_PANEL_REFRESH_RATE_DATA` | `拒绝访问` | 内屏刷新率固件信息（Min/Max/Default） |
| | `LENOVO_CPU_OVERCLOCKING_DATA` | 普通权限拒绝访问，管理员可读 3 行 | AMD PBO / CO 超频参数范围表 |
| | `LENOVO_INTELLIGENT_OP_LIST` | `拒绝访问` | AI 智能模式白名单进程表 |
| | `Lenovo_BatteryInformation` | `拒绝访问` | 联想 WMI 电池字符串信息 |
| | `LENOVO_FAN_MAX_SPEED_DATA` / `LENOVO_FEATURE_STATUS_DATA` / `LENOVO_GPU_OVERCLOCKING_DATA` / `LENOVO_MEMORY_OC_DATA` | `不支持` | 本机固件未实现实例 |
| | `LENOVO_GAMEZONE_GPU_OC_DATA` | 2 条活动记录 | 核心与显存超频的范围及预设 |
| | `LENOVO_GAMEZONE_CPU_OC_DATA` / `Lenovo_SystemElement` | 旧版/基类 | 无需使用 |
| **事件通知类** | `LENOVO_GAMEZONE_THERMAL_MODE_EVENT` | 需管理员订阅 | `Fn+Q` / 性能模式切换事件（字段 `mode: UInt32`） |
| | `LENOVO_GAMEZONE_SMART_FAN_MODE_EVENT` | 需管理员订阅 | 智能风扇模式变化事件（字段 `mode`, `version`） |
| | `LENOVO_GAMEZONE_SMART_FAN_SETTING_EVENT` | 需管理员订阅 | 智能风扇设置变化事件（字段 `mode`） |
| | `LENOVO_GAMEZONE_KEYLOCK_STATUS_EVENT` | 需管理员订阅 | Win 键锁状态变化（字段 `KeyLockState: UInt32`） |
| | `LENOVO_UTILITY_EVENT` | 需管理员订阅 | **特殊快捷键事件**（`Fn+R`、`FnLock`、`Camera`、`WhiteBacklight` 等，字段 `PressTypeDataVal: UInt32`） |
| | `LENOVO_LIGHTING_EVENT` | 需管理员订阅 | 灯光快捷键事件（字段 `Key_ID: UInt8`） |
| | `LENOVO_GAMEZONE_LIGHT_PROFILE_CHANGE_EVENT` | 需管理员订阅 | 灯光配置切换事件（字段 `EventId: UInt32`） |
| | `LENOVO_GAMEZONE_POWER_CHARGE_MODE_EVENT` | 需管理员订阅 | 充电模式变化事件（字段 `mode: UInt32`） |
| | `LENOVO_AC_PD_EVENT` | 需管理员订阅 | AC / USB-PD 供电变化事件（字段 `AC_PD_Status: UInt16`） |
| | `LENOVO_GAMEZONE_FAN_COOLING_EVENT` / `TEMP_EVENT` / `GPU_TEMP_EVENT` / `OC_EVENT` / `AI_CHIP_EVENT` / `AI_SCENARIO_TYPE_EVENT` / `BTKBD_EVENT` / `DISPATCHER_EVENT` / `REPORT_STATUS_TO_DISPATCHER_EVENT` | 可选事件 | 温控/AI芯片/超频/蓝牙键盘等扩展事件 |

---

### 4.2 `LENOVO_GAMEZONE_DATA` 核心方法速查（本机 Schema 已验证）

所有方法出参除 `GetDGPUHWId` 返回 `Data: String` 外，均为 `Data: UInt32`（`ret: Boolean`）：

| 功能域 | 探测方法 | 读取方法 | 写入方法与入参名 | 数值映射（LLT 规范） |
|---|---|---|---|---|
| 性能模式 | `IsSupportSmartFan()` → 版本号（`>0` 支持） | `GetSmartFanMode()` / `GetThermalMode()` | `SetSmartFanMode(Data: UInt32)` | `1`=安静 Quiet，`2`=均衡 Balanced，`3`=野兽 Performance，`224`=超能 Extreme，`255`=自定义 Custom |
| AI 平衡子模式 | 调用 `GetIntelligentSubMode()` 不报错 | `GetIntelligentSubMode()` | `SetIntelligentSubMode(Data: UInt32)` | `0`=关，`1`=开（仅 Balanced 生效） |
| 独显直连（MUX） | `IsSupportGSync()` | `GetGSyncStatus()` | `SetGSyncStatus(Data: UInt32)` | `0`=混合模式 Hybrid（GSync Off），`1`=独显直连 Discrete（GSync On），**需重启生效** |
| 纯核显模式（备选） | `IsSupportIGPUMode()` | `GetIGPUModeStatus()` | `SetIGPUModeStatus(mode: UInt32) -> (Data: UInt32)` | `0`=Default（混合），`1`=IGPUOnly（纯核显），`2`=Auto；注意入参名为 **`mode`** |
| dGPU 电源通知 | — | `GetDGPUHWId() -> (Data: String)` | `NotifyDGPUStatus(status: UInt32) -> (Data: UInt32)` | `0`=禁用/弹出 dGPU，`1`=启用；注意入参名为 **`status`** |
| 屏幕超频 OD（备选） | `IsSupportOD()` | `GetODStatus()` | `SetODStatus(Data: UInt32)` | `0`=关，`1`=开 |
| Win 键锁 | `IsSupportDisableWinKey()` | `GetWinKeyStatus()` | `SetWinKeyStatus(Data: UInt32)` | `0`=未锁（正常），`1`=锁定禁用 |
| 触控板锁（备选） | `IsSupportDisableTP()` | `GetTPStatus()` | `SetTPStatus(Data: UInt32)` | `0`=未锁（启用），`1`=锁定禁用 |
| 供电/超频检查 | `IsACFitForOC()` / `IsBIOSSupportOC()` / `IsSupportCpuOC()` / `IsSupportGpuOC()` | `GetPowerChargeMode()` / `GetBIOSOCMode()` | `SetBIOSOC(Data: UInt32)` | 项目要求 `GetBIOSOCMode() == 3` 才通过此项检查。82WM 返回无效对象，不能据此判断 BIOS 菜单开关 |
| 传感器（备选） | `GetFanCount()` | `GetCPUTemp()` / `GetGPUTemp()` / `GetFan1Speed()` / `GetFan2Speed()` / `GetFanMaxSpeed()` | — | 优先使用 `LENOVO_OTHER_METHOD` CapabilityID 与 NVAPI |

---

### 4.3 `LENOVO_OTHER_METHOD` 与 `CapabilityID` 完整映射

**本机实际暴露的方法签名（共 4 个）：**

```text
GetFeatureValue(IDs: UInt32) -> (value: UInt32) [ret: Boolean]
SetFeatureValue(IDs: UInt32, value: UInt32) -> () [ret: Boolean]
GetDataByCommand(Command: UInt32, IDs: UInt32) -> (Data: UInt32Array, DataSize: UInt32) [ret: Boolean]
GetDataByPackage(Input: UInt8Array) -> (Data: UInt8Array, DataSize: UInt32) [ret: Boolean]
```

> [!WARNING]
> **按功能选择 ID**。自定义功耗限制使用 `id & 0xFFFF00FF`，例如 CPU PL1 从 `0x0102FF00` 转为 `0x01020000`。CPU OC 开关必须保留模式字节，去掉后本机返回“无效的对象”。

**LLT `CapabilityID` 完整常量表（均配合 `GetFeatureValue` / `SetFeatureValue`）：**

| CapabilityID 名称 | 十六进制 ID | 读写掩码后 ID | 用途与说明 |
|---|---|---|---|
| `IGPUMode` | `0x00010000` | `0x00010000` | 纯核显/混合子模式：`0`=Default、`1`=IGPUOnly、`2`=Auto |
| `FlipToStart` | `0x00030000` | `0x00030000` | 翻盖开机：`0`=Off、`1`=On（优先于 UEFI `FBSWIF`） |
| `NvidiaGPUDynamicDisplaySwitching` | `0x00040000` | `0x00040000` | NVIDIA DDS（Advanced Optimus）支持标记 |
| `AMDSmartShiftMode` | `0x00050001` | `0x00050001` | AMD SmartShift 模式 |
| `AMDSkinTemperatureTracking` | `0x00050002` | `0x00050002` | AMD 表面温度追踪 |
| `SupportedPowerModes` | `0x00070000` | `0x00070000` | **性能模式位掩码**：bit0=Quiet、bit1=Balance、bit2=Performance、bit4=Extreme、bit16=Custom(GodMode) |
| `LegionZoneSupportVersion` | `0x00090000` | `0x00090000` | Legion Zone 协议版本号（3/4/5/6 为 V2+ 平台） |
| `AutoSwitchRefreshRate` | `0x000A0000` | `0x000A0000` | 拔插电自动切换刷新率 |
| `AIChip` | `0x000E0000` | `0x000E0000` | LA AI 芯片开关 |
| `IGPUModeChangeStatus` | `0x000F0000` | `0x000F0000` | 设置 `IGPUMode` 后读取校验，`0` 表示 dGPU 忙碌导致切换失败 |
| `GodModeFnQSwitchable` | `0x00100000` | `0x00100000` | `Fn+Q` 是否循环包含自定义模式 |
| `OverDrive` | `0x001A0000` | `0x001A0000` | 屏幕超频 OD：`0`=Off、`1`=On |
| `CPUShortTermPowerLimit` | `0x0101FF00` | `0x01010000` | CPU 短时功耗（PL2 / SPL），单位 W |
| `CPULongTermPowerLimit` | `0x0102FF00` | `0x01020000` | CPU 长时功耗（PL1 / PPT），单位 W |
| `CPUPeakPowerLimit` | `0x0103FF00` | `0x01030000` | CPU 峰值功耗，单位 W |
| `CPUTemperatureLimit` | `0x0104FF00` | `0x01040000` | CPU 温度墙，单位 °C |
| `APUsPPTPowerLimit` | `0x0105FF00` | `0x01050000` | APU sPPT 功耗（本机 `Cap=0` 不支持） |
| `CPUCrossLoadingPowerLimit` | `0x0106FF00` | `0x01060000` | 双烤时 CPU 跨负载功耗上限，单位 W |
| `CPUPL2Tau` | `0x0107FF00` | `0x01070000` | PL2 持续时间 Tau（本机 `Cap=0` 不支持） |
| `CPUOverclockingEnable` | `0x0108FF00` | 保留模式字节 | CPU OC 状态，分模式读取，详见下方 Phase 3.1 |
| `GPUPowerBoost` | `0x0201FF00` | `0x02010000` | GPU Dynamic Boost 动态功耗加成，单位 W |
| `GPUConfigurableTGP` | `0x0202FF00` | `0x02020000` | GPU 可配基础功耗 cTGP，单位 W |
| `GPUTemperatureLimit` | `0x0203FF00` | `0x02030000` | GPU 温度墙，单位 °C |
| `GPUTotalProcessingPowerTargetOnAcOffsetFromBaseline` | `0x0204FF00` | `0x02040000` | 插电时用于触发显卡动态功耗调整的处理器功耗目标（TPP；>255 时需转 NVAPI PCF） |
| `GPUStatus` | `0x02070000` | `0x02070000` | 独显状态通知（与 `SetDGPUDeviceStatus` 对应） |
| `GPUDidVid` | `0x02090000` | `0x02090000` | 独显 VID/DID |
| `GPUToCPUDynamicBoost` | `0x020BFF00` | `0x020B0000` | GPU 向 CPU 动态功率分配，单位 W |
| `InstantBootAc` | `0x03010001` | `0x03010001` | 接电源自动开机（AC） |
| `InstantBootUsbPowerDelivery` | `0x03010002` | `0x03010002` | 接电源自动开机（USB-PD） |
| `FanFullSpeed` | `0x04020000` | `0x04020000` | 风扇全速（`0`=关、`1`=开） |
| `CpuCurrentFanSpeed` | `0x04030001` | `0x04030001` | CPU 风扇实时转速（RPM）— **本机已验证** |
| `GpuCurrentFanSpeed` | `0x04030002` | `0x04030002` | GPU 风扇实时转速（RPM）— **本机已验证** |
| `MotherboardCurrentTemperature` | `0x05010000` | `0x05010000` | 主板/IC 实时温度（°C） |
| `CpuCurrentTemperature` | `0x05040000` | `0x05040000` | CPU 实时温度（°C）— **本机已验证** |
| `GpuCurrentTemperature` | `0x05050000` | `0x05050000` | GPU 实时温度（°C，优先走 NVAPI 避免高频 WMI） |

---

### 4.4 本机 `LENOVO_CAPABILITY_DATA_01` 全量实测表（70 行汇总）

以下为 **82WM / LPCN65WW 实机直接读出** 的全部 14 项能力 × 5 个模式的固件真值（运行时应动态读取，下表用于开发校验与 Mock 设备构建）：

| 能力名称 | 读写 ID（掩码后） | 范围（Min–Max / Step） | Quiet (`0x01`) | Balanced (`0x02`) | Perf (`0x03`) | Custom (`0xFF`) | Extreme (`0xE0`) | Custom `Cap` 标志 | 本机状态 |
|---|---|---|---|---|---|---|---|---|---|
| **CPU Short-Term (PL2)** | `0x01010000` | `60–130 W` / `1` | `65` | `85` | `125` | **`85`** | `125` | `7` | **可写** |
| **CPU Long-Term (PL1)** | `0x01020000` | `50–115 W` / `1` | `55` | `70` | `105` | **`70`** | `110` | `7` | **可写** |
| **CPU Peak Power** | `0x01030000` | `70–150 W` / `1` | `75` | `102` | `145` | **`102`** | `145` | `7` | **可写** |
| **CPU Temp Limit** | `0x01040000` | `85–100 °C` / `1` | `100` | `100` | `100` | **`100`** | `100` | `7` | **可写** |
| APU sPPT | `0x01050000` | `0–0` / `0` | `0` | `0` | `0` | `0` | `0` | `0` | 不可用 |
| **CPU Cross-Loading** | `0x01060000` | `30–105 W` / `1` | `35` | `55` | `70` | **`55`** | `80` | `7` | **可写** |
| CPU PL2 Tau | `0x01070000` | `0–0` / `0` | `56` | `56` | `56` | `56` | `56` | `0` | 不可用 |
| CPU OC Enable | `0x0108MM00` | MM 为模式字节 | `0` | `0` | `0` | `0` | `0` | `16` | 未开放 |
| **GPU Dynamic Boost** | `0x02010000` | `0–25 W` / `1` | `10` | `0` | `25` | **`0`** | `20` | `1031` | **可写** |
| **GPU cTGP** | `0x02020000` | `55–120 W` / `1` | `55` (`Step=0`) | `80` | `115` | **`80`** | `120` | `1031` | **可写** |
| **GPU Temp Limit** | `0x02030000` | `75–87 °C` / `1` | `87` | `87` | `87` | **`87`** | `87` | `7` | **可写** |
| **GPU TPP Offset (AC)** | `0x02040000` | `15–80 W` / `1` | `20` | `55` | `70` | **`55`** | `80` | `7` | **可写** |
| GPU OC/Flag (`0x0205`) | `0x02050000` | 标志位 | `0` | `1` | `1` | `1` | `1` | `151` | 内部标志 |
| **GPU-to-CPU Boost** | `0x020B0000` | `0–15 W` / `1` | `15` | `0` | `0` | **`0`** | `0` | `1031` | **可写** |

> 注：`Cap` 位域观察：`1` = 只读（预设模式）、`7` (`0b111`) = 可读写、`1024` (`0x400`) = 依赖独显在线（如纯核显模式下允许失败 `FailAllowed = true`）。

---

### 4.5 本机 `LENOVO_FAN_TABLE_DATA` 与 `LENOVO_FAN_METHOD`

#### 实测风扇/传感器端点（共 15 行 = 3 组 × 5 模式）

| `Fan_Id` | `Sensor_ID` | LLT 归类 (`FanTableTypeResolver`) | 转速范围（RPM） | 10 点默认转速档位（`FanTable_Data`） | 10 点默认温度阈值（`SensorTable_Data`, °C） |
|---|---|---|---|---|---|
| `1` | `4` | `CPU`（CPU 核心温度） | `1700–5400` | `[1700, 1900, 2100, 2300, 2500, 2900, 3400, 3700, 4400, 5400]` | `[67, 67, 67, 67, 72, 77, 85, 89, 92, 92]` |
| `1` | `1` | `CPUSensor`（IC/表面温度） | `1700–5400` | `[1700, 1900, 2100, 2300, 2500, 2900, 3400, 3700, 4400, 5400]` | `[40, 45, 50, 127, 127, 127, 127, 127, 127, 127]` |
| `2` | `5` | `GPU`（GPU 核心温度） | `1600–5400` | `[1600, 1800, 2100, 2200, 2700, 2900, 3500, 3700, 4600, 5400]` | `[53, 53, 53, 53, 56, 59, 63, 68, 74, 74]` |

- 各模式 `DesignMaxFanSpeedNumber`：Quiet=`7`、Balanced=`8`、Perf=`9`、Custom(`255`)=`8`、Extreme(`224`)=`10`。
- 本机命中 LLT `SensorsController.cs` 的 **Profile #3**：`Cpu=(Sensor=4, Fan=1)`、`Required=[(Sensor=1, Fan=1)]`、`Gpu=(Sensor=5, Fan=2)`、`HasMotherboardTemperature=true`。

#### 自定义风扇曲线写入协议（`LENOVO_FAN_METHOD`）

- **写入方法**：`Fan_Set_Table(FanTable: UInt8Array)`，传入 **64 字节** 小端数组（剩余字节填 `0`）：
  ```text
  Offset 0      : u8  FSTM = 1
  Offset 1      : u8  FSID = 0
  Offset 2..6   : u32 FSTL = 10
  Offset 6..26  : [u16; 10] FSS0..FSS9   (档位索引 1..=10，对应 10 个温度点)
  Offset 26..64 : [u8; 38] 零填充
  ```
- **安全下限（LLT `GodModePlatformConfiguration.Legion`）**：最小曲线 `[1, 1, 1, 1, 1, 1, 1, 1, 3, 5]`，上限 `10`。
- **回读校验方法**：`Fan_Get_Table(FanID: 1u8, SensorID: 1u8) -> (FanTable: UInt32Array, FanTableSize: UInt32, ...)`，校验前 `FanTableSize == 10` 个元素是否与写入的 `FSS0..FSS9` 一致（LLT 间隔 100ms 连读两次防回弹）。
- **前置条件**：必须已处于 Custom 模式（`SetSmartFanMode(255)`）且 `FanFullSpeed == 0`。

---

### 4.6 WMI 灯光、快捷键与事件监听

#### 灯光 WMI（备选通道）
- 查询表：`LENOVO_LIGHTING_DATA`（字段：`Lighting_Id`, `Control_Interface`, `Lighting_Type`, `Brightness_Level`, `State_Type_Num`）
  - 白光键盘：`Lighting_ID = 0 AND Control_Interface = 0 AND Lighting_Type = 1`（亮度值 `1..=3` 对应 `0..=2`）
  - A 面 Logo 灯：`Lighting_ID = 3 AND Control_Interface = 1 AND Lighting_Type = 0`
  - 尾灯/接口灯：`Lighting_ID = 5 AND Control_Interface = 1 AND Lighting_Type = 0`
- 方法类：`LENOVO_LIGHTING_METHOD`
  - `Get_Lighting_Current_Status(Lighting_ID: UInt8) -> (Current_Brightness_Level: UInt8, Current_State_Type: UInt8)`
  - `Set_Lighting_Current_Status(Lighting_ID: UInt8, Current_State_Type: UInt8, Current_Brightness_Level: UInt8)`

#### 特殊快捷键 WMI 事件（`LENOVO_UTILITY_EVENT`）
- WQL：`SELECT * FROM LENOVO_UTILITY_EVENT`，读取字段 `PressTypeDataVal: UInt32`（LLT `SpecialKey`）：
  - `2` = `FnLockOn`、`3` = `FnLockOff`
  - `4` / `45` = `Fn+PrtSc`
  - `12` = `CameraOn`、`13` = `CameraOff`
  - `16` / `0x0041002A` = **`Fn+R`（刷新率切换）**
  - `62` = `Fn+F4`（麦克风）、`63` = `Fn+F8`（飞行模式）
  - `64` / `65` / `66` = **`WhiteBacklightOff` / `Low` / `High`**（`Fn+Space`）
- 同系列事件：
  - `LENOVO_GAMEZONE_THERMAL_MODE_EVENT`（字段 `mode: UInt32`）→ `Fn+Q`
  - `LENOVO_GAMEZONE_KEYLOCK_STATUS_EVENT`（字段 `KeyLockState: UInt32`）→ Win 键锁状态变化

#### GPU 超频 WMI（2026-12-18 只读复测）

82WM、BIOS `LPCN65WW` 在均衡模式下返回 `IsSupportGpuOC()=5`、`IsACFitForOC()=1`、`GetSmartFanMode()=2`。查询 `LENOVO_GPU_OVERCLOCKING_DATA` 时返回 `0x8004100C`，继续查询 `LENOVO_GAMEZONE_GPU_OC_DATA` 可读到两条记录，均为 `Active=true`、`PStateID=0`、`OCOffsetScale=1`、`Interval=0`。

| ClockID | 参数 | 固件范围（MHz） | OCOffsetFreq 预设（MHz） | 应用步长（MHz） |
| --- | --- | --- | --- | --- |
| 0 | 核心频率偏移 | 0 至 200 | +150 | 5 |
| 1 | 显存频率偏移 | 0 至 400 | +200 | 10 |

仅当 GameZone 表的活动 P0 记录恰好为 `0/1` 一对时，将显存编号 `1` 映射到程序内部的 `4`。同时出现 `1` 与 `4`、缺行或重复时拒绝使用该组合。NVAPI 的显存域仍为 `4`。

管理员运行新版 `LegionAgent --probe` 已确认 `advanced.gpu_oc.supported=true`、`source=firmware_table`，可显示「性能调优 → GPU 超频」。表中预设不代表当前偏移。实际可写范围还受驱动校验限制，本次未执行超频写入。

#### GPU 超频状态判定（Zone 固件开关 + NVIDIA 驱动偏移）

界面继续只保留一个「启用 GPU 超频」开关。当前性能模式的 Legion Zone 固件值通过完整 Feature ID 读取，`0x10` 解释为关闭，`0x11..0x1F` 解释为开启，其余编码保持未知。独显可用且供电条件满足时，再通过 NVAPI 回读 P-States/Boost 偏移作为实际状态，核心或显存任一偏移非零即视为驱动已生效。

- 已成功回读驱动偏移时，以驱动结果作为开关状态，Zone 值只用于提示两边是否一致。
- 独显休眠、供电不满足、模式切换或回读失败时，清除本次确认标记，不沿用上一模式的偏移结果。
- 驱动尚未确认时，才使用已知的 Zone 固件值作临时显示，并禁止写入控件。
- 读取到外部非零偏移不会自动取得本项目控制权，也不会触发自动恢复。用户明确编辑偏移后，才允许纳入本项目的保存与恢复流程。

因此，固件预设、Zone 开关和驱动实际偏移分别保留，最终只向用户呈现一个开关和一条状态说明。`--probe` 的只读回读结果为 `core_offset_mhz=0`、`mem_offset_mhz=0`，本次未执行真实超频写入。

#### AMD PBO 超频 WMI（2026-12-18 只读复测）

在 82WM、Ryzen 9 7945HX、BIOS `LPCN65WW` 上，管理员 CIM 查询和 `LegionAgent --probe` 的结果一致。普通权限能读类定义，读取实例时返回拒绝访问。可在探测结果的 `advanced.cpu_oc.firmware` 或 `LegionCLI diagnose` 的 `capabilities.cpu_oc.firmware` 查看原始值。

- `IsBIOSSupportOC()` 与 `IsSupportCpuOC()` 均返回 `Data=0`。两次方法调用本身都成功。
- `GetBIOSOCMode()` 和旧的 `GetFeatureValue(0x01080000)` 返回“无效的对象”。Phase 3.1 改用当前模式完整 ID，均衡模式的 `feature_value` 为 `0`，`bios_mode` 仍为 `null`。
- `GetSmartFanMode()=2`（均衡），`IsACFitForOC()=1`，`IsRestoreOCValue(idx=0)=0`。未清除恢复标志。
- `LENOVO_CPU_METHOD.CPU_Set_OC_Data(mode: UInt8, TuneID: UInt32, value: UInt32)` 返回类型为 Boolean。只检查了签名，未调用该方法。

`LENOVO_CPU_OVERCLOCKING_DATA` 三行均为 `Active=true`、`CpuType=1`、`mode=0`、`OCOrderid=1`、`NOCOrderid=4`。两种 CPU OC 表的 WMI 类定义都将 `Interval` 描述为毫秒延时。本表各行均为 200 ms，未提供可确认的调节步长。

| TuneID | MinValue | MaxValue | DefaultValue 与 OCValue | 按 f32 位型解读的范围 | 默认值与预设值 |
| --- | --- | --- | --- | --- | --- |
| `0x414D4401` | `0x3F800000` | `0x41200000` | `0x40E00000` | 1 至 10 | 7 |
| `0x414D4402` | `0x00000000` | `0x43480000` | `0x43480000` | 0 至 200 | 200 |
| `0x414D4403` | `0xC0A00000` | `0x40A00000` | `0x00000000` | −5 至 5 | 0 |

`ScaleValue` 均为 `0x3F800000`，按 IEEE 754 单精度解读为 1.0。以上解读只用于展示，实际写入编码、调节步长和当前生效值仍未知。Mock 使用的 `mode=17` 和整数范围仅供离线测试。

**CPU 超频标签的显示条件**为至少一条活动固件记录，以及可用的 `LENOVO_CPU_METHOD` 实例和 `CPU_Set_OC_Data` 方法。本机符合条件，`--probe` 返回 `advanced.cpu_oc.supported=true`。缺少活动记录或写入接口时隐藏该标签。

**本机显示「只读」**。两个超频支持标志均为 0，开关状态未知，固件也没有提供可确认的调节步长。界面用文本列出三行范围、出厂值与预设值，标注浮点解读。可写参数列表 `params` 为空。开关、预设和恢复出厂操作禁用，后端独立拒绝写入。

---

#### Phase 3.1 官方 CPU OC 协议适配（2026-12-18）

本机 Legion Zone 3.0.1.12093 的 `localhtml/js/main.e0365031912.js` 包含笔记本端的模式映射、能力解码和 AMD 参数定义。实测 `GetFeatureValue(0x00090000)=3`，对应新版协议。以下各行来自同一次只读查询，未实际切换模式。

新版 Debug Agent 在均衡模式下运行 `--probe`，返回 `hardware_supported=true`、`firmware_open=false`、`effective=null`。三项参数原始行均保留，`params=[]`，GPU OC 仍可识别。

| 模式 | 完整 ID | Capability | OCType | 固件开放 | 开关回读 |
| --- | --- | --- | --- | --- | --- |
| 安静 | `0x01080100` | 16 | 0 | 否 | 0 |
| 均衡 | `0x01080200` | 16 | 0 | 否 | 0 |
| 性能 | `0x01080300` | 16 | 0 | 否 | 0 |
| 超能 | `0x0108E000` | 0 | 无 | 否 | 官方无开关映射，未请求 |
| 自定义 | `0x0108FF00` | 16 | 0 | 否 | 0 |

- 只解析 `LENOVO_CAPABILITY_DATA_01` 中唯一的活动行。先检查 `(Capability >> 3) & 7 == 2`，再取 bit 0 表示开放，`(Capability >> 6) & 15` 给出 OCType。官方仅在支持且 OCType 大于 1 时显示参数调节。缺行或重复会保留未知状态。
- 官方笔记本前端跳过零回读，对非零值比较是否大于 16。项目对硬件状态采取保守解释，接受 `0x10` 为关闭、`0x11..0x1F` 为开启，其他值待确认。写入请求的 `0/1` 与回读编码不同。本机没有可用的 `CPU_Get_OC_Data`，各项预设不能证明当前值。
- `advanced.cpu_oc.hardware_supported` 独立依据处理器型号核对厂商规格。AMD 的《Ryzen 9 7945HX 产品规格》列出支持超频及 PBO。当前仅确认该型号，其他型号留空。此字段不授予写入权限。`firmware_open` 来自当前模式能力位。`effective` 只表示固件报告的开关状态，未开放、待读回或待重启时为 `null`，无法据此确认实际频率。
- 在 `LegionAgent --probe` 中查看 `advanced.cpu_oc.firmware.modes`。已运行 Agent 时，`LegionCLI diagnose` 还会在 `capabilities.amd_pbo_ranges` 展示三项经过范围校验的 AMD 浮点数据。原始表和显示值分开保存。

#### Ryzen Master 调用条件与证据范围

对 Legion Zone 3.0.1.12093 的本地文件做静态分析，核对了前端调用、PE 导入表、函数调用和诊断字符串。下列 RVA 仅适用于该版本的 `plugin/phwcap.dll`，供复查。

- **笔记本普通模式开关**。`main.e0365031912.js` 的 `isModeSupportCPUOC` 取当前模式的 `CPUOverclockingStatus.support`。协议 v3 下，`getCpuOCStatus` 在该位为假时跳过查询，零回读也不会更新开关。切换时 `SetCPUOverClockingStatus` 经 `PWMI.dll` 使用完整模式 ID 调用 `SetFeatureValue`。成功回调中只有 `CpuType=0` 分支追加调用 `phwcap.dll!SetCPUOCStatus` 对应的前端封装。AMD 分支（`CpuType=1`）更新前端 `AMD_CPUOC_STATUS` 并重新查询。
- **插件的独立入口**。`SetCPUOCStatus` 消息处理函数（RVA `0x6BDA0`）按内部标志分支。AMD 分支（`0x20C90`）读取 CPU OC 参数表，按 TuneID 分派。参数表读取器同时包含笔记本和台式机路径。此入口存在，尚无证据表明本机 AMD 普通模式开关或游戏策略会进入它。
- **AMD 接口**。`0x414D4402` 通往 `SetAutoOverclockingCPU`，`0x414D4403` 通往 `SetCurveOptimizerForAllCores`。两处分别在 `0x20B6D` 和 `0x2117D` 调用延迟导入的 `Platform.dll!GetPlatform`，该 DLL 再导入 `Device.dll!GetDeviceManager`。两处都先检查 AMD 对象内的状态字段，字段初始化为零，零值会提前返回。尚未确认何时置为非零。Curve Optimizer 另有 −30 至 0 的输入检查，以及 PBO 支持、自动超频、核心停用状态等检查。此限制只适用于该 SDK 分支，不能替代固件表范围。未在同一分派器中找到 `0x414D4401` 对应的 Scalar 写入。
- **游戏托盘**。`LZTrayPlugin.dll` 在游戏进程进入处理流程中解析 `GameOpt_aioc`。其硬件助手另行解析 `RefreshOcParameter_Tray` 导出。该导出（`0x38130`）读取性能模式，非自定义模式的 CPU 状态读取器（`0xB2CB0`）包含按 `0x01080000 + mode × 256` 查询 `GetFeatureValue` 的路径，另有旧版 `CPU_Get_OC_Status`。可见的 CPU 执行分支通往 Intel XTU，未找到从这里直达上述 AMD 分派器的调用。自定义模式另走配置处理，AMD BIOS OC 诊断文本提示仅保存配置时设置参数。尚未证实每次游戏启动都会调用该导出。

本机 AMD `Device.dll` 与 `Platform.dll` 版本为 2.9.0.2051。`AMDRyzenMasterDriverV19` 的服务路径指向旧安装目录 1.0.20.9011，驱动与 3.0.1.12093 附带的文件版本均为 1.9.0.0，SHA-256 一致。驱动注册、策略 `GameOpt_aioc=1` 和库内函数名都不能证明发生过写入。AMD 公开的 Ryzen Master Monitoring SDK 只提供监控读取。项目未加载官方插件、启停服务或调用驱动写入接口。

#### 《猎杀：对决》游戏启动与退出（2026-12-18 只读采样）

82WM 接电，`GameOpt_aioc=1`、`GameConfigMode=2`。启动前 `LZService` 已禁用且停止，`GAService`、`LZTray`、`LegionZone` 和 Ryzen Master 驱动运行中。用户正常启动并退出游戏。15:44:07 至 15:47:35（UTC+8）共采样 293 轮进程与模块、97 轮模式与 Feature ID，另定期核对支持位和预设表。

| 观察时点 | 性能模式 | CPU 安静 / 均衡 / 性能 / 自定义 | GPU 均衡 / 性能 / 自定义 |
| --- | --- | --- | --- |
| 15:44:07 启动前 | 2 均衡 | 0 / 0 / 0 / 0 | 16 / 16 / 18 |
| 15:45:08 检出 `HuntGame.exe` | 3 性能 | 0 / 0 / 0 / 0 | 16 / 16 / 18 |
| 15:47:01 游戏消失，15:47:07 观察到恢复 | 2 均衡 | 0 / 0 / 0 / 0 | 16 / 16 / 18 |

两项 CPU 支持位保持 0，三项 PBO 预设保持 7、200、0。联想主进程和托盘均加载了 `phwcap.dll`，所监测的联想进程中未观察到 `Platform.dll` 或 `Device.dll`。`NvOcScanner` 在 15:45:23 出现，无法据此确认 GPU 偏移。联想 CPU 温度读数一度为 101°C，退出后记录到 87°C。温度变化无法验证 OC。

本次确认了随游戏切换和恢复性能模式。没有捕捉到 AMD SDK 调用或 PBO 生效证据。模块轮询可能漏掉短时加载，现有 WMI 事件日志不覆盖全部成功调用，预设表也不提供实时 PBO 值。保留 `firmware_open=false`、`effective=null`。如需进一步确认，应取得能关联游戏事件的官方调用结果或独立的实时 PBO 回读。

#### BIOS 菜单与 Windows 接口复核（2026-12-18）

- 用户提供的 BIOS 照片中，「处理器超频」和「处理器高级超频」均显示打开，Scalar 为 7X，Boost 覆盖为 200，全核曲线方向为负、幅度为 0。照片只记录拍摄时的选择，无法判断是否保存、由谁设置或运行时是否生效。
- 15:54:38 启动后，16:01（UTC+8）以管理员权限枚举 `root/WMI` 的 44 个联想类。未发现联想通用的 `Lenovo_BiosSetting`、`Lenovo_GetBiosSelections`、`Lenovo_SetBiosSetting` 和 `Lenovo_SaveBiosSettings`。只能确认 GameZone 的 `SetBIOSOC`、CPU 的 `CPU_Set_OC_Data` 和通用 `SetFeatureValue` 方法存在，尚未验证能修改或持久化照片中的选项。全程未写入。
- 官方 AMD 自定义编辑器在特定条件下尝试用 `CPU_Get_OC_Data(mode=255, TuneID)` 读取 BIOS 参数，失败时有配置或表值回退。本机缺少此方法。三行 `DefaultValue` 和 `OCValue` 均与照片相符，数值一致无法验证实时回读。
- 本次均衡模式接电，两个 CPU 支持标志仍为 0，`GetBIOSOCMode` 仍返回 `0x8004100F`。四个可映射 CPU 模式仍为 `Capability=16`、回读 0。GPU 对照值变为 17 / 17 / 18，变化的时间和原因未知。全局 `GameOpt_aioc=1`，但未见主程序和托盘进程，`LZService` 停止且禁用，`GAService` 与 Ryzen Master 驱动在运行。当前状态与上次游戏采样时的进程环境不同。

---

## 5. 通道二：`\\.\EnergyDrv` IOCTL 完整清单（全部本机实测通过）

- **设备路径**：`\\.\EnergyDrv`（驱动 `ACPIVPC` / `AcpiVpc.sys`）
- **打开方式**：`CreateFileW("\\\\.\\EnergyDrv", FILE_READ_DATA | FILE_WRITE_DATA, FILE_SHARE_READ | FILE_SHARE_WRITE, OPEN_EXISTING)`
- **权限特点**：**普通用户权限即可直接打开与调用**，不依赖管理员权限！

| IOCTL 控制码 | LLT 常量名 | 读取入参 / 出参解析 | 写入入参序列 | 本机实测结果（2026-12-15） |
|---|---|---|---|---|
| **`0x831020F8`** | `IOCTL_ENERGY_BATTERY_CHARGE_MODE` | 入 `0xFFu32` (4B) → 出 `u32` (4B)：<br>• `bit 5 (0x20)`: 养护模式<br>• `bit 2 (0x04)`: 快充模式 | • Normal: `[0x05, 0x08]`<br>• Conservation: `[0x08, 0x03]`<br>• Rapid: `[0x05, 0x07]` | **OK**：返回 `0x10860200` (`Cons=False, Rapid=False`) |
| **`0x831020E8`** | `IOCTL_ENERGY_SETTINGS` | 入 `0x02u32` (4B) → 出 `u32` (4B)：<br>• **Always-On USB**：先 `swap_bytes()` 反转字节序，再读 `bit 31`（总开关）和 `bit 23`（关机也供电=`OnAlways`，否则 `OnWhenSleeping`）<br>• **Fn Lock**：直接读原值 `bit 10`（Legion 系列 `1=On, 0=Off`，无需取反） | **Always-On USB**：<br>• Off: `[0x0B, 0x12]`<br>• OnWhenSleeping: `[0x0A, 0x12]`<br>• OnAlways: `[0x0A, 0x13]`<br>**Fn Lock**：<br>• On: `[0x0E]`<br>• Off: `[0x0F]` | **OK**：返回 `0x0000C248` (`rev=0x48C20000`, `AlwaysOnUSB=Off`, `FnLock=False`) |
| **`0x83102150`** | `IOCTL_ENERGY_BATTERY_NIGHT_CHARGE` | 入 `0x11u32` (4B) → 出 `u32` (4B)：<br>• `bit 0`: 是否支持<br>• `bit 4`: 当前开关 | • On: `0x80000012u32`<br>• Off: `0x00000012u32` | **OK**：返回 `0x00000003` (**本机支持**，`Enabled=False`) |
| **`0x83102144`** | `IOCTL_ENERGY_KEYBOARD` | 1. 探测能力：入 `0x01u32` → `valid = out & 1`，`max = out >> 1`，`guard = (out & !1) << 3`<br>2. 读状态：入 `guard \| 0x02` → `level = (out & 0xF) >> 1` | 入 `guard \| ((level as u32) << 16) \| 0x03`（`level` 为 `0..=max`） | **OK**：cap=`0x05` (`Valid=True, Max=2, Guard=0x20`)，status=`0x01` (`Level=0`) |
| **`0x83102138`** | `IOCTL_ENERGY_BATTERY_INFORMATION` | 入 `index: u32` (`0..=2`, 4B) → 出 `84B` 缓冲区（实测返回 `83B`）：<br>• 偏移 `14..16` (`u16`): `Temperature`，`°C = (raw - 2731.6) / 10.0`<br>• 偏移 `16..18` (`u16`): `ManufactureDate`（DOS 日期：`y=(s>>9)+1980, m=(s>>5)&15, d=s&31`）<br>• 偏移 `18..20` (`u16`): `FirstUseDate`（同上） | 只读 | **OK**：`idx=0/1` 均返回 `83B`，温度 `23.8 °C` (`2970`)，出厂 `2023-12-11`，首用 `2024-06-04`；`idx=2` 返回 `0xFFFF` |
| **`0x831020D8`** | `IOCTL_KEY_WAIT_HANDLE` | 入 16 字节缓冲区（首 4 字节为 Windows Event `HANDLE` 低 32 位），驱动按键时触发事件 | 监听绑定 | 与 `0x831020CC` 配对使用 |
| **`0x831020CC`** | `IOCTL_KEY_VALUE` | 入 `0u32` (4B) → 出 `u32` 位掩码（**读取会清零硬件锁存寄存器**）：<br>`FnQ=1`, `FnF5F6=16`, `FnF10=32`, `FnF4=256`, `FnSpace=4096`, `FnF8=8192` | 读并清零 | 仅在事件监听线程中调用，勿在普通只读探测时调用 |

> 附：`IOCTL_ENERGY_SMART_POWER (0x8310213C)` 与 `IOCTL_DYTC (0x831E003C)` 用于非 Legion 游戏本的 ITS 模式；`IBMPmDrv`（`0x22261C..0x222638`）本机不存在。

---

## 6. 通道三：USB HID / 键盘与触控板接口

### 6.1 本机内置相关 HID 设备实测

| 设备 | VID / PID | UsagePage / Usage | Report 长度 (In/Out/Feat) | 结论 |
|---|---|---|---|---|
| **ITE Device(8910)**（内置键盘控制接口） | `0x048D` / **`0xC103`** (`col01`) | `0xFF89` / `0x0010` | `0 / 0 / 17` | **非 4 区 RGB（需 `0xC9xx` + `Feat=33`），非 Spectrum（需 `Feat=960`）**；本机确认为纯白光键盘，走 `EnergyDrv 0x83102144` |
| ITE Device(8910)（标准键盘 / 媒体 / 无线） | `0x048D` / `0xC103` (`col02/03/04`) | `0x0001/0x0006`, `0x000C/0x0001`, `0x0001/0x000C` | `Feat=0` | 标准输入接口 |
| **Synaptics HIDI2C**（内置触控板） | `0x06CB` / **`0xCEFE`** (`SYNA2BA6`) | `0x000D/0x0005` (Touchpad), `0xFF00/0x0001` | `Feat=257` | Precision Touchpad，已启用 |

### 6.2 多机型 RGB HID 识别规则（LLT `Devices.cs` 基线，供 `legion-hal` 保留）

- **4 区 RGB 键盘**：`VID == 0x048D` 且 `(PID & 0xFF00) == 0xC900` 且 `FeatureReportByteLength == 33 (0x21)`；报文头 `[0xCC, 0x16, effect, speed, brightness, r1,g1,b1, ..., r4,g4,b4]`。
- **Spectrum 单键 RGB 键盘**：`VID == 0x048D` 且 `FeatureReportByteLength == 960 (0x03C0)`；Report ID `0x07`，先发兼容探测 `0xD1` 校验响应 `response[4] == 0`。

### 6.3 触控板锁双路径（`CompositeFeature`）

1. **优先：Precision Touchpad（本机适用）**
   - 探测：`LENOVO_UTILITY_DATA.GetIfSupportOrVersion(datatype = 0x12) >= 0x18`
   - 读取状态：`HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\PrecisionTouchPad\Status` → `Enabled`（本机实测 `Enabled = 1`，`!= 0` 表示未锁定）
   - 切换状态：调用 Win32 `SendInput` 发送组合键 `Ctrl + LWin + F24`（`VK_CONTROL=0x11`, `VK_LWIN=0x5B`, `VK_F24=0x87`）
2. **回退：GameZone WMI**
   - `LENOVO_GAMEZONE_DATA.IsSupportDisableTP` / `GetTPStatus` / `SetTPStatus`

---

## 7. 通道四：Win32 / NVAPI / 显示 / 电池 / UEFI / 电源方案

### 7.1 显示器、刷新率、HDR 与亮度（本机实测）

- **真实内屏路径**：`\\?\DISPLAY#CSO161B#5&2a9be33a&0&UID4357#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}`
  - 筛选规则：通过 `QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS)` + `DisplayConfigGetDeviceInfo(DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME = 2)` 过滤 `outputTechnology == DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED (0x0B)`（或 `LVDS = 0x06` / `INTERNAL = 0x80000000`），避开本机的 `OrayIddDriver` 与 `GameViewer` 虚拟屏。
- **支持刷新率（`2560×1600 @ 32bpp`）**：`[30, 48, 60, 100, 120, 240] Hz`（`EnumDisplaySettingsW` / `ChangeDisplaySettingsW`）。
- **HDR 控制（实机支持！）**：
  - 读取：`DisplayConfigGetDeviceInfo`（`type = 9` / `DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO`）
    - 本机实测：`HDRSupported = True`、`HDREnabled = False`、`WCG = False`、`ForceDisabled = False`、`BPC = 8`
  - 写入：`DisplayConfigSetDeviceInfo`（`type = 10` / `DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE`，传入 `enableAdvancedColor` bit0）；LLT 在切换 HDR 后会重设一次当前刷新率防止被系统重置。
- **内屏亮度**：
  - `root\WMI\WmiMonitorBrightness`：`Active=True`，`CurrentBrightness=100`，`Levels=101`（`0..=100`）
  - `root\WMI\WmiMonitorBrightnessMethods`：`WmiSetBrightness(Timeout=0, Brightness=percent)`

### 7.2 NVIDIA NVAPI、NVML 与独显管理（本机实测）

- **DLL**：`C:\Windows\System32\nvapi64.dll`（已存在，通过 `nvapi_QueryInterface` 按 ID 动态解析）
- **本机独显规格**：`NVIDIA GeForce RTX 4060 Laptop GPU`，`PCI\VEN_10DE&DEV_28E0&SUBSYS_3C5117AA&REV_A1\4&1C4856D7&0&0009`，默认 TGP `55 W`，范围 `5 W – 140 W`，当前 `P3` / `Display Active = Enabled`。
- **关键 NVAPI 接口 ID（已用 + 待扩展）**：
  - 已接入：`Initialize (0x0150E828)`、`Unload (0xD22BDD7E)`、`EnumPhysicalGPUs (0xE5AC921F)`、`GetThermalSettings (0xE3640A56)`、`GetDynamicPstatesInfoEx (0x60DED2ED)`、`GetAllClockFrequencies (0xDCB616C3)`
  - 活跃进程枚举使用 `NvAPI_GPU_QueryActiveApps`。超频偏移仍走独立的 NVAPI 接口。
  - 独显驱动重置使用 `pnputil /restart-device "<PNPDeviceID>"`（需管理员权限）。

#### 悬浮窗与系统监控采样

82WM 的 RTX 4060 Laptop 在驱动 621.24 下调用 NVAPI `0xEDCF624E` 成功，但连续四次返回零条记录。同期 `nvmlDeviceGetPowerUsage` 读到 13,996 至 14,135 mW。改动后 HAL 在独显直连、D0 状态下首次读到 13,868 mW，按悬浮窗的取整规则应显示 14 W。再次实测时，双通道采样与单独查询 NVML 均读到 12,396 mW。独显休眠和电源状态未知的场景仅做了模拟测试。

| 指标 | 优先读取 | 失败时 |
| --- | --- | --- |
| 功耗 | NVML `nvmlDeviceGetPowerUsage`，单位 mW | NVAPI 功耗表 |
| 温度、利用率、核心频率 | NVAPI 对应指标 | NVML `nvmlDeviceGetTemperature`、`nvmlDeviceGetUtilizationRates`、`nvmlDeviceGetClockInfo` |
| 显存已用量、总量、占比 | NVAPI 扩展显存接口，再尝试旧接口 | NVML `nvmlDeviceGetMemoryInfo`，三项使用同一来源 |

仅在已有独显采样请求且 Windows 检测到唯一、处于 D0 的 NVIDIA 显卡时尝试加载驱动库。NVAPI 报告休眠时停止采样。没有活动显示输出时还需确认独显清醒。优先从 System32 加载 `nvml.dll`，再尝试系统 Program Files 下的 `NVIDIA Corporation\NVSMI`。缺少库或单项查询失败时按上表回退，两边都无法读取的指标在悬浮窗显示 `--`。最后一个独显订阅结束后释放两套库，不启动外部采样进程。

### 7.3 Windows 电池类驱动（本机实测）

- 枚举接口：`GUID_DEVICE_BATTERY` (`{72631e54-78a4-11d0-bcf7-00aa00b7b32a}`) → 本机 `\\?\acpi#pnp0c0a#1#{...}`
- IOCTL：`IOCTL_BATTERY_QUERY_TAG (0x294040)`、`IOCTL_BATTERY_QUERY_INFORMATION (0x294044)`、`IOCTL_BATTERY_QUERY_STATUS (0x29404C)`
- 实测读数：`Designed = 80000 mWh`、`FullCharged = 71540 mWh`（健康度 `89.4%`）、`CycleCount = 64`、`Capacity = 70830 mWh`、`Voltage = 17241 mV`、`Rate = 0 mW`、`PowerState = 0x1`（AC 在线）。

### 7.4 UEFI 变量（`FlipToStart` 备选通道）

- API：`GetFirmwareEnvironmentVariableW` / `SetFirmwareEnvironmentVariableW`
- GUID：`{D743491E-F484-4952-A87D-8D5DD189B70C}`，变量名：`FBSWIF`
- 属性：`VARIABLE_ATTRIBUTE_NON_VOLATILE | BOOTSERVICE_ACCESS | RUNTIME_ACCESS` (`0x7`)
- 数据结构：4 字节 `[FlipToBootEn: u8 (0|1), 0, 0, 0]`
- 权限要求：管理员权限 + `AdjustTokenPrivileges` 启用 `SeSystemEnvironmentPrivilege`（普通权限返回 `Win32Error=1314`）。**优先使用 WMI `CapabilityID::FlipToStart (0x00030000)`，不支持时再回退 UEFI。**

### 7.5 本机 Windows 电源方案 GUID

本机已预装 4 套联想电源方案，性能模式切换时可直接联动（对应 LLT `WindowsPowerPlanController`）：

| 方案名称 | GUID |
|---|---|
| 安静模式（Quiet） | `16edbccd-dee9-4ec4-ace5-2f0b5f2a8975` |
| 均衡模式（Balanced，当前激活） | `85d583c5-cf2e-4197-80fd-3789a227a72c` |
| 野兽模式（Performance） | `52521609-efc9-4268-b9ba-67dea73f18b2` |
| 自定义模式（Custom） | `587d380f-60e4-8729-8b42-b40f65eae0ff` |
| Windows 平衡（系统默认） | `381b4222-f694-41f0-9685-ff5bb260df2e` |

---

## 8. 原版软件冲突清单（`ConflictService` 参考）

对照 LLT `SoftwareDisabler/*` 与本机实测状态：

| 套件 | LLT 禁用目标（服务 / 进程 / 驱动 / 任务） | 本机实测当前状态 | 冲突影响 |
|---|---|---|---|
| **Legion Zone** | 服务：`LZService`, `StreamingService`<br>进程：`LegionZone`, `LZService`, `LZAgent`, `LZMain`, `LZTray`, `LZStrategy`, `LZUpdate`, `NvOcScanner`, `DoudouAI` 等<br>驱动：`AMDRyzenMasterDriver*` | `LZService`: **Stopped**<br>**但仍在运行**：`LenovoLighting.exe`（位于 `LegionZone\...\SESDK`）、`LenovoLightingService`、`AMDRyzenMasterDriverV19` | **高**：抢占性能模式、自定义功耗、风扇表与键盘灯光 |
| **Lenovo Vantage** | 服务：`LenovoVantageService`, `ImControllerService`<br>进程：`LenovoVantage`, `Lenovo.Vantage`, `Lenovo.Modern.ImController`, `BGHelper`, `QSHelper`<br>任务：`\Lenovo\Vantage*`, `\Lenovo\ImController*`, `\Lenovo\BatteryGauge`, `\Lenovo\UDC` | `LenovoVantageService`: **Stopped**<br>**`ImControllerService` (`Lenovo.Modern.ImController`): Running!** | **高**：`ImController` 会后台重置电池养护、性能模式与电源方案 |
| **Lenovo Hotkeys (FnKeys)** | 服务：`LenovoFnAndFunctionKeys`<br>进程：`LenovoUtilityService`, `LenovoUtilityUI`, `LenovoSmartKey`, `utility`（描述 `Lenovo Hotkeys`） | **`LenovoFnAndFunctionKeys` (`LenovoUtilityService`): Running!** | **中**：仅在接管 `Fn+Q` / `Fn+R` / `Fn+Space` 等热键时冲突（接管前需停用） |
| **Legion Space** | 服务：`DAService`<br>进程：`LegionSpace`, `LSDaemon`, `LegionGameWidget` 等 | 未安装（主要面向 Gen 10+ / Legion Go） | 保留规则用于多机型兼容 |
| **其他本机联想服务（观察项）** | `GAService`（Lenovo Gaming AI Service）、`LenovoPcManagerService`、`LenovoServiceAS`、`LISFService`、`HRWSCCtrl` | **Running** | `GAService` 可能干预 AI 调度模式；其余为管家/安全组件，按需观察 |

---

## 9. 附录：管理员权限一键补测脚本（只读）

普通权限无法读取 `LENOVO_CAPABILITY_DATA_00`、`LENOVO_DISCRETE_DATA`、`LENOVO_GAMEZONE_DATA`、`LENOVO_LIGHTING_DATA` 等实例。在**管理员 PowerShell** 中运行以下只读脚本，可瞬间补齐剩余的实机返回值（零写入，完全安全）：

```powershell
$ns = 'root\WMI'
Write-Host '=== LENOVO_CAPABILITY_DATA_00 ==='
Get-CimInstance -Namespace $ns -ClassName LENOVO_CAPABILITY_DATA_00 |
    ForEach-Object { "ID=0x{0:X8} Cap={1} Default={2}" -f [uint32]$_.IDs, $_.Capability, $_.DefaultValue }

Write-Host '=== LENOVO_DISCRETE_DATA ==='
Get-CimInstance -Namespace $ns -ClassName LENOVO_DISCRETE_DATA |
    ForEach-Object { "ID=0x{0:X8} Value={1}" -f [uint32]$_.IDs, $_.Value }

Write-Host '=== LENOVO_GAMEZONE_DATA (Read-Only Support & State) ==='
$gz = Get-CimInstance -Namespace $ns -ClassName LENOVO_GAMEZONE_DATA
foreach ($m in @(
    'GetVersion','IsSupportSmartFan','GetSmartFanMode','GetThermalMode',
    'GetIntelligentSubMode','IsSupportGSync','GetGSyncStatus',
    'IsSupportIGPUMode','GetIGPUModeStatus','GetDGPUHWId',
    'IsSupportOD','GetODStatus','IsSupportDisableWinKey','GetWinKeyStatus',
    'IsSupportDisableTP','GetTPStatus','GetBIOSOCMode','IsACFitForOC','GetPowerChargeMode'
)) {
    try {
        $r = Invoke-CimMethod -InputObject $gz -MethodName $m -ErrorAction Stop
        "{0} => {1}" -f $m, $r.Data
    } catch { "{0} => ERR: {1}" -f $m, $_.Exception.Message }
}

Write-Host '=== LENOVO_OTHER_METHOD (Key CapabilityIDs) ==='
$om = Get-CimInstance -Namespace $ns -ClassName LENOVO_OTHER_METHOD
foreach ($pair in @(
    @('IGPUMode', 0x00010000), @('FlipToStart', 0x00030000), @('NvidiaDDS', 0x00040000),
    @('SupportedPowerModes', 0x00070000), @('LegionZoneVersion', 0x00090000),
    @('AIChip', 0x000E0000), @('GodModeFnQSwitchable', 0x00100000), @('OverDrive', 0x001A0000),
    @('CPU_PL2', 0x01010000), @('CPU_PL1', 0x01020000), @('CPU_Peak', 0x01030000),
    @('CPU_TempLim', 0x01040000), @('CPU_CrossLoad', 0x01060000),
    @('GPU_Boost', 0x02010000), @('GPU_cTGP', 0x02020000), @('GPU_TempLim', 0x02030000),
    @('GPU_TPPOffset', 0x02040000), @('GPU_ToCpuBoost', 0x020B0000),
    @('InstantBootAc', 0x03010001), @('InstantBootPD', 0x03010002),
    @('FanFullSpeed', 0x04020000), @('Fan1RPM', 0x04030001), @('Fan2RPM', 0x04030002),
    @('MBTemp', 0x05010000), @('CPUTemp', 0x05040000), @('GPUTemp', 0x05050000)
)) {
    try {
        $r = Invoke-CimMethod -InputObject $om -MethodName GetFeatureValue -Arguments @{ IDs = [uint32]$pair[1] } -ErrorAction Stop
        "{0} (0x{1:X8}) => {2} (0x{2:X})" -f $pair[0], $pair[1], [uint32]$r.value
    } catch { "{0} (0x{1:X8}) => ERR" -f $pair[0], $pair[1] }
}

Write-Host '=== LENOVO_LIGHTING_DATA & LENOVO_UTILITY_DATA ==='
Get-CimInstance -Namespace $ns -ClassName LENOVO_LIGHTING_DATA | Format-Table Lighting_Id, Control_Interface, Lighting_Type, Brightness_Level, Default_Brightness_Level
$ut = Get-CimInstance -Namespace $ns -ClassName LENOVO_UTILITY_DATA
Invoke-CimMethod -InputObject $ut -MethodName GetIfSupportOrVersion -Arguments @{ datatype = [uint32]0x12 } | Select-Object Data
```
