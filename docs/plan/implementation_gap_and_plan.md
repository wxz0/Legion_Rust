# Legion Rust 现状差异分析与完善实施计划（GPT 开发交接版）

> 文档定位：对照架构规划 [legion_rust_v1_2.md](legion_rust_v1_2.md)、界面规划 [legion_rust_ui.md](legion_rust_ui.md) 及本机实测接口手册 [hardware_interfaces_82wm.md](../hardware/hardware_interfaces_82wm.md)，给出当前工程的精确完成度盘点、逐项差距清单，以及可直接交给 AI / 开发者按序落地的分阶段实施计划（WP1–WP6）。  
> 基准日期：2026-12-15  
> 验证真机：Lenovo Legion R9000P ARX8（Machine Type `82WM`，BIOS `LPCN65WW`，Ryzen 9 7945HX + RTX 4060 Laptop，内屏 `CSO161B` 240Hz HDR，ITE 8910 白光键盘）

---

## 0. 给执行者（GPT）的强制工程约束

在修改任何代码前，**必须严格遵守以下红线**：

1. **禁止恢复用户已明确删除的 UI 组件**（见 [task_plan.md](../../task_plan.md) 与 [findings.md](../../findings.md)）：
   - **不恢复**首页的手动独显采样按钮；
   - **不恢复**实时监控表格 / 趋势折线图 / 暂停刷新 / CSV 导出（`live_table.slint` 已删）；
   - **不恢复**首页剩余电量卡片。
2. **轻量化与零独显唤醒原则**：
   - `legion-ui` 保持 Slint `winit + software` 渲染器（见 `crates/legion-ui/src/window.rs`），不引入重型图形依赖；
   - 电池页等非显卡/首页视图使用被动订阅（`SubscribePassive` / `poll_gpu = false`），**严禁在非首页/非显卡页触发 NVAPI 查询**；
   - 严禁高频 WMI 轮询（WMI 仅用于低频控制、按需温度/风扇采样与事件监听）。
3. **零自研内核驱动与默认安全**：
   - 仅使用 Windows 原生 API、NVAPI、USB HID 与联想官方签名驱动（`root\WMI` / `\\.\EnergyDrv`）；
   - 严禁“试写寄存器”式探测；所有硬件写入必须做能力检查、动态范围校验、AC/冲突校验与**写后回读确认**；
   - **保留官方 `Fn` 热键共存**：不要在未征得用户同意时强行禁用 `LenovoFnAndFunctionKeys`。
4. **协议向后兼容与离线构建**：
   - 扩展 `legion-common` 中的 `Snapshot`、`AdvancedState`、`BatteryHealth`、`MachineInformation` 等结构体时，**所有新字段必须加 `#[serde(default, skip_serializing_if = "Option::is_none")]`**（或 `#[serde(default)]`），兼容旧版 Agent；
   - 工作区已配置 `.cargo-cache` 离线依赖，**尽量复用现有 `windows-sys`、`wmi`、`hidapi`、`tokio`、`serde`、`toml`、`slint`**，避免随意引入新 Crate 破坏离线构建（托盘图标优先直接用 `windows-sys` `Shell_NotifyIconW` 实现）。
