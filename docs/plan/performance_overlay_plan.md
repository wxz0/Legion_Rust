# Legion Rust 悬浮性能监控（OSD）功能规划与实施手册（GPT 开发交接版）

> **文档定位**：面向 `Legion_Rust` 仓库（3 App + 10 Crate）的完整「桌面/游戏内悬浮性能监控（Performance Overlay / OSD）」架构设计、UI 交互规划与分阶段实施手册，可直接交由 GPT 按工作包（`WP-O1` ~ `WP-O5`）逐步落地。
> **交互参考**：联想 Legion Zone 悬浮性能监控条（横向/竖向样式、自定义监控项、字体大小、屏幕位置、快捷开关）。
> **验证基线**：Windows 11 / Lenovo Legion R9000P ARX8（`82WM`，BIOS `LPCN65WW`，Ryzen 9 7945HX + RTX 4060 Laptop，2560×1600 144 DPI）及 `--mock` 模拟设备。

---

## 0. 给执行者（GPT）的强制工程约束

在修改任何代码前，**必须严格遵守以下红线**（与 [implementation_gap_and_plan.md](implementation_gap_and_plan.md) 和 [game_auto_scheduler_plan.md](game_auto_scheduler_plan.md) 保持一致）：

1. **零游戏进程注入与零自研内核驱动（反作弊安全红线）**：
   - **严禁**向任何游戏进程注入 DLL、Hook DXGI/D3D/Vulkan `Present` 或安装自研内核驱动（避免触发 BattlEye、EAC、Vanguard、VAC 封号风险）；
   - FPS / 1% Low FPS 采集必须使用纯进程外 **Windows ETW（`Microsoft-Windows-DXGI` / `DxgKrnl` Present 事件）**；
   - 悬浮层渲染使用纯 Win32 `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT` + `UpdateLayeredWindow`，零外部图形框架。
2. **零新增第三方 Crate（离线 `.cargo-cache` 红线）**：
   - 工作区使用离线 `.cargo-cache`，**严禁**新增第三方依赖，仅复用现有 `windows-sys`、`tokio`、`serde`、`serde_json`、`toml`、`slint`、`tracing`（如需新增 `windows-sys` feature，仅限已在 `.cargo-cache` 中的标准 Win32 模块如 `Win32_System_Diagnostics_Etw`）。
3. **轻量化与零独显唤醒红线**：
   - 悬浮监控**关闭/隐藏时**：必须完全释放 `SamplingInterest` 订阅并停止 ETW 会话，达到 **0% 额外后台 CPU/WMI/NVAPI 开销**；
   - 悬浮监控**显示但未勾选任何 NVAPI GPU 指标**（GPU 频率/占用率/温度/功耗/显存）时：必须以 `poll_gpu = false` 订阅遥测，**严禁初始化或查询 NVAPI**；
   - 勾选了 GPU 指标时：所有新增的 NVAPI 读取（功耗 W、显存占用 %）必须复用 [gpu.rs](../../crates/legion-hal/src/backends/gpu.rs) 既有的 `PowerDeviceD0` 门控与睡眠态检查，独显在 `D3`/休眠/未知状态时严禁唤醒，界面显示 `--`；
   - 严禁提高 WMI 轮询频率（CPU 温度与双风扇转速继续复用 `LegionService::monitor` 既有的 4 秒节流读取）。
4. **向后兼容、安全边界与 UI 红线**：
   - `legion-common` 现有结构体（`Telemetry`、`Extensions`、`Snapshot`）新增字段**必须**使用 `#[serde(default, skip_serializing_if = "Option::is_none")]`（或 `#[serde(default)]`），保持 IPC `VERSION = 1` 向后兼容；
   - 读写用户配置 `overlay.toml` 必须经由 `interactive_user::as_user` + 防符号链接/重解析点路径校验；
   - **保持左侧栏 8 项整洁**：不新增一级侧栏项；在「性能总览」页内做双页签（`实时概览 | 悬浮监控`），且**严禁恢复已删除的旧首页组件**（手动独显采样按钮、实时监控表格/折线图、首页剩余电量卡片）；
   - `LegionUI.exe` 保持 Slint `winit + software` 渲染器；关闭 UI 窗口后，悬浮监控由后台常驻的 `LegionAgent.exe` 独立维持运行。
5. **构建与验收纪律**：
   - 若本机已有运行中的管理员 `LegionAgent.exe`，开发测试统一使用 `--target-dir target/dev-overlay` 隔离编译，切勿强杀用户运行中的 Agent；
   - 每个 WP 完成后必须通过：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。

---

## 1. 功能需求与指标数据源全盘点

### 1.1 核心功能清单

