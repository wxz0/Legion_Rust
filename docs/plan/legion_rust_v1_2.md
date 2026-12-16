# Legion Rust 软件架构设计方案

> 版本：v1.2（架构定稿草案）  
> 定位：基于 Rust 的轻量化、模块化、可扩展的联想拯救者性能控制软件，参考 Lenovo Legion Toolkit（LLT）的硬件接口与适配思想，替代 Legion Zone 的上层功能。  
> 修订说明：  
> - **v1.1**：保留完整分层与 Workspace 模块划分，移除 Native DLL 与 WASM 插件运行时，仅保留 TOML 与 Lua 扩展；补充 Windows 权限模型、单线程 Tokio + WMI Actor 线程模型、原版软件冲突管理及休眠/热键监听。  
> - **v1.2**：确立“零自研内核驱动”路线，明确 HAL 四大底层通道（引入 `\\.\EnergyDrv` IOCTL 替代原 `acpi`）；将多机型适配升级为“动态探测为主、TOML Quirks 兜底”，引入 `MachineInformation` 启动画像、`HardwareFeature` / `CompositeFeature` 自动回退抽象、V1/V2 版本化控制器及驱动健康检查。

## 1. 设计目标与原则

- **极致轻量**：降低常驻内存和空闲 CPU 占用，关闭 UI 后释放界面进程。
- **零自研内核驱动**：复用 Windows 原生 API、显卡 SDK 及联想官方签名驱动（WMI / `EnergyDrv`），避免 HVCI 拦截、杀软误报与游戏反作弊冲突。
- **动态探测优先**：通过运行时能力自探测与 BIOS 动态参数读取实现新机型“零适配”开箱即用，TOML 仅用于异常 BIOS 的 Quirks 兜底。
- **全功能覆盖**：支持性能模式、自定义功耗、风扇曲线、电池养护、显卡切换、显示器、键盘灯效及自动化调度。
- **默认安全**：未知硬件控制功能禁用，所有受控写入经过能力、权限、范围及冲突校验。

## 2. 技术选型

| 模块 | 技术 | 说明 |
|---|---|---|
| 开发语言 | Rust | — |
| UI | Slint（MVVM 风格） | 优先评估 FemtoVG / Software 渲染器，避免唤醒独显 |
| 工程管理 | Cargo Workspace | 完整分层多 Crate 结构（3 App + 10 Crate） |
| 异步运行时 | Tokio（`current_thread`） | 后台 Agent 使用单线程运行时压低内存 |
| Windows 接口 | `windows-rs`、`wmi` | WMI 运行于独立 COM Actor 线程 |
| 硬件通道 | WMI、`EnergyDrv` IOCTL、USB HID、Win32/NVAPI | 零自研驱动，全量复用官方签名接口 |
| IPC | Windows Named Pipe | 显式配置跨权限 DACL |
| 数据协议 | JSON + Serde | 版本化消息与长度前缀分帧 |
| 兜底配置 | TOML | 仅存放 BIOS Quirks 与特殊兼容规则 |
| 脚本插件 | Lua + `mlua` | 唯一脚本运行时，裁剪标准库并限制资源 |
| 日志 | `tracing` | 结构化日志与诊断输出 |
| 托盘 | `tray-icon` | 运行于用户会话进程 |
| 自启与提权 | Windows 任务计划程序 | 替代注册表自启，支持静默管理员提权 |

## 3. 总体架构

采用分层架构 + 双进程 + 动态能力探测 + Composite/Strategy 适配 + 脚本插件系统。硬件适配统一收口至 `legion-device` 与 `legion-hal` 静态编译发布。

```mermaid
flowchart TD
    subgraph UI[LegionUI.exe 用户界面进程 - 普通权限]
        U[UI: Slint 页面与组件] --> A[Application: ViewModel / State / Command]
        A --> C[IPC Client]
    end
    C <-->|Named Pipe + DACL| I
    subgraph Agent[LegionAgent.exe 后台进程 - 管理员权限]
        I[IPC Server] --> S[Service: 业务服务与安全仲裁]
        E[Event Bus / Automation / System Listeners] --> S
        P[Plugin Manager: Lua] --> H[Host API]
        H --> S
        S --> D[Device: MachineInfo / CompositeFeature / V1-V2 Controllers]
        Q[TOML BIOS Quirks 兜底] --> D
        D --> HAL[HAL: WMI Actor / EnergyDrv IOCTL / HID / Win32 & NVAPI]
    end
    HAL --> W[Windows / 官方签名驱动 / BIOS / EC]
```