5. **构建与真机验收纪律**：
   - 若本机已有正在运行的管理员 `LegionAgent.exe` 占用 `target/debug` 或 `target/verify-p3`，编译验收请使用 `--target-dir target/dev-next` 隔离构建，不要强杀用户现有 Agent；
   - 每次修改后必须通过：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`；
   - 真机写测试必须先记录原值、执行写入与回读、最后恢复原值。

---

## 1. 当前工程与规划完成差异总览

### 1.1 架构层完成度（对照 `legion_rust_v1_2.md`）

| 架构模块 / 能力 | 规划要求 | 当前代码状态 | 差距级别 |
|---|---|---|---|
| Cargo Workspace 分层（3 App + 10 Crate） | 清晰单向依赖、单线程 Tokio + 独立 WMI COM Actor + Named Pipe DACL | **已完成**（全 13 个工程均已成型并有 21+ 单元测试） | 已达标 |
| `MachineInformation` & 能力指纹缓存 | 机型前缀 + 结构化 BIOS + `LENOVO_CAPABILITY_DATA_00` / FeatureMask 缓存 | `LENOVO_OTHER_METHOD.Get_Legion_Device_Support_Feature` 在 82WM 不存在，导致 `firmware_feature_mask` 恒为 `null`，缓存未生效 | **P0 缺陷** |
| `CompositeFeature` 自动回退抽象 | 跨代际硬件开关按优先级自动回退 | 仅电池养护 1 项接入 `CompositeFeature`；其余开关均未接入 | **P1 扩展** |
| `GodMode` V1/V2 控制器 | V2 按 `CapabilityID` 动态读写功耗/温墙 + 10 点风扇曲线写入 + 风扇全速 | **存在严重 Bug**：`tuning.rs` 读写 `Get/SetFeatureValue` 漏掉 `& 0xFFFF00FF` 掩码，导致 82WM 返回 `limits: []` 并误判为 `V1`；缺少温度墙、风扇曲线写回与全速开关 | **P0 缺陷** |
| `legion-device` 内部模块化 | 拆分为 `detection/`、`features/`、`controllers/`、`quirks.rs` | 目前逻辑全部堆在 `crates/legion-device/src/hardware.rs`（563 行），继续堆新功能将难以维护 | **P1 重构** |
| `EnergyDrv` IOCTL 通道 | 养护、快充、关机 USB、翻盖开机、Fn 锁、白光键盘、电池温度、夜间充电 | 已实现养护、快充、白光键盘；**缺失**关机 USB（`0x831020E8`）、Fn 锁（`0x831020E8`）、夜间充电（`0x83102150`）、电池温度/日期（`0x83102138`） | **P1 补齐** |
| `DisplayService` & `GpuService` | 混合/独显/纯核显切换、独显进程与重启、刷新率、亮度、HDR、OD | 已实现混合/独显、主屏刷新率、内屏亮度；**缺失**纯核显/自动混合（`iGPU Mode`）、独显进程与重启、HDR、OD、虚拟屏过滤 | **P1 补齐** |
| `KeyboardService` & 外设锁 | 白光/4区RGB/Spectrum、Fn 锁、Win 键锁、触控板锁 | 已实现白光（真机通过）、4 区静态色、Spectrum 亮度；**缺失** Fn 锁、Win 键锁、触控板锁（Spectrum 单键效果为 P3） | **P1 补齐** |
| `ConflictService` | 检测并一键禁用/恢复原版联想控制服务（Vantage / Legion Zone 等） | 仅检测 3 个服务名（漏检本机运行中的 `ImControllerService`、`LenovoFnAndFunctionKeys`、`GAService`、`LenovoLighting*`），且 UI 只能打开 `services.msc`，无法一键禁用/恢复 | **P2 补齐** |
| 系统托盘与进程生命周期 | Agent 托盘常驻；关闭 UI 窗口释放 `LegionUI.exe` 进程内存 | **缺失托盘**；当前 `window.rs` 点关闭仅 `HideWindow`，进程未退出且无法从托盘唤回 | **P2 补齐** |
| 自启与静默管理员提权 | Windows 任务计划程序（最高权限触发器）静默拉起 `LegionAgent.exe` | 当前 `config.rs` 仅写 `HKCU\...\Run` 启动普通权限 `LegionUI.exe`，未实现任务计划程序自启 | **P2 补齐** |
| 自动化调度持久化与热键监听 | 规则跨重启持久化；监听电源、进程、休眠唤醒、`Fn+Q`、`Fn+R` | 自动化引擎、仲裁租约、UI 编辑器、TOML 导出已完成，但**重启后不自动持久加载**；热键仅监听 `Fn+Q`（`THERMAL_MODE_EVENT`），未监听 `LENOVO_UTILITY_EVENT`（`Fn+R` 等） | **P2 补齐** |
| Lua 插件系统 & Quirks | 沙箱 Lua + 热启停/重载 + 日志 + TOML Quirks | **基本完成**（仅 Quirks 禁用枚举需随新功能同步扩充） | 已达标 |

### 1.2 八大页面逐页差距（对照 `legion_rust_ui.md` 与用户删减确认）

| 页面 | 当前已有 | 剩余缺口（需补齐） |
|---|---|---|
| **1. 性能总览** (`dashboard.slint`) | CPU/GPU 温度+利用率+频率、双风扇转速、模式切换（安静/均衡/野兽/自定义）、状态徽章 | 修复 V2 自定义模式识别后，82WM 首页将自动显示「自定义」模式入口；可选补充主板温度/状态徽章（不恢复已删组件） |
| **2. 自定义模式** (`performance.slint`) | 功耗滑块（PL1/PL2/TGP）、预设保存/应用/删除、只读固件风扇曲线图 | ① 修复 82WM V2 功耗读取（解锁 PL1/PL2/Peak/CrossLoad/cTGP/Boost 等）；② 新增 **CPU/GPU 温度墙滑块**（区分 `W` / `°C` 单位）；③ 将风扇曲线升级为 **可编辑 10 点曲线 + 写回固件 + 恢复默认 + 风扇全速开关**；④ 预设支持保存全部功耗/温墙/风扇曲线 |
| **3. 显卡与显示** (`gpu.slint`) | 混合/独显直连切换（带重启提示）、主屏刷新率按钮、内屏亮度只读提示 | ① 新增 **混合-纯核显 / 混合-自动**（`iGPU Mode`）支持；② 新增 **独显状态、活跃占用进程列表与一键重启独显驱动**；③ 新增 **HDR 开关**（锁定真实内屏过滤虚拟屏）；④ 新增 **OD 屏幕超频开关**；⑤ 内屏亮度面板补充直接滑块调节 |
| **4. 电池与电源** (`battery.slint`) | 电池健康度/满充/设计/循环/功率、养护模式、快充模式 | ① 电池状态补充 **电池温度、出厂日期、首用日期**（`EnergyDrv 0x83102138`）；② 新增 **关机 USB 供电（Always-On USB：关/休眠供电/始终供电）**；③ 新增 **夜间充电（Battery Night Charge）**；④ 新增 **翻盖开机（Flip to Start）** |
| **5. 键盘与外设** (`keyboard.slint`) | 白光背光（0/1/2 档真机已验）、4 区 RGB 静态色、Spectrum 亮度 | ① 新增 **Fn 锁开关**；② 新增 **Win 键锁开关**；③ 新增 **触控板锁开关**（Precision Touchpad 优先 + WMI 回退）；（Spectrum 单键效果列为 P3 可选） |
| **6. 自动化调度** (`automation.slint`) | 规则列表、启停/排序、触发器编辑、动作链编辑、实时应用、TOML 导出 | ① 规则应用后**自动持久化到默认配置文件**，Agent 重启自动恢复；② 动作选项补充新能力（如 HDR、OD、关机 USB、Win 键锁等按能力暴露） |
| **7. 插件与扩展** (`plugins.slint`) | 插件列表、启停/重载、权限、生效 Quirks、独立运行日志页签 | 基本完成，随新功能同步更新 `Quirks` 可禁用能力项即可 |
| **8. 设置与诊断** (`settings.slint`) | 三态主题、驱动状态、脱敏 JSON 导出、打开 `services.msc`、UI 注册表自启 | ① **原版冲突服务管理面板**（按套件显示状态 + 一键禁用/恢复）；② **任务计划程序静默管理员自启 Agent** 开关；③ 托盘常驻与关闭退出 UI 行为联动；④ 语言切换（P3 低优） |

---

## 2. 分阶段完善实施计划（可直接按 WP 顺序交由 GPT 执行）

> **执行建议**：每次交给 GPT 执行 **1 个 WP**（或 1 个子任务），每个 WP 均自包含、可独立编译测试、可在 `--mock` 与 82WM 真机上逐项验收，避免一次性改动过大引入回归。

---

### WP1（P0）：打通 82WM GodMode V2、温度墙、能力探测与自定义风扇曲线

**目标**：修复 `tuning.rs` 掩码 Bug 与 `LENOVO_CAPABILITY_DATA_00` 探测缺失，在 82WM 真机上完整解锁 V2 功耗、CPU/GPU 温度墙、10 点风扇曲线写回与风扇全速，同时顺手完成 `legion-device` 轻度模块化拆分。

#### 1. 必改文件与精确设计

- **`crates/legion-hal/src/backends/wmi.rs`**
  - 新增 `LENOVO_CAPABILITY_DATA_00` 读取（`SELECT * FROM LENOVO_CAPABILITY_DATA_00`，收集 `IDs: u32` 列表到 `FirmwareProbe::capabilities: Vec<u32>`）。
  - 探测顺序：优先读 `LENOVO_CAPABILITY_DATA_00`；若不支持再回退调用 `Get_Legion_Device_Support_Feature` 获取旧 `feature_mask`。
  - 扩展 `ThermalReadings` 可选读取主板温度 `0x0501_0000`（`MotherboardCurrentTemperature`）。
- **`crates/legion-hal/src/backends/wmi/tuning.rs`**（参考 [hardware_interfaces_82wm.md §4.3–§4.5](../hardware/hardware_interfaces_82wm.md)）
  - **修复核心 Bug**：定义 `const CAPABILITY_ID_MASK: u32 = 0xFFFF_00FF;`。
    - 查询范围时在 `LENOVO_CAPABILITY_DATA_01` 中按完整 ID（如 `0x0102_FF00`）匹配；
    - 调用 `LENOVO_OTHER_METHOD.GetFeatureValue` / `SetFeatureValue` 时**必须传 `id & CAPABILITY_ID_MASK`**（如 `0x0102_0000`）！
  - **离散步进支持**：读取 `LENOVO_DISCRETE_DATA`（`IDs: u32, Value: u32`）；当 `CAPABILITY_DATA_01` 中 `Step == 0` 时，若该 `IDs` 存在离散值列表，则以离散值作为合法集合；若 `Step == 0` 且无离散值则跳过该能力（避免过滤掉合法项或放行 82WM 上 `Cap=0` 的 `APUsPPT`/`PL2Tau`）。
  - **扩展 `PowerLimit` 枚举**（在 `crates/legion-common/src/lib.rs` 中）：
    - 保留现有 `CpuPl1` (`0x0102_FF00`)、`CpuPl2` (`0x0101_FF00`)、`GpuTgp` (`0x0202_FF00`)；
    - 新增 `CpuPeak` (`0x0103_FF00`)、`CpuCrossLoad` (`0x0106_FF00`)、`CpuTempLimit` (`0x0104_FF00`)、`GpuBoost` (`0x0201_FF00`)、`GpuTempLimit` (`0x0203_FF00`)、`GpuTppOffset` (`0x0204_FF00`)、`GpuToCpuBoost` (`0x020B_FF00`)；
    - 为 `PowerLimit` 添加 `unit()` 方法（温墙返回 `"°C"`，功耗返回 `"W"`），并在 `LimitState` 校验中保留 `CpuPl1 <= CpuPl2`（若两者同时存在）以及 `CpuPl2 <= CpuPeak`（若存在）约束。
    - 保留 `LimitState.steps: Vec<u32>`（`#[serde(default, skip_serializing_if = "Vec::is_empty")]`）兼容离散步进。
  - **自定义 10 点风扇曲线写回 + 风扇全速**：
    - `fan_full_speed() -> Result<bool, HalError>` / `set_fan_full_speed(enabled: bool)`：调用 `LENOVO_OTHER_METHOD.Get/SetFeatureValue(0x0402_0000)`；
    - `set_fan_table(levels: [u16; 10]) -> Result<(), HalError>`：
      1. 校验处于 Custom 模式（`255`）且已插电，且每个点满足安全下限 `MIN_FAN_TABLE = [1, 1, 1, 1, 1, 1, 1, 1, 3, 5]`、上限 `10` 且单调非递减（或按固件允许范围）；
      2. 若 `FanFullSpeed == true`，先设为 `0`；
      3. 构造 64 字节小端负载：`FSTM=1u8, FSID=0u8, FSTL=10u32, FSS0..FSS9: [u16; 10], 零填充至 64B`；
      4. 调用 `LENOVO_FAN_METHOD.Fan_Set_Table(FanTable: Variant::Array(UI1))`；
      5. 间隔 `100ms` 连续两次调用 `LENOVO_FAN_METHOD.Fan_Get_Table(FanID: 1u8, SensorID: 1u8)` 回读校验前 10 项与目标一致（最多重试 3 次，与 LLT `SetFanTableWithVerifyAsync` 一致）。
    - 读取当前生效风扇档位 `fan_table() -> Result<[u16; 10], HalError>`（通过 `Fan_Get_Table(1, 1)`）。