1. **悬浮监控条（OSD）**：
   - **横向样式**（默认，参考 Legion Zone 顶栏样式）：单行紧凑半透明圆角胶囊条，同组指标以 `/` 紧凑拼接，如：
     `FPS 144   1% Low 118   GPU 85% / 2.46GHz / 115W / 68°C / 62%   CPU 24% / 5.02GHz / 72°C   DRAM 50%`
   - **竖向样式**：紧凑左标签 + 右对齐粗体数值的多行圆角悬浮卡片，适合屏幕左上/右上角常驻查看。
   - **可自定义显示参数**（按类别独立开关，未勾选的项不渲染，整组未勾选时自动隐藏该组）。
   - **外观与位置自定义**：
     - 字体大小：`较小字体` / `标准字体` / `较大字体`；
     - 屏幕位置：`屏幕左上角` / `屏幕右上角` / `屏幕左下角` / `屏幕右下角` / `自定义位置`（支持 UI 输入 X/Y 坐标 + 「解锁拖动位置」直接鼠标拖拽落点保存）；
     - 背景透明度：`40% ~ 95%` 可调（默认 `80%`）；
     - 鼠标穿透：常态开启 `WS_EX_TRANSPARENT`，游戏/桌面操作完全不拦截点击、不抢焦点。
2. **智能显隐与快捷操控**：
   - 显示模式：`始终显示`（开启即常驻桌面与游戏）或 `仅在游戏运行时自动显示`（直接联动现有 `GameScheduler` 的活跃游戏状态！）；
   - 全局快捷键开关（如默认 `Alt + Shift + O`，可自定义或关闭），游戏内无需切屏即可一键显隐；
   - 系统托盘右键菜单增加「显示/隐藏悬浮监控」快捷项。
3. **兼容性边界说明（透明告知用户）**：
   - 无边框窗口全屏、窗口模式及 Windows 11 默认全屏优化（DX12/Vulkan/Flip Model）下可直接置顶显示且完全不触碰反作弊；
   - 旧版关闭全屏优化的独占全屏（Exclusive Fullscreen）下，因本工具不向游戏进程注入 DLL，系统置顶层无法覆盖独占交换链（在 UI 中以一句简短提示告知，不引入高风险 Hook）。

### 1.2 监控指标与数据源映射表

| 分组 | 监控项（UI 显示名） | `Telemetry` / 来源 | 现有状态 | 实现要点与无数据时占位 |
|---|---|---|---|---|
| **基本** | 时间 | Win32 `GetLocalTime` | 需在 OSD 侧直接格式化 | `HH:MM`（24 小时制），零外部开销 |
| **基本** | FPS | `hal::backends::fps_etw`（ETW Present） | **WP-O2 新增** | 追踪当前前台渲染进程，无活跃帧 >1.5s 显示 `--` |
| **基本** | 1% Low FPS | `hal::backends::fps_etw`（近 3~5s 帧时间 P99） | **WP-O2 新增** | 帧样本 `< 20` 或无活跃帧显示 `--` |
| **CPU** | 频率 (MHz) | `Telemetry.cpu_mhz` | **已有** | `CallNtPowerInformation`；横向可按 `≥1000` 显示 `5.02GHz` 或 `5020MHz`（推荐自动 GHz 两位小数，简洁如参考图） |
| **CPU** | 占用率 (%) | `Telemetry.cpu_percent` | **已有** | `GetSystemTimes` 差值 |
| **CPU** | 温度 (°C) | `Telemetry.cpu_celsius` | **已有** | WMI 4s 节流缓存 |
| **CPU** | 风扇转速 (RPM) | `Telemetry.fan1_rpm` | **已有** | WMI 4s 节流缓存（Fan 1） |
| **GPU** | 频率 (MHz) | `Telemetry.gpu_mhz` | **已有** | NVAPI `GET_CLOCK_FREQUENCIES`（受 D0 门控） |
| **GPU** | 占用率 (%) | `Telemetry.gpu_percent` | **已有** | NVAPI `GET_DYNAMIC_PSTATES`（受 D0 门控） |
| **GPU** | 温度 (°C) | `Telemetry.gpu_celsius` | **已有** | NVAPI `GET_THERMAL_SETTINGS`（受 D0 门控） |
| **GPU** | 功耗 (W) | `Telemetry.gpu_power_mw` | **WP-O1 新增** | NVAPI `ClientPowerTopologyGetStatus`（`0xedcf624e`，mW → 四舍五入 W；受 D0 门控） |
| **GPU** | 风扇转速 (RPM) | `Telemetry.fan2_rpm` | **已有** | WMI 4s 节流缓存（Fan 2，不触发 NVAPI！） |
| **GPU** | 显存占用率 (%) | `Telemetry.gpu_vram_percent`（附 `gpu_vram_used_mb` / `gpu_vram_total_mb`） | **WP-O1 新增** | NVAPI `GetMemoryInfoEx` (`0xc0599498`) / 回退 `GetMemoryInfo` (`0x07f9b368`)，受 D0 门控 |
| **内存** | 内存频率 (MT/s) | `Telemetry.memory_mhz` | **已有** | SMBIOS Type 17 一次性缓存读取 |
| **内存** | 内存占用 (%) | `Telemetry.memory_percent` | **已有** | `GlobalMemoryStatusEx` |

> **关键细节**：`GPU 风扇转速 (RPM)` 实际来自笔记本 EC/WMI 的 `fan2_rpm`，**不需要**触发 NVAPI！因此 `needs_gpu_poll()` 仅在勾选了 `gpu_mhz | gpu_percent | gpu_celsius | gpu_power | gpu_vram_percent` 时返回 `true`。

---

## 2. 总体架构与数据流

### 2.1 分层协作图