公共协议、类型与错误定义由独立 Crate 共享。业务模块在同一个后台进程中运行，不为每个服务创建独立进程。

## 4. 各层职责与模块划分

### 4.1 UI 表现层（legion-ui）

负责渲染、交互、主题和窗口生命周期，不直接操作硬件。完全不关心具体机型，仅根据后台下发的能力表动态显示或隐藏功能卡片。

```text
legion-ui/
├── ui/
│   ├── app.slint
│   ├── pages/
│   │   ├── dashboard.slint
│   │   ├── performance.slint
│   │   ├── thermal.slint
│   │   ├── battery.slint
│   │   ├── gpu.slint
│   │   ├── automation.slint
│   │   ├── plugins.slint
│   │   └── settings.slint
│   ├── components/      # 卡片、图表、侧栏、模式选择器、风扇曲线
│   └── theme/           # 颜色、字号、间距、设计令牌
└── src/
    ├── bindings.rs
    └── window.rs
```

### 4.2 Application 应用层（legion-app）

负责 UI 与后台服务之间的协调，不持有硬件访问权限。

```text
legion-app/src/
├── viewmodels/         # 各页面状态转换
├── commands/           # 用户操作转换为请求
├── state/              # 设备、传感器、应用状态
├── ipc/                # 客户端封装、重连
├── events.rs           # 后台事件处理
└── config.rs           # UI 偏好
```

### 4.3 Service 业务服务层（legion-service）

| 模块 | 职责 |
|---|---|
| PerformanceService | 性能模式、CPU/GPU 功耗（调用 GodMode Controller） |
| ThermalService | 风扇曲线、散热策略 |
| MonitorService | 传感器采样、缓存、订阅（高频数据优先走 NVAPI/Win32） |
| BatteryService | 电池养护、快充、USB 关机供电 |
| GpuService | 混合模式、独显直连、独显进程监控与重置 |
| DisplayService | 刷新率、HDR、OD 屏幕超频、显示器设置 |
| KeyboardService | 白光/4区RGB/Spectrum 单键 RGB 背光、快捷键控制 |
| AutomationService | Trigger → Pipeline 事件驱动调度引擎 |
| DeviceService | `MachineInformation`、驱动健康状态与能力查询 |
| PluginService | Lua 脚本生命周期与权限管理 |
| ConflictService | 检测并管理 Lenovo Vantage / Legion Zone 等原版服务冲突 |
| Safety / Arbiter | 参数动态边界校验、控制仲裁、故障回退 |

```text
legion-service/src/
├── performance/
├── thermal/
├── monitor/
├── battery/
├── gpu/
├── display/
├── keyboard/
├── automation/
├── conflict/           # 原版软件服务检测与禁用/恢复
├── safety/
├── listeners/          # 电源、游戏进程、休眠/唤醒、Fn+Q/Fn+R WMI 热键
└── persistence/
```

### 4.4 Device 设备适配层（legion-device）

负责驱动健康检查、启动画像（`MachineInformation`）构建、单功能自探测与回退（`HardwareFeature` / `CompositeFeature`）、版本化控制器路由（V1/V2）以及 TOML Quirks 补丁应用。

```text
legion-device/src/
├── detection/
│   ├── machine_info.rs # 机型前缀、结构化 BIOS 版本（前缀+数字）、能力位掩码
│   ├── health_check.rs # 检查 EnergyDrv 与 WMI 提供程序是否就绪
│   └── cache.rs        # 基于 MachineType + BIOS 版本的本地能力缓存
├── features/           # 开关类功能（HardwareFeature / CompositeFeature）
│   ├── composite.rs    # 多实现自动回退组合器
│   ├── wmi_feature.rs
│   ├── driver_feature.rs
│   └── hid_feature.rs
├── controllers/        # 复杂业务版本化控制器（策略模式）
│   ├── godmode/        # V1（分散 WMI）与 V2（CapabilityID 动态范围）
│   ├── sensors/        # V1/V2/V3 传感器适配
│   └── gpu.rs
├── quirks.rs           # TOML Quirks 规则解析与覆盖
└── factory.rs
```