- **`crates/legion-common/src/lib.rs`、`crates/legion-protocol/src/lib.rs`、`crates/legion-service/src/presets.rs` & `arbitration.rs`**
  - `CustomPower` 新增 `#[serde(default)] pub fan_full_speed: Option<bool>` 与 `#[serde(default)] pub fan_table: Option<[u16; 10]>`。
  - `AdvancedAction` 新增 `FanFullSpeed { enabled: bool }`、`FanTable { levels: [u16; 10] }`、`ResetFanTable`（恢复 `[1,2,3,4,5,6,7,8,9,10]`）。
  - `presets::plan` 解除 `changes.len() > 3` 硬编码限制，按扩展后的 `PowerLimit` 集合规划写入顺序（PL2 升先于 PL1，PL1 降先于 PL2，其余项顺序写入，任意失败自动逆序回滚）。
  - `arbitration.rs` 将 `FanFullSpeed` / `FanTable` 归入 `Resource::Performance`（或新增 `Resource::Thermal`）。
- **`crates/legion-device/src/` 轻度模块化拆分**
  - 将 `hardware.rs` 拆分为 `detection.rs`（`MachineInformation` + `cache` 适配 `capabilities`）、`features/`（`CompositeFeature` 与各开关实现）、`controllers/godmode.rs`（V1/V2 路由与恢复重放）、`hardware.rs`（顶层聚合）。