```mermaid
flowchart TD
    subgraph HAL["crates/legion-hal (纯用户态安全采集)"]
        T["telemetry.rs: CPU / 内存 / SMBIOS"]
        NV["nvapi.rs + gpu.rs: 零唤醒 D0 门控 + GPU 频率/占用/温度/功耗W/显存%"]
        ETW["fps_etw.rs (新增): 进程外 ETW DXGI/DxgKrnl Present 采集 FPS & 1% Low"]
    end

    subgraph Service["crates/legion-service"]
        MON["LegionService::monitor: 统一 1Hz 遥测发布 + 按需 poll_gpu 计数"]
        GS["GameScheduler: 发布活跃游戏状态 (供「仅游戏时显示」联动)"]
    end

    subgraph Agent["apps/legion-agent (常驻后台)"]
        OR["overlay_runtime.rs: 配置持久化(overlay.toml) + 显隐决策 + 全局热键 + IPC"]
        OSD["overlay/ (独立 Win32 线程): 32-bit BGRA UpdateLayeredWindow + SDF 圆角 + Porter-Duff 抗锯齿文字"]
        TRAY["tray.rs: 托盘「显示/隐藏悬浮监控」快捷项"]
    end

    subgraph UI["crates/legion-ui & apps/legion-cli"]
        IPC["legion-protocol (IPC v1): overlay.get/replace_config, toggle, drag_mode"]
        DASH["dashboard.slint: 顶部双页签「实时概览 | 悬浮监控」"]
        SET["overlay_settings.slint + overlay_editor.rs: 指标勾选/样式/位置/拖拽锁定"]
        CLI["LegionCLI overlay show|hide|status"]
    end

    T & NV --> MON
    MON --> OR
    GS --> OR
    ETW --> OR
    OR --> OSD
    TRAY --> OR
    OR <--> IPC <--> SET
    DASH --> SET
    IPC <--> CLI
```

### 2.2 为什么悬浮窗由 `LegionAgent` 托管（而不是 `LegionUI`）？
1. **关闭 UI 零内存占用**：用户关闭 `LegionUI.exe` 窗口后进程会退出释放内存，悬浮监控必须由常驻托盘的 `LegionAgent.exe` 继续渲染。
2. **零 IPC 帧拷贝开销**：`LegionAgent` 进程内直接读取 `LegionService` 的 `watch::Receiver<Snapshot>` 与本地 ETW FPS 状态，无需每秒把高频帧数据通过 Named Pipe 序列化给 UI。
3. **管理员权限原生消费 ETW**：`LegionAgent.exe` 已具备权限创建/消费内核 Present ETW 会话，且普通权限 `LegionUI.exe` 保持最小权限原则。
4. **复用已验证的 Win32 分层渲染模式**：与刚完成的 `apps/legion-agent/src/popup/` 同属独立 Win32 消息线程 + `UpdateLayeredWindow` 32-bit 预乘 BGRA 架构，极低开销且绝对不抢焦点。

---

## 3. 数据模型、持久化与 IPC v1 协议契约

### 3.1 `crates/legion-common/src/lib.rs` 扩展

1. 扩展 `Telemetry`（全部 `#[serde(default, skip_serializing_if = "Option::is_none")]`）：
```rust
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_power_mw: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_vram_percent: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_vram_used_mb: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_vram_total_mb: Option<u32>,
```
2. 扩展 `Extensions`：
```rust
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay: Option<overlay::OverlayStatus>,
```

### 3.2 `crates/legion-common/src/overlay.rs`（新增模块）

所有结构体加 `#[serde(default)]`，并提供 `OverlayConfig::validate(&self) -> Result<(), &'static str>`：

```rust
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct OverlayConfig {
    pub enabled: bool,
    pub display_mode: OverlayDisplayMode,
    pub layout: OverlayLayout,
    pub font_size: OverlayFontSize,
    pub anchor: OverlayAnchor,
    pub custom_x: i32,
    pub custom_y: i32,
    /// 背景不透明度百分比：40..=95，默认 80
    pub opacity_percent: u8,
    /// 刷新间隔毫秒：500 | 1000 | 2000，默认 1000
    pub refresh_interval_ms: u32,
    /// 全局开关热键开关（默认 true，Alt+Shift+O）
    pub hotkey_enabled: bool,
    pub metrics: OverlayMetrics,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayDisplayMode {
    #[default]
    Always,
    OnlyInGame,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayLayout {
    #[default]
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayFontSize {
    Small,
    #[default]
    Medium,
    Large,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayAnchor {
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Custom,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct OverlayMetrics {
    // 基本
    pub clock: bool,
    pub fps: bool,
    pub one_percent_low: bool,
    // CPU
    pub cpu_mhz: bool,
    pub cpu_percent: bool,
    pub cpu_celsius: bool,
    pub cpu_fan_rpm: bool,
    // GPU
    pub gpu_mhz: bool,
    pub gpu_percent: bool,
    pub gpu_celsius: bool,
    pub gpu_power: bool,
    pub gpu_fan_rpm: bool,
    pub gpu_vram_percent: bool,
    // 内存
    pub memory_mhz: bool,
    pub memory_percent: bool,
}
```