### 4.5 HAL 硬件抽象层（legion-hal）

负责四条底层硬件通道的访问及错误转换，不实现业务逻辑与调度策略。

| HAL 后端 | 底层技术 | 负责的硬件能力 |
|---|---|---|
| `wmi/` | `wmi` crate + 独立 OS 线程 Actor | 性能模式（`LenovoGameZoneData`）、能力掩码（`LenovoOtherMethod`）、自定义功耗/风扇（`LenovoFanTableData` / `LenovoCpuMethod` / `LenovoGpuMethod`）、`Fn+Q` 事件监听 |
| `energy_drv/` | `windows-rs`（`CreateFileW("\\\\.\\EnergyDrv")` + `DeviceIoControl`） | 电池养护、快充、USB 关机供电、翻盖开机、Fn 锁等 WMI 未暴露功能 |
| `hid/` | `hidapi` / `windows-rs` HID | 枚举 VID/PID，通过 HID Feature Report 控制 4 区 RGB / Spectrum 单键 RGB 键盘 |
| `win32/` & `nvapi/` | `windows-rs` + NVAPI FFI | 显示器刷新率/HDR、独显活跃进程监控与驱动重置、高频温度/功耗直读 |

```text
legion-hal/src/
├── traits/
├── backends/
│   ├── wmi/            # 独立 OS 线程 WMI Actor（独占 COM 生命周期）
│   ├── energy_drv/     # \\.\EnergyDrv IOCTL 封装
│   ├── hid/            # USB HID 报文收发
│   ├── win32/          # Display API 等
│   └── nvapi/          # NVIDIA GPU 监控与控制
├── error.rs
└── lib.rs
```

**WMI 线程模型约束：** `wmi` crate 同步阻塞且强依赖 COM 套间模型。HAL 内部启动 1 个独立 OS 线程执行 `COMLibrary::new()`，通过 `tokio::sync::mpsc` 的 `blocking_recv()` 串行处理 WMI 读写并通过 `oneshot` 异步回传结果；对外暴露的 `WmiHandle` 天然 `Send + Sync`，避免跨线程传递 COM 对象及并发写 EC 竞争。

## 5. 多机型适配（动态探测 + Quirks 兜底）

### 5.1 启动画像与探测流程

```mermaid
flowchart TD
    A[启动驱动健康检查: EnergyDrv & WMI] --> B[读取机型前缀与结构化 BIOS 版本]
    B --> C{本地 BIOS 指纹缓存有效?}
    C -->|是| G[加载缓存的 MachineInformation]
    C -->|否| D[调用 WMI 探测能力位掩码与特征]
    D --> E[运行 CompositeFeature 自动回退探测]
    E --> F[路由 GodMode/Sensors V1/V2 并动态读取硬件上下限]
    F --> H[写入本地 BIOS 指纹缓存]
    H --> G
    G --> I[应用 TOML Quirks 规则覆盖异常项]
    I --> J[初始化服务并向 UI 发布最终能力表]
```

- **驱动健康检查**：启动时检测系统中是否存在 `\\.\EnergyDrv`（联想官方电源管理驱动 `Lenovo ACPI-Compliant Virtual Power Controller`）及 `root\WMI` 下的联想私有类。若用户重装纯净版系统导致驱动缺失，通过 UI 明确提示缺失项而非静默报错。
- **结构化 BIOS 解析**：将 BIOS 版本（如 `KWCN36WW`）拆分为 `prefix = "KWCN"` 和 `version = 36`，便于后续精确比较版本大小。
- **BIOS 指纹缓存**：以 `MachineType + BiosVersion` 为指纹缓存探测结果，BIOS 更新后自动失效并重新探测。

### 5.2 `HardwareFeature` 与 `CompositeFeature` 抽象

所有简单硬件开关统一实现 `HardwareFeature` Trait，由各实现自行回答当前机器是否支持：