- **`crates/legion-ui/` & `apps/legion-cli/src/main.rs`**
  - `PowerControl` 增加 `unit: string`（`"W"` 或 `"°C"`），将温度墙与功耗在 `performance.slint` 分组显示；
  - `fan_curve.slint` 升级为可编辑 10 点档位控件（每点支持 `+`/`-` 或滑块调整 `min[i]..=10`，实时重绘折线预览，提供「应用曲线」「恢复默认」「风扇全速」按钮，仅 Custom 模式下可写）；
  - CLI 扩展 `power-limit` 参数名（`pl1|pl2|peak|cross|cpu-temp|tgp|gpu-boost|gpu-temp|gpu-tpp|gpu-to-cpu`）、新增 `fan-full-speed on|off`、`fan-table 1,2,3,4,5,6,7,8,9,10`。

#### 2. 验收标准
- 单元测试：覆盖 `0xFFFF_00FF` 掩码转换、离散步进校验、64 字节 `FanTable` 序列化、最小风扇表边界拒绝、多于 3 项的预设排序与失败回滚。
- Mock 验收：`LegionUI --mock` 自定义页完整展示功耗滑块、温墙滑块、10 点风扇曲线编辑与全速切换。
- **82WM 真机验收（管理员权限）**：
  - `LegionAgent --probe` 报告 `custom_power.version == "v2"` 且 `limits` 非空（读出 PL1 `50–115W`、PL2 `60–130W`、CPU 温墙 `85–100°C`、GPU cTGP `55–120W`、GPU 温墙 `75–87°C` 等）；
  - 切入 Custom 模式后，单项功耗修改 + 回读 + 恢复默认，以及风扇表写回 + `Fan_Get_Table` 回读 + 恢复默认，最后切回 Balanced。

---

### WP2（P1）：电池与电源能力补齐（关机 USB、夜间充电、翻盖开机、电池温度）

**目标**：完整补齐 [legion_rust_ui.md](legion_rust_ui.md)「4. 电池与电源」全部硬件能力，全部采用 `CompositeFeature` 或 `EnergyDrv` 原生接口。

#### 1. 必改文件与精确设计

- **`crates/legion-hal/src/backends/energy_drv/`**（参考 [hardware_interfaces_82wm.md §5](../hardware/hardware_interfaces_82wm.md)）
  - 拆分出 `energy_drv/battery.rs` 与 `energy_drv/settings.rs`：
  - **电池温度与日期（`0x83102138`）**：
    - 输入 `index: u32` 遍历 `0..3`，输出 84 字节缓冲，接受驱动返回长度 `>= 20`（实机返回 `83` 字节！）；
    - 按小端解析偏移 `14..16` 为 `temp_raw: u16`（跳过 `0` / `0xFFFF`），`temp_c_tenths = ((temp_raw as i32) - 2732)` 或 `f32 = (temp_raw as f32 - 2731.6) / 10.0`（保留 0.1°C 精度，如 `temp_deci_c: Option<i16>`）；
    - 解析偏移 `16..18` `ManufactureDate` 与 `18..20` `FirstUseDate`（DOS 日期位域 `y=(s>>9)+1980, m=(s>>5)&15, d=s&31`，仅接受合法日期 2018–2035）。
  - **夜间充电（`0x83102150`）**：
    - 读：输入 `0x11u32`，校验 `out & 1 != 0` 才算支持，状态为 `(out >> 4) & 1 != 0`；
    - 写：On 发送 `0x8000_0012u32`，Off 发送 `0x0000_0012u32`，随后循环回读确认。
  - **关机 USB 供电 Always-On USB（`0x831020E8`）**：
    - 枚举 `AlwaysOnUsbMode { Off, OnWhenSleeping, OnAlways }`；
    - 读：输入 `0x02u32`，对返回值做 `out.swap_bytes()`：`bit 31 == 0` → `Off`；`bit 31 == 1 && bit 23 == 0` → `OnWhenSleeping`；`bit 31 == 1 && bit 23 == 1` → `OnAlways`；
    - 写：按顺序发送两条 DWORD 指令：`Off = [0x0B, 0x12]`、`OnWhenSleeping = [0x0A, 0x12]`、`OnAlways = [0x0A, 0x13]`，写后回读确认。