**默认勾选配置**（对齐参考图 2）：
- `clock: false`, `fps: true`, `one_percent_low: true`
- `cpu_mhz: true`, `cpu_percent: true`, `cpu_celsius: false`, `cpu_fan_rpm: false`
- `gpu_mhz: true`, `gpu_percent: true`, `gpu_celsius: false`, `gpu_power: true`, `gpu_fan_rpm: false`, `gpu_vram_percent: true`
- `memory_mhz: false`, `memory_percent: true`

**`OverlayMetrics` 辅助方法**：
- `pub fn needs_gpu_poll(&self) -> bool`: 仅 `gpu_mhz || gpu_percent || gpu_celsius || gpu_power || gpu_vram_percent` 时为 `true`（不含 `gpu_fan_rpm`）。
- `pub fn needs_fps(&self) -> bool`: `fps || one_percent_low`。
- `pub fn any_enabled(&self) -> bool`: 任一指标为 `true`。

**轻量实时状态 `OverlayStatus`**（随 `Snapshot.extensions.overlay` 广播给 UI）：
```rust
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct OverlayStatus {
    pub enabled: bool,
    pub visible: bool,
    pub drag_unlocked: bool,
    pub fps_active: bool,
    pub config_revision: u32,
}
```

### 3.3 配置文件持久化
- 路径：`%LOCALAPPDATA%\LegionRust\overlay.toml`（Mock 模式：`overlay.mock.toml`）；
- 读写必须通过 `interactive_user::as_user` + 防重解析点/原子写临时文件再替换，避免权限越界与半写损坏；
- 仿照 `GameScheduler` 采用 `config_revision` 乐观并发校验（防止多客户端覆盖）。

### 3.4 `crates/legion-protocol/src/lib.rs` IPC v1 扩展
新增 `Call` 变体（沿用 `VERSION = 1`）：
- `#[serde(rename = "overlay.get_config")] OverlayGetConfig` → `Outcome::OverlayConfig(Box<OverlayConfig>)`
- `#[serde(rename = "overlay.replace_config")] OverlayReplaceConfig { revision: u32, config: Box<OverlayConfig> }` → `Outcome::Result(Box<Snapshot>)`
- `#[serde(rename = "overlay.set_enabled")] OverlaySetEnabled { enabled: bool }` → `Outcome::Result(Box<Snapshot>)`（快捷开关，支持托盘/UI 顶部总开关即时切换，不要求先点「应用」）
- `#[serde(rename = "overlay.set_drag_mode")] OverlaySetDragMode { unlocked: bool }` → `Outcome::Result(Box<Snapshot>)`（开启后取消 `WS_EX_TRANSPARENT` 允许鼠标拖动悬浮条，拖拽结束自动写回 `custom_x`/`custom_y` 并更新 `config_revision`）

---

## 4. UI 与悬浮条视觉设计规划

### 4.1 桌面设置页入口（保持 8 项侧栏整洁）

在现有 [dashboard.slint](../../crates/legion-ui/ui/pages/dashboard.slint) 顶部增加双页签（完全对齐 [automation.slint](../../crates/legion-ui/ui/pages/automation.slint) 的交互风格）：
- 页签 1：**`实时概览`**（保持现有性能总览内容 100% 不变，绝不恢复已删组件）；
- 页签 2：**`悬浮监控`**（承载新建的 `crates/legion-ui/ui/pages/overlay_settings.slint`）。

### 4.2 「悬浮监控」设置页布局（对标参考图 2，文案通俗精简）

1. **顶部状态与总开关卡片**：
   - 标题：`悬浮性能监控` + 状态徽章（`运行中` / `等待游戏` / `已关闭`）+ 右侧主开关 `ToggleSwitch`（切换即时生效，无需额外点保存）；
   - 显示模式单选/下拉：`始终显示` | `仅游戏时自动显示`；
   - 快捷开关：`允许快捷键切换（Alt + Shift + O）`。
2. **监控内容设置卡片**（4 组清晰网格，采用自定义轻量复选框/胶囊开关，每行 3 列对齐，参考图 2）：
   - **基本**：`时间` | `FPS` | `1% Low FPS`
   - **CPU**：`频率` | `占用率` | `温度` | `风扇转速`
   - **GPU**：`频率` | `占用率` | `温度` | `功耗` | `风扇转速` | `显存占用`
   - **内存**：`内存频率` | `内存占用`
   - 若勾选了 FPS，底部一行极简提示：`FPS 基于系统原生事件采集，不注入游戏进程；旧版独占全屏下悬浮条可能被遮挡。`
3. **样式与位置卡片**（参考图 2 下半部分）：
   - **样式**：`横向样式` | `竖向样式`（分段按钮/单选）
   - **字体大小**：`较小` | `标准` | `较大`
   - **显示位置**：`左上角` | `右上角` | `左下角` | `右下角` | `自定义`
   - 当选择 `自定义` 时展开：
     - `X 坐标` / `Y 坐标`（`SpinBox`）+ 按钮 `解锁拖动位置` / `锁定位置`（解锁后悬浮条显示高亮边框，鼠标可直接拖动到任意位置并实时保存坐标）
   - **背景透明度**：滑块或数值步进（`40% ~ 95%`）
   - **刷新频率**：`0.5 秒` | `1 秒` | `2 秒`