```rust
#[async_trait::async_trait]
pub trait HardwareFeature: Send + Sync {
    type State: Clone + Send + Sync;

    async fn is_supported(&self) -> bool;
    async fn get_state(&self) -> Result<Self::State, HalError>;
    async fn set_state(&self, state: Self::State) -> Result<(), HalError>;
}
```

对于跨代际底层通道不同的开关（如老款走 `EnergyDrv` IOCTL、新款改走 WMI），使用 `CompositeFeature<T>` 按优先级组合多个实现：启动时依次调用 `is_supported()`，锁定第一个返回 `true` 的实现接管后续读写，上层 Service 与 UI 完全无感。

### 5.3 版本化控制器（V1 / V2）与动态参数读取

像自定义模式（GodMode）和传感器（Sensors）等复杂业务，按联想 BIOS 协议演进拆分为版本化控制器：

- **GodModeControllerV1（早期机型）**：调用分散的 WMI 方法分别设置 CPU 长/短时功耗、温控墙与风扇表。
- **GodModeControllerV2（2023 及之后新机型）**：基于 `CapabilityID` 的通用键值接口（`GetFeatureValue` / `SetFeatureValue`）。
- **运行时动态边界读取**：在 V2 协议下，CPU PL1/PL2、GPU TGP 的最小值、最大值、步长、默认值以及默认风扇曲线均在运行时向 BIOS WMI 动态读取，不写死在代码或 TOML 中，实现同协议新机型“零适配”支持。

### 5.4 TOML Quirks 兜底机制

仅当动态探测失效或特定版本 BIOS 存在固件 Bug 时，才通过 `profiles/quirks/` 下的 TOML 规则进行精准干预：

```toml
# profiles/quirks/16irx8.toml 示例
[[quirk]]
model_prefix = "16IRX8"
bios_prefix = "KWCN"
bios_version_lt = 36          # 仅对 KWCN < 36 的老 BIOS 生效
disable_features = ["custom_fan_curve"]
reapply_custom_mode_on_resume = true
reason = "Old BIOS firmware ignores custom fan table"
```

| 机型差异场景 | 维护方式 |
|---|---|
| 沿用现有 WMI/EnergyDrv 协议的新机型 | **零配置**，动态探测与 V2 参数读取自动生效 |
| 老版本 BIOS 存在功能 Bug 或需唤醒重放 | 在 `profiles/quirks/` 新增 TOML Quirk |
| 某开关新增底层 WMI 方法 | 新增 `HardwareFeature` 实现并加入 `CompositeFeature` 列表 |
| 协议大改（如未来 V3） | 在 `legion-device/src/controllers/` 新增版本化控制器 |

## 6. 插件与扩展系统

精简为 **Lua 脚本插件 + TOML Quirks 补丁**，全部扩展受限于 Schema 校验或受控 Host API，不引入原生 DLL 注入与 WASM 多运行时开销。

### 6.1 扩展类型

| 类型 | 文件 | 用途 | 安全边界 |
|---|---|---|---|
| Quirk | `.toml` | 异常机型/BIOS 兼容补丁 | Schema 与规则校验 |
| Script | `.lua` | 自动化策略、自定义温控调度 | 受限 Lua 沙箱与 Host API |

### 6.2 插件管理模块

```text
legion-plugin/src/
├── manager.rs
├── manifest.rs
├── registry.rs
├── lifecycle.rs
├── permissions.rs
├── verifier.rs
├── host_api/
│   ├── device.rs
│   ├── sensor.rs
│   ├── performance.rs
│   ├── thermal.rs
│   └── events.rs
└── runtime/
    └── lua.rs
```

为避免循环依赖，插件宿主通过 `legion-plugin-sdk` 中定义的 Host API 抽象调用核心服务，由 Agent 入口组装具体实现；Service 不直接依赖插件运行时。

### 6.3 生命周期与沙箱约束

- **生命周期**：`Discover → Validate → Load → Register → Enable → Running → Disable → Unload`。
- **热停用与容错**：Lua 插件支持热停用与重载；停用或异常超限时注销订阅、清理控制租约、释放 Lua VM 并恢复经验证的安全策略。
- **沙箱限制**：禁用 `io`、`os`、`package.loadlib`、`debug` 等危险标准库，禁止文件、网络与进程调用，通过 `mlua` Hook 限制内存上限与单次回调指令数上限。