- **翻盖开机 Flip to Start（`CompositeFeature<bool>`）**：
  - 实现 1（优先，WMI）：`CapabilityID::FlipToStart = 0x0003_0000`（先在 `LENOVO_CAPABILITY_DATA_00` 或 `GetFeatureValue(0x0003_0000)` 确认支持，读写 `0`/`1` + 回读）；
  - 实现 2（回退，UEFI）：新建 `crates/legion-hal/src/backends/uefi.rs`，封装 `AdjustTokenPrivileges` 申请 `SeSystemEnvironmentPrivilege` + `GetFirmwareEnvironmentVariableW` / `SetFirmwareEnvironmentVariableW`（GUID `{D743491E-F484-4952-A87D-8D5DD189B70C}`，名称 `FBSWIF`，4 字节 `[en, 0, 0, 0]`）。无权限时返回 `AccessDenied` / `Unsupported`，不得崩溃。
- **协议、服务、CLI 与 UI**：
  - `BatteryHealth` 新增 `temp_deci_c: Option<i16>`、`manufacture_date: Option<String>`、`first_use_date: Option<String>`；
  - `AdvancedState` 新增 `always_on_usb: Option<AlwaysOnUsbMode>`、`battery_night_charge: Option<bool>`、`flip_to_start: Option<bool>`；
  - `AdvancedAction` 新增对应写入变体；`Quirks::Feature` 同步新增对应可禁用项；
  - `battery.slint` 在健康卡片中展示电池温度/出厂日期/首用日期，下方按能力动态渲染「关机 USB 供电」（三态按钮）、「夜间充电」、「翻盖开机」卡片；
  - CLI 增加 `always-on-usb off|sleep|always`、`night-charge on|off`、`flip-to-start on|off`。

#### 2. 验收标准
- 单元测试：覆盖 `0x831020E8` 字节反转解码、`0x83102150` 位域解码、`0x83102138` 83 字节样本（`2970 -> 23.8°C`, `0x578B -> 2023-12-11`）解析、`CompositeFeature` WMI→UEFI 回退测试。
- **82WM 真机验收**：只读确认电池温度约 20–40°C、夜间充电支持、Always-On USB 读取正常；执行 Always-On USB 与夜间充电写入+回读+恢复原值；**确认打开电池页时独显不触发 NVAPI 采样**。

---

### WP3（P1）：显卡与显示能力补齐（HDR、OD、纯核显/自动混合、独显进程与重置、内屏精确过滤）

**目标**：补齐 [legion_rust_ui.md](legion_rust_ui.md)「3. 显卡与显示」页面全部硬件能力，并消除虚拟显示器干扰。

#### 1. 必改文件与精确设计

- **`crates/legion-hal/src/backends/display.rs`**（参考 [hardware_interfaces_82wm.md §7.1](../hardware/hardware_interfaces_82wm.md)）
  - 使用 Win32 CCD API（`GetDisplayConfigBufferSizes` + `QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS)` + `DisplayConfigGetDeviceInfo`）：
    - 遍历活动路径，取 `DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME (2)`，优先选中 `outputTechnology` 为 `DISPLAYPORT_EMBEDDED (0x0B)` / `LVDS (0x06)` / `INTERNAL (0x8000_0000)` 的真实内屏（过滤 `OrayIddDriver` 与 `GameViewer` 等虚拟显示器），并取其 GDI 设备名（`GET_SOURCE_NAME = 1`）供 `EnumDisplaySettingsW` / `ChangeDisplaySettingsWEx` 使用；找不到内屏时再回退主屏 `NULL`。
  - **HDR 读写**：
    - 读：`DisplayConfigGetDeviceInfo(GET_ADVANCED_COLOR_INFO = 9)`，判断 `advancedColorSupported (bit 0) && !advancedColorForceDisabled (bit 3)`，状态为 `advancedColorEnabled (bit 1)`；
    - 写：`DisplayConfigSetDeviceInfo(SET_ADVANCED_COLOR_STATE = 10)`，切换后按 LLT 做法重新确认/恢复当前刷新率，并回读 HDR 状态确认。
- **屏幕超频 OverDrive / OD（`CompositeFeature<bool>`）**：
  - 实现 1（优先）：WMI `LENOVO_OTHER_METHOD` `CapabilityID::OverDrive = 0x001A_0000`（先查 `CAPABILITY_DATA_00`）；
  - 实现 2（回退）：`LENOVO_GAMEZONE_DATA.IsSupportOD / GetODStatus / SetODStatus`。