4. **修改保存策略**：
   - 推荐**即时应用（防抖 250ms 自动提交）**或与游戏调度一致的**即时生效/应用配置**模式；由于悬浮监控是纯视觉配置无硬件风险，勾选内容/切样式/换位置后直接触发防抖保存并实时刷新悬浮条，用户可**所见即所得**立刻看到屏幕上悬浮条的变化！

### 4.3 悬浮条视觉与渲染规范（核心技术细节）

1. **配色与层次**（对齐参考图 1）：
   - 背景色：`rgb(16, 20, 28)` + 用户配置的 `opacity_percent`（默认 80%，即 alpha ≈ 204）；
   - 1px 柔和内描边：白色 `alpha = 28`（解锁拖动模式时切换为强调色 `#4ACCF5` 2px 边框，明确提示可拖拽）；
   - 圆角半径：横向 `px(8, dpi)`，竖向 `px(10, dpi)`，采用解析圆角矩形 SDF 抗锯齿（复用 `popup/paint.rs` 已验证的算法）；
   - 标签文字色：`rgb(162, 174, 192)`（常规字重）；
   - 数值文字色：`rgb(245, 248, 252)`（半粗/粗体字重，数字清晰醒目）；
   - 分隔符 `/` 色：`rgb(122, 134, 152)`。
2. **数值格式化规则（防宽度频繁跳动）**：
   - CPU/GPU 频率：`>= 1000 MHz` 显示 `{:.2}GHz`（如 `5.02GHz`、`1.89GHz`），否则 `{mhz}MHz`；
   - 缺失值统一显示 `--`；
   - 窗口尺寸按当前渲染内容自动测量（`DT_CALCRECT`），但增加**防抖宽度滞回**（宽度仅增大立即扩容，小幅缩小保留少量余量），避免数字在 `99%` / `100%` 间跳变导致整个悬浮条左右抖动！
3. **半透明分层窗口抗锯齿文字合成（强制技术方案，避免 ClearType 黑边/透明洞）**：
   - **禁止**在半透明背景 DIB 上直接用 `CLEARTYPE_QUALITY`（GDI ClearType 会把文字像素 Alpha 清零且产生彩色边缘溢色）；
   - **标准两步合成法（纯 GDI + 40 行 Rust，零外部依赖）**：
     1. 将目标文字用 **`ANTIALIASED_QUALITY`**、**纯白色 `#FFFFFF`** 绘制到同尺寸的**纯黑 `#000000`** 32-bit 临时 DIB（`text_scratch`）；
     2. `GdiFlush()` 后读取临时 DIB 像素的绿色通道作为精确灰度覆盖率 `t ∈ [0, 255]`，以标准 **Porter-Duff Source-Over** 预乘公式合成到半透明圆角背景 DIB 上：
        - `out_a = t + bg_a * (255 - t) / 255`
        - `out_c_premul = text_c * t / 255 + bg_c_premul * (255 - t) / 255`
   - 优点：在任何透明度（40% ~ 95%）与任何桌游画面上，文字边缘都丝滑锐利、零黑框、零透明穿孔，且仅在数据刷新时（1 Hz / 2 Hz）重绘一次，CPU 占用可忽略不计。

---

## 5. 分阶段工作包（按序交由 GPT 执行）

> **执行建议**：每次交给 GPT 执行 **1 个 WP**，每个 WP 均独立可编译、可单测、可验收。

---

### WP-O1：通用模型 + NVAPI 功耗（W）与显存占用（%）采集

**目标**：建立 `OverlayConfig` / `OverlayStatus` 协议模型，并在严格遵守零独显唤醒门控的前提下补齐 NVAPI GPU 功耗与显存占用率采集。

**必改文件**：
- `crates/legion-common/src/overlay.rs`（新增）& `crates/legion-common/src/lib.rs`：
  - 新增 `OverlayConfig`、`OverlayMetrics`、`OverlayLayout`、`OverlayFontSize`、`OverlayAnchor`、`OverlayDisplayMode`、`OverlayStatus` 及 `validate()`；
  - `Telemetry` 扩展 `gpu_power_mw`、`gpu_vram_percent`、`gpu_vram_used_mb`、`gpu_vram_total_mb`（均带 `#[serde(default, skip_serializing_if = "Option::is_none")]`）；
  - `Extensions` 扩展 `overlay: Option<OverlayStatus>`。
- `crates/legion-hal/src/backends/nvapi.rs` & `crates/legion-hal/src/backends/telemetry.rs`：
  - `GpuReadings` 增加 `power_mw: Option<u32>`、`vram_percent: Option<u8>`、`vram_used_mb: Option<u32>`、`vram_total_mb: Option<u32>`；
  - 新增 NVAPI 查询：
    - 功耗：`GET_POWER_TOPOLOGY_STATUS`（`0xedcf_624e`，`NV_GPU_CLIENT_POWER_TOPOLOGY_STATUS_V1`，优先取 `domain == 0 (GPU)` 通道，若无则取有效通道最大值，范围校验 `0..=500_000 mW`）；
    - 显存：优先 `GET_MEMORY_INFO_EX`（`0xc059_9498`，单位字节，兼容 >4GB 显存不溢出），回退 `GET_MEMORY_INFO`（`0x07f9_b368`，单位 KiB），计算 `used_mb = total_mb.saturating_sub(avail_mb)` 与 `vram_percent = (used * 100 / total).min(100)`；
  - 所有新读取只在 `gpu::sample()` 已通过 `PowerDeviceD0` 且非 `PowerState::Asleep` 检查之后调用，严禁绕过门控。
