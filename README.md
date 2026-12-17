# Legion Rust

面向联想拯救者的 Windows 轻量化性能控制工具（Rust Workspace，3 个可执行程序 + 12 个分层库）。后台 `LegionAgent` 保持运行，桌面端 `LegionUI`（Slint 软件渲染）与 `LegionCLI` 通过带显式权限控制的本机命名管道连接，零自研内核驱动。

主仓库代码采用 `GPL-3.0-only` 许可，详见 [LICENSE](LICENSE) 与 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)。WMI 方法与 EnergyDrv 电池协议参考 [Lenovo Legion Toolkit (`ab16eb1`)](https://github.com/LenovoLegionToolkit-Team/LenovoLegionToolkit/tree/ab16eb1b7972eee998cd845a7ca0b2c5c5e67997)（[上游许可证](https://github.com/LenovoLegionToolkit-Team/LenovoLegionToolkit/blob/ab16eb1b7972eee998cd845a7ca0b2c5c5e67997/LICENSE)）。

## 核心特性

- **性能与散热控制**：性能模式切换、自定义功耗墙（PL1 / PL2 / TGP 等）与命名预设、固件风扇曲线与风扇表校验。
- **独显按需采样**：仅「性能总览」与「显卡与显示」按需请求首张 NVIDIA 独显数据；休眠或电源未知时不加载 NVAPI；切页、最小化或关闭窗口释放订阅；电池页与插件页不触发独显轮询。
- **显卡、显示与外设**：混合/独显切换、内屏刷新率与亮度、HDR / Overdrive、悬浮性能监控（OSD）、电池养护与快充、白光/RGB 键盘背光、Logo 灯与 Fn/Win/触控板锁。
- **自动化与游戏自动调度**：TOML 通用规则引擎、按游戏档案自动切档与延迟恢复、内存清理与隔离回归测试。
- **安全扩展与宿主管理**：受限 Lua 5.4 插件沙箱（事件、声明式 UI、游戏库扫描）、联想官方冲突服务/自启管理与管理员计划任务自启。

## 快速上手

### 1. 模拟设备模式（开发与安全体验）

在两个 Windows 终端分别运行，模拟状态保存在 Agent 进程内存中，不触碰真实硬件：

```powershell
cargo run -p legion-agent -- --mock
```

```powershell
cargo run -p legion-desktop -- --mock
cargo run -p legion-cli -- --mock status
cargo run -p legion-cli -- --mock set-mode quiet
cargo run -p legion-cli -- --mock battery-conservation on
cargo run -p legion-cli -- --mock watch
```

### 2. 真机探测与运行

```powershell
# 只读探测（输出机型、BIOS、驱动健康与冲突服务，不写入硬件）
cargo run -p legion-agent -- --probe
```

在同一 Windows 登录会话中，以**管理员权限**运行 `cargo run -p legion-agent`（或 `LegionAgent.exe`），再以**普通权限**运行 `cargo run -p legion-desktop` 或 `cargo run -p legion-cli -- status`。真机写入按运行时能力、供电状态、固件范围与联想冲突组件状态安全放行。

## 文档导航

完整文档见 [docs/README.md](docs/README.md)：

- **使用指南**
  - [快速上手与宿主设置](docs/guide/getting-started.md)（启动参数、托盘、联想冲突组件与自启）
  - [LegionCLI 命令参考](docs/guide/cli.md)（完整子命令与模拟示例）
  - [自动化规则与游戏自动调度](docs/guide/automation.md)（TOML 规则、游戏档案与内存清理）
  - [诊断与故障排查](docs/guide/troubleshooting.md)（`--probe` / `diagnose` 与常见问题）
- **架构与开发**
  - [软件架构概览](docs/architecture/overview.md)（Workspace 分层、双进程 IPC 与安全边界）
  - [构建、打包与签名发布](docs/architecture/release-and-signing.md)（Release 脚本、Inno Setup 与 Ed25519 验签）
  - [BIOS 兼容规则（Quirks）](docs/hardware/quirks.md) 与 [82WM 接口清单](docs/hardware/hardware_interfaces_82wm.md)
  - [Lua 插件 SDK v2](docs/plugin-sdk/README.md) 与 [独立插件仓库](https://github.com/wxz0/legion-rust-plugins)
  - [桌面 UI 踩坑与防回归记录](docs/ui/pitfalls.md)

## 验证

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

修改游戏自动调度或编辑器配置同步逻辑时，补充运行隔离回归脚本：

```powershell
.\apps\legion-agent\tests\mock_scheduler.ps1 -DesktopEditor
```
