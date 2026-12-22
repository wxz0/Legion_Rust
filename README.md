<div align="center">

<img src="assets/legion.png" width="72" alt="Legion Rust" />

# Legion Rust

**面向联想拯救者的极简低内存 Windows 性能控制工具**

**简体中文** | [English](README.en.md)

[![Windows CI](https://github.com/wxz0/Legion_Rust/actions/workflows/ci.yml/badge.svg)](https://github.com/wxz0/Legion_Rust/actions/workflows/ci.yml)
[![Latest Release](https://img.shields.io/github/v/release/wxz0/Legion_Rust)](https://github.com/wxz0/Legion_Rust/releases)
[![License: GPL-3.0-only](https://img.shields.io/badge/License-GPL--3.0--only-blue.svg)](LICENSE)
[![Platform: Windows 10/11 x64](https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-0078D6.svg)](#安装与使用)

</div>

---

**Legion Rust** 是一款使用 Rust 编写的轻量化联想拯救者控制工具，旨在以**极低的内存与资源开销**替代臃肿的原厂控制软件。目前已实现 Lenovo Vantage / Legion Zone 的**绝大多数核心功能**，且底层**全面调用联想官方签名接口、NVIDIA 官方接口与 Windows 原生 API，零自研内核驱动**。

## 为什么选择 Legion Rust？

### 1. 极致低内存占用与低功耗设计
- **原生 Rust，零重型运行时**：不依赖 Electron、WebView2 或 .NET 运行时，后台 `LegionAgent` 基于单线程 `tokio` 运行时压低常驻开销。
- **双进程分离，关窗即释放 UI 内存**：`LegionAgent.exe` 仅在托盘保持极轻量常驻；桌面端 `LegionUI.exe` 采用 Slint 软件渲染，关闭窗口后立即释放全部界面内存。
- **空闲自动内存回收**：当实时监控停止且游戏调度处于空闲状态约 10 秒后，后台 Agent 会主动释放自身可回收内存及闲置 WMI 组件，长期待机几乎零存在感。
- **独显按需采样红线**：界面本身不唤醒独显；仅停留在「性能总览」或「显卡与显示」页时按需请求 NVIDIA 独显数据，切页、最小化或关闭窗口立即释放订阅，独显休眠或电源状态未知时不加载 NVAPI，「电池与电源」与「插件」页严禁触发独显轮询。

### 2. 官方核心功能大部分已实现

| 功能分类 | 已实现能力 |
| --- | --- |
| **性能与散热控制** | 安静 / 均衡 / 野兽 / 自定义模式切换；自定义功耗墙（PL1 / PL2 / Peak / CrossLoad / TGP / Dynamic Boost 等）与温度墙；命名功耗预设；10 点固件风扇曲线编辑与风扇全速 |
| **CPU / GPU 超频** | 适配 Legion Zone 官方协议：GPU 核心/显存频率偏移、应用官方默认与归零重置（含拔电/切档/休眠恢复保护）；AMD PBO 参数（Scalar / Boost Clock Override / Curve Optimizer）识别与固件开放项调节 |
| **显卡、显示与悬浮窗（OSD）** | 混合 / 独显直连 / 纯核显切换与混合模式独显重启；内屏刷新率与亮度调节；HDR / Overdrive 开关；NVML + NVAPI 双通道 GPU 遥测、动态 CPU 实时频率与游戏悬浮性能监控（常驻 / 仅游戏内） |
| **电池与电源策略** | 电池养护（限充）与快充互斥切换、夜间充电、关机 USB 供电、翻盖开机、通电即开机、电池健康度 / 满充与设计容量 / 循环次数 / 充放电功率读取 |
| **键盘背光与外设锁** | 按实机探测展示白光背光、四区 RGB 静态色或 Spectrum 亮度；A 面 Logo 灯；Fn 锁 / Win 键锁 / 触控板锁 |
| **自动化与游戏调度** | TOML 通用自动化规则引擎；按游戏档案自动切档与延迟恢复（手动控制优先）；游戏库发现与内存清理 |
| **插件扩展与冲突管理** | 受限 Lua 5.4 插件沙箱（SDK v3：事件 / 声明式 UI / 游戏发现）；一键无损暂停与恢复 Vantage / Legion Zone / Legion Space 冲突服务与开机自启；管理员计划任务自启 |

### 3. 底层全面调用官方接口，零自研内核驱动

Legion Rust **不编写、不安装任何自研 `.sys` 内核驱动**，兼容 Windows 内存完整性（HVCI）且不与游戏反作弊系统冲突：

| 控制领域 | 底层调用的官方 / 系统原生接口 |
| --- | --- |
| 性能模式、自定义功耗墙、温度墙、风扇曲线、CPU 超频 | **联想官方 ACPI WMI**（`root\WMI`：`LENOVO_GAMEZONE_DATA`、`LENOVO_OTHER_METHOD`、`LENOVO_CAPABILITY_DATA_00/01`、`LENOVO_FAN_TABLE_DATA`、`LENOVO_CPU_OVERCLOCKING_DATA` 等） |
| 电池养护/快充、扩展电池信息、白光键盘背光、电源策略 | **联想官方签名电源驱动**（`\\.\EnergyDrv` / `ACPIVPC` IOCTL） |
| 四区 RGB / Spectrum 键盘背光 | **Windows 标准 USB HID** 接口 |
| 独显遥测与 GPU 频率偏移超频 | **NVIDIA 官方驱动接口**（NVML + NVAPI 双通道，按需加载） |
| 刷新率、HDR、亮度、电池基础信息、进程与内存管理 | **Windows 原生 API**（CCD `DisplayConfig`、`WmiMonitorBrightness`、Battery Class IOCTL、Win32 API） |

> 所有真机硬件写入均遵循**手动控制优先**，并在写入前经过驱动健康检查、供电条件校验、联想冲突服务检测以及固件实时范围/步长校验，配合按机型与 BIOS 版本的动态能力探测与 Quirks 兜底保障安全。

---

## 安装与使用

1. 前往 [GitHub Releases](https://github.com/wxz0/Legion_Rust/releases) 下载最新安装包 `Legion-Setup.exe`（支持自定义安全安装路径与中文本地安装/卸载向导）。
2. 软件内置基于 Ed25519 验签与 SHA-256 校验的自动更新（支持 GitHub / Cloudflare R2 / Gitee 多源自动切换）。
3. 如本机同时运行了 Lenovo Vantage、Legion Zone 或 Legion Space，可在桌面端 **「设置与诊断 → 联想冲突组件 / 联想开机自启」** 中无损暂停或禁用，卸载时可一键恢复原始状态。
4. 完整使用说明见 [快速上手与宿主设置](docs/guide/getting-started.md) 与 [诊断与故障排查](docs/guide/troubleshooting.md)。

---

## 从源码运行与参与开发

欢迎所有开发者与拯救者用户参与维护！**即使没有联想拯救者真机，也可以通过内置的 `--mock` 模式完整开发与测试 UI、CLI、自动化和插件功能。**

环境要求：Windows 10/11 (x64)、Rust 1.85+（Edition 2024）、Visual Studio Build Tools（MSVC + Windows SDK）。完整步骤请见 [贡献指南（CONTRIBUTING.md）](CONTRIBUTING.md)。

### 1. 模拟设备模式（默认开发与安全体验）

模拟状态保存在 Agent 进程内存中，不触碰任何真实硬件。在两个 PowerShell 终端分别运行：

```powershell
# 终端 1：启动模拟后台 Agent
cargo run -p legion-agent -- --mock
```

```powershell
# 终端 2：启动桌面界面或执行 CLI 命令
cargo run -p legion-desktop -- --mock
cargo run -p legion-cli -- --mock status
cargo run -p legion-cli -- --mock set-mode quiet
cargo run -p legion-cli -- --mock battery-conservation on
cargo run -p legion-cli -- --mock watch
```

### 2. 真机只读探测与运行

```powershell
# 只读探测（输出机型、BIOS、驱动健康、能力掩码与冲突服务，不写入任何硬件）
cargo run -p legion-agent -- --probe
```

在同一 Windows 登录会话中，以**管理员权限**运行 `cargo run -p legion-agent`（或 `LegionAgent.exe`），再以**普通权限**运行 `cargo run -p legion-desktop` 或 `cargo run -p legion-cli -- status`。

### 3. 提交前验证

```powershell
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

修改游戏自动调度或桌面编辑器同步逻辑时，补充运行隔离回归脚本：

```powershell
.\apps\legion-agent\tests\mock_scheduler.ps1 -DesktopEditor
```

---

## 文档导航

完整目录见 [docs/README.md](docs/README.md)：

- **使用指南**
  - [快速上手与宿主设置](docs/guide/getting-started.md)（启动参数、托盘、联想冲突组件与自启）
  - [LegionCLI 命令参考](docs/guide/cli.md)（完整子命令与模拟示例）
  - [自动化规则与游戏自动调度](docs/guide/automation.md)（TOML 规则、游戏档案与内存清理）
  - [已验证机型与兼容性说明](docs/guide/supported-devices.md)（[English](docs/en/guide/supported-devices.md)）
  - [诊断与故障排查](docs/guide/troubleshooting.md)（`--probe` / `diagnose` 与常见问题）
- **架构、硬件与开发**
  - [软件架构概览](docs/architecture/overview.md)（3 个可执行程序 + 12 个分层 Crate、双进程 IPC 与安全边界）
  - [如何新增一个硬件控制项](docs/dev/adding-a-feature.md)（[English](docs/en/dev/adding-a-feature.md)）与 [测试与回归验证指南](docs/dev/testing.md)（[English](docs/en/dev/testing.md)）
  - [BIOS 兼容规则（Quirks）](docs/hardware/quirks.md)、[新机型适配贡献指南](docs/hardware/contributing-hardware.md)（[English](docs/en/hardware/contributing-hardware.md)）与 [82WM 实机接口清单](docs/hardware/hardware_interfaces_82wm.md)
  - [Lua 插件 SDK v3](docs/plugin-sdk/README.md) 与 [独立插件仓库](https://github.com/wxz0/legion-rust-plugins)
  - [桌面 UI 踩坑与防回归记录](docs/ui/pitfalls.md)
  - [维护者构建、打包与签名发布指南](docs/maintainers/release-and-signing.md)（[English](docs/en/maintainers/release-and-signing.md)）
- **社区与维护**
  - [贡献指南](CONTRIBUTING.md)（[English](docs/en/CONTRIBUTING.md)）
  - [安全政策与漏洞上报](SECURITY.md)（[English](docs/en/SECURITY.md)）
  - [变更日志](CHANGELOG.md)（[English](docs/en/CHANGELOG.md)）
  - [行为准则](CODE_OF_CONDUCT.md)（[English](docs/en/CODE_OF_CONDUCT.md)）

---

## 许可证与致谢

- 主仓库代码采用 **`GPL-3.0-only`** 许可，详见 [LICENSE](LICENSE) 与 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)。
- WMI 方法与 `EnergyDrv` 电池协议参考 [Lenovo Legion Toolkit (`ab16eb1`)](https://github.com/LenovoLegionToolkit-Team/LenovoLegionToolkit/tree/ab16eb1b7972eee998cd845a7ca0b2c5c5e67997)（[上游许可证](https://github.com/LenovoLegionToolkit-Team/LenovoLegionToolkit/blob/ab16eb1b7972eee998cd845a7ca0b2c5c5e67997/LICENSE)）。