- `crates/legion-service/src/lib.rs`：
  - 在 `--mock` 遥测分支补齐模拟的 `gpu_power_mw`（如 `18_000..=35_000`）和 `gpu_vram_percent`（如 `12..=28`）；
  - 新增 `LegionService::update_overlay_status(&self, status: OverlayStatus)`。

**验收标准**：
- 单元测试：覆盖 `OverlayConfig` 默认值、边界校验（`opacity_percent` 超范围拒绝、`refresh_interval_ms` 非法拒绝）、`needs_gpu_poll()`（验证勾选 `gpu_fan_rpm` 不会返回 `true`）、`Telemetry` / `Extensions` 旧 JSON 向后兼容反序列化；
- 真机只读测试（`#[ignore]`）：D0 下打印 GPU 功耗（W）与显存占用（%），D3 下确认不加载 NVAPI。

---

### WP-O2：零注入进程外 ETW FPS & 1% Low FPS 采集引擎

**目标**：在不注入任何游戏进程的前提下，实现轻量、按需启停的 ETW 帧率与 1% Low FPS 采集器。

**必改文件**：
- `crates/legion-hal/Cargo.toml`：
  - 为 `windows-sys` 添加 `Win32_System_Diagnostics_Etw` feature（确认位于现有 `.cargo-cache` 中，不新增 crate）。
- `crates/legion-hal/src/backends/fps_etw.rs`（新增）& `crates/legion-hal/src/backends/mod.rs`：
  - 纯函数计算层 `FrameStats`（完全可单元测试，不依赖真实 ETW）：
    - 维护单个活跃 PID 的帧时间戳环形缓冲（容量 1024，保留最近 5 秒）；
    - `record_present(pid, timestamp_ns)`：切换 PID 时重置缓冲；
    - `snapshot(now_ns) -> FpsReading { fps: Option<u32>, one_percent_low: Option<u32> }`：
      - 若距上次 Present 超过 `1500ms`，返回 `(None, None)`；
      - `fps`：统计最近 `1000ms` 内帧间隔平均值的倒数（至少 2 帧）；
      - `one_percent_low`：取最近 `3000ms` 内的所有帧间隔（至少 20 帧），排序取最慢 1% 帧间隔的均值（至少 1 帧）求倒数 `1000.0 / avg_slow_ms`。
  - ETW 采集会话层 `FpsMonitor`：
    - 会话名固定 `"LegionRust.FpsMonitor"`；启动前先调用 `ControlTraceW(..., EVENT_TRACE_CONTROL_STOP)` 清理上次异常残留的同名会话；
    - 调用 `StartTraceW`（`EVENT_TRACE_REAL_TIME_MODE`，小缓冲 `64 KB × 4`），启用 `Microsoft-Windows-DXGI` (`{CA11C036-0102-4A2D-A6AD-F03CFED5D3C9}`, keyword 过滤 Present 事件，level `INFORMATION`) 与/或 `Microsoft-Windows-DxgKrnl` Present 关键字；
    - 在后台阻塞线程运行 `OpenTraceW` + `ProcessTrace`，在回调中**仅处理 `ProcessId == current_foreground_pid`**（由原子 `AtomicU32` 提供，避免在 ETW 回调中调用昂贵 Win32 API），且过滤系统进程（`dwm.exe` / `explorer.exe` / 自身 PID）；
    - `Drop` 时执行 `ControlTraceW(..., STOP)` + `CloseTrace` 并 `join` 线程，确保无句柄与会话残留。
    - 若权限不足或启动失败（如非管理员/沙箱环境），优雅降级返回 `Err` 而不崩溃，FPS 显示 `--`。

**验收标准**：
- 单元测试（纯算法，无需管理员）：恒定 60/144/240 FPS 序列校验、含卡顿毛刺帧时的 1% Low 精确性、PID 切换重置、超 1.5s 无帧自动归 `None`、极少帧数边界；
- 真机烟雾测试（`#[ignore]`）：管理员权限启动 `FpsMonitor`，在渲染窗口或游戏下持续 5 秒输出实时 `fps` 与 `one_percent_low`，退出后确认 `logman query -ets` 中无残留 `LegionRust.FpsMonitor` 会话。

---

### WP-O3：Win32 半透明抗锯齿悬浮窗渲染引擎（`apps/legion-agent/src/overlay/`）

**目标**：实现高性能、零焦点抢占、丝滑圆角与清晰文字的桌面/游戏悬浮性能监控条，支持横竖双样式、3 档字号、四角 + 自定义拖拽定位。