## 7. 进程、权限与 IPC

| 进程 | 权限 | 职责 | 生命周期 |
|---|---|---|---|
| `LegionUI.exe` | 普通用户 | Slint、ViewModel、IPC Client | 按需启动，关闭释放 |
| `LegionAgent.exe` | 管理员（用户会话） | 业务服务、适配器、自动化、插件、托盘、IPC Server | 后台常驻 |
| `LegionCLI.exe` | 普通/管理员 | 调试、诊断、命令行控制 | 按需启动 |

**权限与会话模型：**
- 采用 **Windows 任务计划程序（最高权限触发器）** 在用户登录时静默拉起 `LegionAgent.exe`，避免 UAC 弹窗。
- 不将全量 Agent 放入 Session 0 Windows Service，以规避 Session 0 无法直接控制显示器刷新率/HDR（`DisplayService`）及无法承载交互式托盘的限制。
- **跨权限 Named Pipe**：Agent 创建 Named Pipe 时显式配置安全描述符（DACL），允许当前登录用户（Medium Integrity）的 `LegionUI.exe` 建立连接，防止 `Access Denied`，同时不开放任意 WMI 透传调用。

**IPC 协议：**
采用 Request-Response + Event Push，使用长度前缀分帧、协议版本、请求 ID、超时、重连、消息大小限制及背压。重连后先获取完整状态快照，再接收增量事件。

```json
{"version":1,"id":1001,"method":"performance.set_mode","params":{"mode":"performance"}}
{"version":1,"id":1001,"result":{"mode":"performance"}}
{"version":1,"event":"sensor.updated","data":{"cpu_temp":65,"gpu_temp":48}}
```

## 8. 自动化与性能调度

采用 `Trigger（事件源） → Pipeline（动作链）` 模式：

```mermaid
flowchart TD
    A[游戏启动 / 电源变化 / 温度变化 / 休眠唤醒 / Fn热键] --> B[Event Bus]
    B --> C[Automation Engine]
    C --> D[内置 Pipeline / Lua 脚本]
    D --> E[策略仲裁与安全校验]
    E --> F[Performance / Thermal / Display Service]
    F --> G[CompositeFeature / V1-V2 Controller / HAL]
    G --> H[状态回读与事件发布]
```

| 优先级 | 控制来源 |
|---|---|
| P0 | 硬件安全保护 |
| P1 | 用户手动控制 / 物理热键（`Fn+Q`、`Fn+R`） |
| P2 | 内置自动化策略 |
| P3 | Lua 插件策略 |
| P4 | 默认策略 |

每种硬件资源设置单一写入仲裁点，采用控制租约、超时、冷却时间、防抖与迟滞机制。系统从休眠/现代待机唤醒后，根据机型 Quirk 自动回读状态或重新下发自定义功耗/风扇曲线。

## 9. Cargo Workspace 完整目录

保持 3 个 App + 10 个 Crate 的清晰分层结构：

```text
Legion-Rust/
├── Cargo.toml
├── apps/
│   ├── legion-desktop/       # UI 入口
│   ├── legion-agent/         # 后台入口与依赖组装（Composition Root）
│   └── legion-cli/           # CLI / 诊断
├── crates/
│   ├── legion-ui/
│   ├── legion-app/
│   ├── legion-service/
│   ├── legion-device/
│   ├── legion-hal/
│   ├── legion-plugin/
│   ├── legion-plugin-sdk/
│   ├── legion-ipc/
│   ├── legion-protocol/
│   └── legion-common/
├── profiles/
│   └── quirks/               # BIOS / 机型兜底补丁
├── plugins/
│   ├── official/
│   └── examples/
├── assets/
├── config/
├── tests/
│   ├── integration/
│   ├── mock_devices/
│   └── compatibility/
├── installer/
├── docs/
│   ├── architecture/
│   ├── hardware/
│   └── plugin-sdk/
└── README.md
```

### 9.1 依赖方向（编译期）