- **显卡模式扩展（混合 / 独显直连 / 纯核显 / 自动混合）**：
  - 扩展 `GraphicsMode` 枚举：`Hybrid`、`HybridIGpuOnly`、`HybridAuto`、`Discrete`（保持 `hybrid`/`discrete` 序列化名称不变以兼容旧客户端！）；
  - 参考 LLT `HybridModeFeature.cs`：组合 `GSync`（`IsSupportGSync / GetGSyncStatus / SetGSyncStatus`）与 `IGPUMode`（`CompositeFeature`：优先 `CapabilityID::IGPUMode = 0x0001_0000` + 校验 `IGPUModeChangeStatus = 0x000F_0000`，回退 `LENOVO_GAMEZONE_DATA.IsSupportIGPUMode / GetIGPUModeStatus / SetIGPUModeStatus`）；
  - 切换 `GSync`（独显↔混合）时标记 `requires_reboot = true` 提示重启；混合内子模式（`Hybrid` ↔ `HybridIGpuOnly` ↔ `HybridAuto`）无需重启，切入 `HybridIGpuOnly` 时按 LLT `DGPUNotify` 通知固件并处理 dGPU 忙碌报错（`HalError::Conflict`）。
- **独显活跃状态、占用进程监控与一键重启独显驱动（`crates/legion-hal/src/backends/nvapi.rs` + `gpu.rs`）**：
  - 扩展 `NvApi`（严格按需查询，仅在 `Gpu` 页面或 `Dashboard` 订阅时查询，且优先检测 GC6/未供电状态避免唤醒已休眠 dGPU）：
    - 枚举独显活跃进程 PID + 进程名（`NvAPI_GPU_QueryActiveApps` / 回退 DXGI/NVML 或进程名解析）；
    - 获取独显 `PNPDeviceID`（匹配 `PCI\VEN_10DE&DEV_...`）与显示连接状态，映射为 `GpuRuntimeState { MonitorConnected, Active, Inactive, PoweredOff, Unavailable }`；
  - 新增 `AdvancedAction::RestartDiscreteGpu`：仅当 `GpuRuntimeState` 为 `Active` 或 `Inactive`（非 `MonitorConnected` 独显直连状态！）时，在管理员 Agent 侧调用 `pnputil.exe /restart-device "<PNPDeviceID>"`（显式校验 PNPDeviceID 格式防止命令注入）。
- **UI（`gpu.slint` & `window.rs`）与 CLI**：
  - `window.rs` 中将 `Page::Gpu` 纳入独显监控需求（`Demand::Gpu` 或复用带 GPU 采样），离开显卡页立即停止；
  - `gpu.slint` 按能力渲染：显卡工作模式（带重启提示/二步确认）、独显状态与占用进程列表 + 「重启独显驱动」按钮（仅混合模式且未连外接/内屏时可用）、主屏刷新率、HDR 开关、OD 开关、内屏亮度滑块（不仅只读，可直接在页面调节）；
  - CLI 增加 `hdr on|off`、`overdrive on|off`、`graphics-mode hybrid|hybrid-igpu|hybrid-auto|discrete`、`gpu-restart`。

#### 2. 验收标准
- 单元测试：覆盖 HDR 状态位解析、`GraphicsMode` 与 `(GSync, IGPUMode)` 双向编解码、PNPDeviceID 白名单校验、虚拟屏过滤逻辑。
- **82WM 真机验收**：
  - 确认识别真实内屏 `CSO161B` 且过滤虚拟屏；
  - 真机验证 HDR 开→回读→关恢复（保持 240Hz 不变）；
  - 真机只读验证独显直连下的 `MonitorConnected` 状态与进程读取，确认独显直连下禁止执行「重启独显驱动」；
  - 真机验证管理员下 OD 与 iGPU Mode 探测结果（不支持则自动隐藏，支持则做回读测试并恢复）。

---

### WP4（P1）：键盘与外设锁补齐（Fn 锁、Win 键锁、触控板锁）

**目标**：补齐 [legion_rust_ui.md](legion_rust_ui.md)「5. 键盘与外设」剩余全部锁开关，确保与原厂 `Fn` 热键共存。

#### 1. 必改文件与精确设计

- **Fn 锁（`EnergyDrv 0x831020E8`）**：
  - 读：输入 `0x02u32`，读原值 `bit 10`（`out & (1 << 10) != 0`）；
  - 写：On 发送 `0x0Eu32`，Off 发送 `0x0Fu32`，随后回读确认；
  - 注意极性规则（参考 LLT `FnLockFeature.cs`）：Legion 系列与 LOQ 直接透传，非 Legion/LOQ 机型（如部分 IdeaPad/ThinkBook）需反相，可在 `MachineInformation` 中标记 `is_legion`。
- **Win 键锁（WMI `LENOVO_GAMEZONE_DATA`）**：
  - 探测：`IsSupportDisableWinKey() > 0`；
  - 读/写：`GetWinKeyStatus()` / `SetWinKeyStatus(Data: 0 | 1)` + 回读确认；
  - 在 `wmi.rs` 事件循环中补充订阅 `LENOVO_GAMEZONE_KEYLOCK_STATUS_EVENT`，物理热键切换 Win 锁时同步刷新状态。