**必改文件**：
- `apps/legion-agent/src/overlay.rs`、`apps/legion-agent/src/overlay/layout.rs`、`apps/legion-agent/src/overlay/paint.rs`、`apps/legion-agent/src/overlay/tests.rs` & `apps/legion-agent/src/lib.rs`：
  - **独立 Win32 消息线程** `OverlayHost`（类名 `"LegionRust.PerformanceOverlay"`，与 `popup.rs` 相互独立，互不干扰）：
    - 窗口样式：`WS_POPUP`，扩展样式常态为 `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT`；
    - `WM_MOUSEACTIVATE => MA_NOACTIVATE`；
    - 仅通过 `PostMessageW` 接收状态更新（`OverlayFrame`：配置 + 当前 `Telemetry` + `FpsReading` + 本地时间），主循环阻塞在 `GetMessageW`，**隐藏时 0% CPU 占用**。
  - **布局与格式化**（`layout.rs`，纯函数可单测）：
    - 将 `(OverlayConfig, Telemetry, FpsReading, LocalTime)` 转换为结构化分组 `Vec<OverlayGroup>`（每组含 `label` 如 `"FPS"` / `"1% Low"` / `"GPU"` / `"CPU"` / `"DRAM"` / `"FAN"` / `"TIME"` 与 `values`）；
    - 实现 `Horizontal`（单行胶囊）与 `Vertical`（多行卡片）两套布局测量与屏幕坐标计算（自动适配主屏 DPI、`TopLeft`/`TopRight`/`BottomLeft`/`BottomRight`/`Custom` 及边界钳制、宽度防抖滞回）。
  - **渲染管线**（`paint.rs`）：
    - 32-bit 顶向下 BGRA `CreateDIBSection` + 解析圆角矩形 SDF 抗锯齿 + 1px 柔和内描边；
    - 采用 §4.3 的 **两步灰度抗锯齿文字 Porter-Duff 合成法**（`ANTIALIASED_QUALITY` 白字黑底 scratch DIB → 覆盖率 `t` 预乘叠加到半透明背景），彻底杜绝 ClearType 透明洞和黑边；
    - 始终通过 `UpdateLayeredWindow(hwnd, null_mut(), &pos, &size, surface.dc, &src, 0, &blend, ULW_ALPHA)` 提交（确保 `psize` 始终非空！）；
    - RAII 封装所有 GDI 句柄，退出/隐藏立即释放。
  - **自定义拖动模式**：
    - `set_drag_unlocked(true)` 时移除 `WS_EX_TRANSPARENT` 并改绘高亮边框；支持 `WM_LBUTTONDOWN` + `SetCapture` + `WM_MOUSEMOVE` + `WM_LBUTTONUP` 平滑拖动（不发 `WM_NCLBUTTONDOWN` 避免焦点抢占），松手后通过回调把新 `(x, y)` 通知给 `overlay_runtime` 持久化，右键或点锁定按钮自动恢复 `WS_EX_TRANSPARENT`。

**验收标准**：
- 单元测试：横向/竖向分组格式化（含空项隐藏、缺失值 `--`、MHz→GHz 转换）、4 角 + 自定义坐标多 DPI 定位与越界钳制、Porter-Duff 半透明文字合成数学验证（检查合成后预乘关系 `r,g,b <= a` 恒成立）、真实 Win32 分层窗口 `present` 回归测试；
- 交互烟雾测试（`#[ignore]`）：展示横向与竖向卡片并校验零焦点抢占、零 GDI 句柄泄漏。

---

### WP-O4：Agent 运行时、持久化、IPC v1、热键、托盘与游戏调度联动

**目标**：把 `OverlayHost`、`FpsMonitor`、`LegionService`、`GameScheduler`、托盘、全局热键和 IPC 协议串成闭环。

**必改文件**：
- `crates/legion-protocol/src/lib.rs`、`crates/legion-ipc/src/lib.rs`、`crates/legion-app/src/lib.rs`：
  - 新增 `overlay.get_config`、`overlay.replace_config`、`overlay.set_enabled`、`overlay.set_drag_mode` 四个方法与对应 `Client` 异步 API；
  - 补充 v1 协议向后兼容单元测试（验证旧客户端忽略 `extensions.overlay`）。
- `apps/legion-agent/src/overlay_runtime.rs`（新增）& `apps/legion-agent/src/main.rs` & `apps/legion-agent/src/tray.rs`：
  - 持久化 `overlay.toml`（Mock 模式 `overlay.mock.toml`），`interactive_user::as_user` 安全读写 + 防符号链接校验；
  - **显隐决策器**：
    - `should_show = config.enabled && config.metrics.any_enabled() && (display_mode == Always || game_scheduler_phase == Active)`；
    - 当 `should_show == true`：按 `config.metrics.needs_gpu_poll()` 动态持有 `service.subscribe(poll_gpu)` 订阅；若 `config.metrics.needs_fps()` 则按需启动 `FpsMonitor`（Mock 模式生成平滑模拟 FPS/1% Low）；定时（按 `refresh_interval_ms`）推送 `OverlayFrame` 给 `OverlayHost`；
    - 当 `should_show == false`：立即隐藏 `OverlayHost`、**立即丢弃 `SamplingInterest` 订阅**、**立即停止 `FpsMonitor` ETW 会话**！
  - **全局热键**：在独立消息线程（或 `tray.rs` / `overlay.rs` 窗口线程）按 `config.hotkey_enabled` 注册/注销 `RegisterHotKey(MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, 'O')`，按下即切换 `enabled`（不抢焦点、热键冲突时仅记 debug 日志不报错）；
  - **托盘菜单**：在 [tray.rs](../../apps/legion-agent/src/tray.rs) 新增「显示悬浮监控 / 隐藏悬浮监控」勾选菜单项。

