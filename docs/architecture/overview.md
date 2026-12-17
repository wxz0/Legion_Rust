# Legion Rust 软件架构概览

Legion Rust 是面向联想拯救者的 Windows 轻量化性能控制工具（Rust Edition 2024，GPL-3.0-only）。整体采用**零自研内核驱动、双进程权限分离、动态能力探测优先、TOML Quirks 兜底**的架构设计。

## 1. 核心架构原则

- **零自研内核驱动**：全部硬件通信复用 Windows 原生 API、官方签名驱动（Lenovo WMI、`\\.\EnergyDrv` IOCTL）、标准 USB HID 与 NVIDIA NVAPI，避免 HVCI 拦截与游戏反作弊冲突。
- **双进程权限分离**：
  - `LegionAgent.exe`（管理员权限）：常驻后台、管理托盘、承载硬件访问、自动化引擎、游戏调度、OSD 协调与 Lua 插件沙箱，通过带显式 DACL 的 Windows 命名管道对外提供服务。
  - `LegionUI.exe` 与 `LegionCLI.exe`（普通用户权限）：不直接接触硬件，通过命名管道订阅状态快照并提交控制命令；关闭界面窗口即释放全部 UI 内存。
- **动态探测优先 + Quirks 兜底**：按机型与 BIOS 版本缓存固件能力掩码，版本变化自动重探测；已确认的固件缺陷通过 [BIOS 兼容规则](../hardware/quirks.md) 做精准规避。
- **独显按需采样红线**：仅在「性能总览」与「显卡与显示」活跃时请求独显数据；独显休眠或电源状态未知时不加载 NVAPI；切页、最小化或关闭窗口释放订阅；「电池与电源」及插件页不触发独显轮询。
- **硬件写入安全**：手动控制优先于自动化与插件；所有写入必须通过驱动健康、供电条件、冲突服务与固件范围/步长校验。

## 2. 进程与数据流

```mermaid
flowchart TD
    subgraph Client["用户态客户端（普通权限）"]
        UI["LegionUI.exe（Slint 桌面界面）"]
        CLI["LegionCLI.exe（命令行客户端）"]
        APP["legion-app（状态、命令、诊断、IPC 客户端）"]
        UI --> APP
        CLI --> APP
    end

    APP <-->|"Windows Named Pipe（显式 DACL + 版本化协议）"| IPC

    subgraph Agent["LegionAgent.exe（管理员权限后台进程）"]
        IPC["legion-ipc（服务端）"] --> SVC["legion-service（业务编排、仲裁、自动化、游戏调度）"]
        PLUGIN["legion-plugin（Lua 5.4 沙箱 / UI / 游戏发现）"] --> SVC
        TRAY["系统托盘 / 宿主服务管理 / OSD 运行时"] --> SVC
        SVC --> DEV["legion-device（动态探测、CompositeFeature、Quirks）"]
        DEV --> HAL["legion-hal（WMI Actor / EnergyDrv / HID / Win32 / NVAPI / Mock）"]
    end

    HAL --> OS["Windows / 官方签名驱动 / BIOS / EC"]
```

## 3. Workspace 模块划分

仓库由 **3 个可执行目标（`apps/`）** 与 **12 个分层库（`crates/`）** 组成：

### 可执行目标（`apps/`）

| 包名 | 产物 | 职责 |
| --- | --- | --- |
| `legion-agent` | `LegionAgent.exe` | 后台常驻 Agent、命名管道服务、系统托盘、游戏调度、OSD 运行时与宿主设置管理 |
| `legion-desktop` | `LegionUI.exe` | Slint 桌面控制界面薄入口（单实例互斥锁、调用 `legion-ui`） |
| `legion-cli` | `LegionCLI.exe` | 命令行控制、诊断导出、插件校验与安装器辅助入口 |

### 分层库（`crates/`）

| Crate | 分层职责 |
| --- | --- |
| `legion-common` | 领域模型、快照结构、能力定义、通用校验（功耗/风扇表/游戏调度/OSD/插件发现） |
| `legion-protocol` | 客户端与 Agent 间的版本化请求/响应/错误协议定义与帧限制 |
| `legion-ipc` | Windows 命名管道服务端与客户端、跨权限安全描述符（DACL）与异步分帧传输 |
| `legion-hal` | 硬件抽象层：`Hardware` trait、WMI、EnergyDrv、HID、Win32 显示/电源/电池/内存、NVAPI 与 `MockHardware` |
| `legion-device` | 机型与 BIOS 画像、动态能力探测、多版本固件策略回退与 TOML BIOS Quirks 加载 |
| `legion-service` | 核心业务服务：控制仲裁、手动优先、状态快照发布、通用自动化 Pipelines、游戏调度与插件发现注册表 |
| `legion-app` | 客户端应用层：IPC 连接封装、命令提交、事件订阅与脱敏诊断报告生成 |
| `legion-ui` | Slint 1.19 桌面界面（软件渲染）、列表原地差分更新、按需采样路由与离线 UI 测试（详见 [crates/legion-ui/AGENTS.md](../../crates/legion-ui/AGENTS.md)） |
| `legion-plugin` | 基于 `mlua`（Lua 5.4）的受限插件运行时：事件回调、声明式 UI 扩展点与游戏库扫描沙箱 |
| `legion-plugin-sdk` | 插件清单、UI 槽位与扩展契约共享类型定义 |
| `legion-trust` | Ed25519 公钥管理、签名校验与包完整性核验 |
| `legion-update` | Release 清单解析、签名校验与更新检查逻辑 |

## 4. 关键技术选型与版本约束

- **UI 渲染**：`slint` 与 `slint-build` 在根 `Cargo.toml` 锁定为 `=1.19.1`，默认使用软件渲染（`renderer-software` + `backend-winit`），避免界面本身触发独显唤醒。
- **异步运行时**：`tokio` 单线程运行时（`current_thread`）压低常驻内存，阻塞型 WMI/扫描任务隔离在专用线程执行。
- **脚本扩展**：仅内置裁剪标准库的 Lua 5.4（`mlua` vendored），限制单 VM 内存（1 MiB）与单次回调指令预算，不引入 Native DLL 或 WASM 运行时。
- **硬件协议参考**：WMI 方法与 EnergyDrv 电池协议参考 [Lenovo Legion Toolkit (`ab16eb1`)](https://github.com/LenovoLegionToolkit-Team/LenovoLegionToolkit/tree/ab16eb1b7972eee998cd845a7ca0b2c5c5e67997)。