```mermaid
flowchart TD
    Desktop[legion-desktop] --> UI[legion-ui]
    UI --> App[legion-app]
    App --> IPC[legion-ipc]
    Agent[legion-agent] --> Service[legion-service]
    Agent --> Device[legion-device]
    Agent --> Plugin[legion-plugin]
    Agent --> IPC
    CLI[legion-cli] --> IPC
    Service --> HAL[legion-hal]
    Device --> HAL
    Plugin --> SDK[legion-plugin-sdk]
    IPC --> Protocol[legion-protocol]
    App --> Protocol
    Service --> Common[legion-common]
    HAL --> Common
    Protocol --> Common
    SDK --> Common
```

## 10. 设计模式汇总

| 层级 | 设计模式 |
|---|---|
| UI | MVVM、Observer |
| Application | Command、Observer |
| Service | Strategy、构造函数依赖注入 |
| Device | Composite（自动回退）、Strategy（V1/V2）、Adapter、Factory |
| HAL | Facade、Adapter、Actor（WMI） |
| Plugin | Plugin Architecture、Registry |
| Automation | Event Driven、Pipeline、Strategy |
| Quirks | Configuration Driven |
| IPC | Request-Response、Publish-Subscribe |

## 11. 轻量化与性能指标

| 指标 | 初期优化目标 |
|---|---|
| Agent 常驻内存 | ≤ 20 MB（未启用 Lua 插件） |
| UI 进程内存 | ≤ 60 MB（常规页面） |
| 空闲 CPU | ≤ 0.1% |
| UI 启动 | ≤ 500 ms |

**核心优化手段：**
- **单线程 Tokio Runtime**：Agent 使用 `Builder::new_current_thread()`，避免多线程栈内存开销。
- **避免高频 WMI 轮询**：温度、功耗、转速等监控数据优先走 NVAPI / Win32 直读，防止 `WmiPrvSE.exe` CPU 飙升；WMI 仅用于低频控制与事件监听。
- **Slint 渲染后端控制**：优先使用 FemtoVG 或 Software 渲染器，降低 UI 进程显存/内存占用，并防止 UI 启动时意外唤醒独显。
- **按需采样**：关闭 UI 后停止非必要传感器轮询，仅保留自动化策略所需的最低频率采样。

## 12. 安全与长期维护

- 未知机型只开启通过动态探测确认安全的功能，禁止通过试写寄存器探测。
- 核心保护和动态读取的硬件参数边界不可被 Lua 插件覆盖；通过 `ConflictService` 检测并处理原版控制软件的并发写入冲突。
- BIOS 更新后自动失效本地能力缓存并重新探测。
- 实现 `legion-cli diagnose` 生成脱敏诊断报告，包含驱动健康状态（`EnergyDrv` / WMI）、机型前缀、结构化 BIOS 版本、能力表、命中实现和必要错误日志，不默认收集序列号或用户信息。
- 使用 Mock HAL、Quirks 校验、IPC 测试和真机回归测试；参考 LLT 时核查对应仓库版本及开源许可证义务。

## 13. 开发路线

| 阶段 | 交付内容 |
|---|---|
| Phase 1 | Workspace、公共类型、日志、Named Pipe IPC（含 DACL）、Mock HAL |
| Phase 2 | WMI Actor、`EnergyDrv` IOCTL、驱动健康检查、`MachineInformation`、`CompositeFeature`、性能模式与电池养护 |
| Phase 3 | Slint UI、性能总览、实时监控（NVAPI/Win32）、动态能力适配、冲突检测 |
| Phase 4 | GodMode V1/V2（动态读取功耗/风扇上限）、GPU 切换、显示器控制、USB HID 键盘灯效、休眠唤醒与热键监听 |
| Phase 5 | Event Bus、Pipeline 调度引擎、仲裁、Lua 插件运行时与 Host API |
| Phase 6 | `legion-cli diagnose` 完善、社区 Quirks 收集、脚本插件文档与示例完善 |

## 14. 参考与待确认事项

- LLT 社区仓库：https://github.com/LenovoLegionToolkit-Team/LenovoLegionToolkit
- Slint：https://slint.dev/
- Rust Windows API：https://github.com/microsoft/windows-rs
- Lua Rust 绑定：https://github.com/mlua-rs/mlua

待确认：目标机型实际暴露的 WMI 方法与 `CapabilityID`、`EnergyDrv` IOCTL 控制码清单、键盘 HID VID/PID 列表及原版软件服务禁用清单。