**验收标准**：
- 单元测试：`should_show` 状态组合表（Always vs OnlyInGame × Active vs Idle × `any_enabled`）、`config_revision` 乐观锁冲突拒绝、配置文件读写与异常损坏兜底；
- Mock 联调：验证 `OnlyInGame` 模式下无游戏时不订阅遥测、模拟游戏进入后自动显示悬浮条、游戏退出恢复后自动隐藏并释放订阅。

---

### WP-O5：桌面 UI（「性能总览」双页签）与 CLI 接入

**目标**：在 `LegionUI` 中提供直观、通俗、零术语、所见即所得的悬浮监控配置页面，并补充 `LegionCLI` 控制命令。

**必改文件**：
- `crates/legion-ui/ui/model.slint`：
  - 新增 `OverlayLive`、`OverlayDraft` 状态结构体与回调（复用 `game_scheduler` 的强类型模型风格）；
  - 新增 `in-out property <bool> dashboard-overlay-tab: false;`（默认进「实时概览」）。
- `crates/legion-ui/ui/pages/dashboard.slint`：
  - 顶部加入双页签切换按钮 **`实时概览` | `悬浮监控`**；
  - 保持「实时概览」现有全部内容 100% 不变，绝不恢复已删组件；
  - 切到「悬浮监控」时渲染 `OverlaySettingsPage {}`。
- `crates/legion-ui/ui/pages/overlay_settings.slint`（新增）& `crates/legion-ui/src/overlay_editor.rs`（新增）& `crates/legion-ui/src/bindings.rs` & `crates/legion-ui/src/window.rs`：
  - 完整实现 §4.2 的 UI 页面：
    - 顶部主开关 + 状态徽章 + 显示模式（`始终显示` / `仅游戏时自动显示`）+ 快捷键开关；
    - 监控内容分组复选网格（基本 / CPU / GPU / 内存，自定义轻量 `CheckItem` 控件，整齐 3 列布局）；
    - 样式区（横向/竖向、较小/标准/较大字体、5 种位置 + 自定义 X/Y 与「解锁拖动位置/锁定位置」按钮、透明度、刷新频率）；
  - 交互策略：修改配置后防抖 200ms 自动通过 `overlay.replace_config` 提交并实时生效（所见即所得），失败或版本冲突时展示清晰中文提示并保留编辑态；
  - 旧版 Agent 不支持 `extensions.overlay` 时显示友好降级提示，不影响「实时概览」页正常使用；
  - **关键零唤醒检查**：停留在「悬浮监控」页且悬浮条关闭时，确认 `window.rs` 订阅模式不产生额外不必要的后台开销。
- `apps/legion-cli/src/main.rs`：
  - 新增 `overlay status | show | hide | mode always|game | layout horizontal|vertical`。

**验收标准**：
- Slint 无头测试（`i-slint-backend-testing`）：验证「实时概览 / 悬浮监控」双页签切换、旧版 Agent 降级、复选框与样式切换同步更新协议草稿、自定义位置显示坐标与拖动锁定按钮；
- 完整工作区检查：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 全绿；
- Release 编译：`cargo build --release -p legion-agent -p legion-desktop -p legion-cli`。

---

## 6. 真机最终验收清单（R9000P ARX8 `82WM`）

1. **视觉与可读性**：
   - 横向样式与竖向样式在 2560×1600 144 DPI 下圆角丝滑无锯齿、半透明背景清晰、文字无黑边/透明洞、数字刷新时不左右跳动；
   - 切换 `较小` / `标准` / `较大` 字体、`左上/右上/左下/右下/自定义` 位置与拖拽落点，重启 Agent 后位置与配置完整保留。
2. **数据准确性**：
   - CPU 频率/占用/温度/风扇、内存频率(MT/s)/占用(%)、GPU 频率/占用/温度/功耗(W)/风扇/显存(%) 与任务管理器 / HWiNFO / NVIDIA Overlay 读数一致；
   - 启动 Stardew Valley 或任意 DX11/DX12 游戏（无边框窗口），确认 `FPS` 与 `1% Low FPS` 正常跳动，切回纯桌面后自动回落 `--`。
3. **零独显唤醒与低占用**：
   - 混合模式下独显休眠（`D3`）时，仅勾选 `时间 + CPU + 内存 + FPS` 开启悬浮条，确认独显保持 `PoweredOff` 绝不被唤醒；
   - 勾选 GPU 指标时，独显休眠下显示 `--` 仍不唤醒；
   - 关闭悬浮条或退出游戏（`仅游戏时自动显示` 模式）后，ETW 会话停止、Agent 后台 CPU 归近 0%、无 GDI 句柄泄漏。
4. **鼠标穿透与反作弊安全**：
   - 游戏内移动/点击悬浮条覆盖区域，操作完全穿透到游戏，不抢焦点；
   - 进程检查确认 `LegionAgent.exe` 未向游戏进程加载任何模块/DLL。