- **触控板锁（`CompositeFeature<bool>`）**：
  - 实现 1（优先，Precision Touchpad，82WM 适用）：
    - 探测：`LENOVO_UTILITY_DATA.GetIfSupportOrVersion(datatype = 0x12) >= 0x18` **且** `HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\PrecisionTouchPad\Status\Enabled` 存在；
    - 读：注册表 `Enabled == 0` 表示已锁定（`true`），`!= 0` 表示未锁定（`false`）；
    - 写：当目标状态与当前状态不同时，通过 `SendInput` 发送 `Ctrl + LWin + F24`（`VK_CONTROL=0x11, VK_LWIN=0x5B, VK_F24=0x87`）按下并释放，随后轮询注册表回读确认。
    - 注意：如果 `LegionAgent.exe` 以管理员身份在交互式用户会话运行，`HKCU` 与当前桌面会话一致；需确认 `SendInput` 注入成功且状态回读一致，否则返回明确错误。
  - 实现 2（回退，GameZone WMI）：
    - `LENOVO_GAMEZONE_DATA.IsSupportDisableTP / GetTPStatus / SetTPStatus`。
- **协议、仲裁、UI（`keyboard.slint`）与 CLI**：
  - `AdvancedState` 新增 `fn_lock: Option<bool>`、`win_key_lock: Option<bool>`、`touchpad_lock: Option<bool>`；
  - `AdvancedAction` 新增对应控制项，归入 `Resource::Keyboard`（或独立外设资源）；
  - `keyboard.slint` 在背光卡片下方按能力渲染「快捷键与外设锁」面板（Fn 锁 / Win 键锁 / 触控板锁），侧栏 `keyboard` 入口可见性条件扩大为「有任意键盘背光或任意外设锁支持」；
  - CLI 增加 `fn-lock on|off`、`win-lock on|off`、`touchpad-lock on|off`。

#### 2. 验收标准
- 单元测试：覆盖 Fn 锁位域解码、PrecisionTouchpad 注册表状态映射、`CompositeFeature` 回退顺序、侧栏可见性 UI 回归测试。
- **82WM 真机验收**：
  - Fn 锁：读初始值 → 切换 → 回读 → 恢复原值；
  - Win 键锁：管理员 Agent 下验证探测、切换、回读与恢复；
  - 触控板锁：验证读初始状态、切换锁定、回读并立刻恢复启用；
  - 确认 `Fn+Space` 白光热键依旧正常共存。

---

### WP5（P2）：设置与诊断完善（冲突服务管理、任务计划程序自启、托盘常驻与自动化持久化）

**目标**：打通 [legion_rust_v1_2.md](legion_rust_v1_2.md) 第 7 节（进程/权限/托盘/自启）、第 4.3 节（`ConflictService`）与第 8 节（自动化持久化和 `Fn+R` 热键监听），实现真正可用的日常替代体验。

#### 1. 必改文件与精确设计

- **`ConflictService` 扩展与一键禁用/恢复**（参考 [hardware_interfaces_82wm.md §8](../hardware/hardware_interfaces_82wm.md)）：
  - 在 `legion-common` 定义 `ConflictSuiteStatus { suite: ConflictSuite, display_name: String, running_services: Vec<String>, running_processes: Vec<String>, installed: bool, active: bool }`；
  - 覆盖 4 套联想组件（服务名 + 进程名对齐 LLT `SoftwareDisabler`）：
    - **Vantage**：`LenovoVantageService`、`ImControllerService`（进程 `LenovoVantage`、`Lenovo.Modern.ImController`、`BGHelper` 等）
    - **Legion Zone**：`LZService`、`StreamingService`、`LenovoLightingService`（进程 `LegionZone`、`LZService`、`LZAgent`、`LZMain`、`LZTray`、`LenovoLighting` 等）
    - **Legion Space**：`DAService`（进程 `LegionSpace`、`LSDaemon` 等）
    - **Lenovo Hotkeys (FnKeys)**：`LenovoFnAndFunctionKeys`（进程 `LenovoUtilityService`、`LenovoUtilityUI`、`LenovoSmartKey`）—— **默认标记为可选/信息提示，不阻塞硬件写入**（避免强迫用户禁用官方 `Fn` 热键），仅 Vantage / Legion Zone / Legion Space 阻塞硬件写入！
  - 在管理员 Agent 新增受控 RPC `Call::ManageConflictSuite { suite, disable: bool }`：
    - 仅允许操作白名单内的联想服务名与进程名，通过 Win32 SCM API（`OpenSCManagerW` / `OpenServiceW` / `ControlService(STOP)` / `ChangeServiceConfigW(SERVICE_DISABLED / SERVICE_AUTO_START)`）停用/恢复，并结束对应白名单进程；
    - UI `settings.slint` 展示各套件实时状态，并提供「一键禁用」/「恢复服务」按钮（替代或补充现有「打开服务」按钮）。
- **Windows 任务计划程序静默管理员自启 Agent**：
  - 新增 `crates/legion-hal/src/backends/autostart.rs`（管理员 Agent 侧）：
    - 管理名为 `\LegionRust\LegionAgent` 的计划任务（当前登录用户 Logon Trigger、`RunLevel = Highest`、电池下也允许启动 `DisallowStartIfOnBatteries = false`、`ExecutionTimeLimit = PT0S`，指向当前 `LegionAgent.exe` 绝对路径）；
    - 新增 RPC `Call::GetAgentAutostart`（或纳入 `Snapshot.machine`）与 `Call::SetAgentAutostart { enabled: bool }`；
    - UI `settings.slint` 区分展示「后台服务管理员自启（任务计划程序）」与「登录时打开控制界面」。
- **系统托盘与 UI 进程关闭即释放（`Shell_NotifyIconW` 零新增外部依赖）**：
  - 在 `apps/legion-agent/src/tray.rs`（用户会话管理员进程内独立消息线程）使用 `windows-sys` `Shell_NotifyIconW` 创建托盘图标：
    - 左键双击/单击：检测或拉起同目录 `LegionUI.exe`（若已打开则前置激活，**注意以当前普通用户令牌或直接复用用户桌面启动，避免把 UI 提权为管理员**——可用 `explorer.exe` / Shell 降权或保持分离）；
    - 右键弹出原生 `TrackPopupMenu`：打开主界面、切换安静/均衡/野兽模式、电池养护开关、退出 Agent。
  - 修改 `crates/legion-ui/src/window.rs`：`on_close_requested` 改为 `CloseRequestResponse::HideWindow` 仅在无托盘时保留，或**直接关闭退出进程释放 UI 内存**（满足 `legion_rust_v1_2.md` §1“关闭 UI 后释放界面进程”目标！）。
- **自动化规则跨重启持久化**：
  - Agent 默认持久化路径：`%LOCALAPPDATA%\LegionRust\automation.toml`（通过 `SHGetKnownFolderPath(FOLDERID_LocalAppData)` 获取）；
  - 启动时若未指定 `--automation FILE` 且默认文件存在，自动加载；`Call::ReplaceAutomation` 校验通过后原子写入（先写 `.tmp` 再 `rename`）到默认文件。
- **WMI `LENOVO_UTILITY_EVENT` 热键监听**：
  - 在 `crates/legion-hal/src/backends/wmi.rs` 增加 `SELECT * FROM LENOVO_UTILITY_EVENT` 订阅，解码 `PressTypeDataVal`：
    - `16` / `0x0041002A`（`Fn+R`）：当 `LenovoFnAndFunctionKeys` 已禁用时，触发轮换刷新率；否则仅刷新状态；
    - `2`/`3`（`FnLock`）、`64`/`65`/`66`（`WhiteBacklight`）：触发状态 `refresh()`，立即同步 UI。

#### 2. 验收标准
- 单元测试：冲突服务白名单校验、自动化原子落盘与重读、`LENOVO_UTILITY_EVENT` 键值解码测试。
- 集成/真机验收：
  - 修改自动化规则并重启 Mock Agent，确认规则自动恢复；
  - 管理员 Agent 托盘正常显示，右键切换模式生效，关闭 `LegionUI.exe` 后任务管理器确认 `LegionUI.exe` 进程彻底退出（内存归零），点击托盘可重新拉起；
  - 在设置页测试任务计划程序开关并在 `taskschd.msc` 中核实 `\LegionRust\LegionAgent` 属性，测完按用户偏好保留或关闭。

---

### WP6（P3 可选收尾）：多机型与细节打磨

> 以下条目不影响 82WM 核心体验，放在 WP1–WP5 全部验收通过后再做：

1. **Spectrum 单键 RGB 效果与预设**（`keyboard.rs` + `keyboard.slint`）：补齐 Spectrum 6 组预设切换与基础光效（常亮/呼吸/彩虹波），服务多机型用户。
2. **多语言切换（中文 / English）**：`config.rs` 增加 `Language` 偏好，`legion-ui` 引入轻量多语言文本映射。
3. **社区 Quirks 补充与打包安装器**：补充 LLT `Compatibility.cs` 中已确认的典型 BIOS 缺陷规则（如 `K1CN` GodMode 切出异常、`GKCN < 54` 排除 Lighting WMI），编写 `installer/` 安装/卸载脚本（自动注册任务计划程序与清理）。
4. **AMD PBO / 降压超频只读/可控扩展**（仅当 `GetBIOSOCMode() == 3` 时按需暴露）。

---

## 3. 执行顺序与依赖关系图

```mermaid
flowchart LR
    WP1["WP1 (P0): GodMode V2 修复 + 温墙 + 10点风扇曲线 + Device 拆分"] --> WP2["WP2 (P1): 电池温度/夜间充电/关机USB/翻盖开机"]
    WP1 --> WP3["WP3 (P1): 内屏过滤/HDR/OD/iGPU模式/独显进程与重启"]
    WP1 --> WP4["WP4 (P1): Fn锁/Win键锁/触控板锁"]
    WP2 --> WP5["WP5 (P2): 冲突管理/任务计划自启/系统托盘/自动化持久化/Fn+R"]
    WP3 --> WP5
    WP4 --> WP5
    WP5 --> WP6["WP6 (P3): Spectrum效果/多语言/社区Quirks/打包"]
```

---

## 4. 每次提交（给 GPT 的标准自检清单）

GPT 每完成一个 WP，必须在汇报前执行并确认：

1. `cargo fmt --all -- --check` 通过；
2. `cargo clippy --workspace --all-targets -- -D warnings` 通过；
3. `cargo test --workspace`（若沙盒阻断 Named Pipe，在普通 Windows 权限复测）全部通过；
4. 新增硬件能力同时支持 `--mock`（更新 `MockHardware`）与真机探测（更新 `WindowsHardware` 和 `diagnose::report`）；
5. 更新 [task_plan.md](../../task_plan.md)、[findings.md](../../findings.md)、[progress.md](../../progress.md) 中对应状态，**不修改用户未要求改动的历史设计文档**。
