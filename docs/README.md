# Legion Rust 文档导航

本目录收录 Legion Rust 的正式文档，按使用指南、架构基线、硬件兼容、插件开发与桌面 UI 规范分类维护。

## 目录结构

| 分类 | 文档 | 说明 |
| --- | --- | --- |
| 使用指南 | [快速上手与宿主设置](guide/getting-started.md) | Mock 模式、真机运行、托盘、联想冲突组件与自启配置 |
| 使用指南 | [LegionCLI 命令参考](guide/cli.md) | 全部命令行子命令、参数说明与模拟调试示例 |
| 使用指南 | [自动化规则与游戏调度](guide/automation.md) | 通用自动化 Pipeline（TOML）与游戏自动调度配置 |
| 使用指南 | [诊断与故障排查](guide/troubleshooting.md) | `--probe` / `diagnose` 脱敏诊断、常见权限与冲突排查 |
| 架构基线 | [软件架构概览](architecture/overview.md) | Workspace 分层、双进程 IPC、独显按需采样与安全边界 |
| 架构基线 | [构建、打包与签名发布](architecture/release-and-signing.md) | Release 脚本、Inno Setup 打包、Ed25519 签名与自动更新校验 |
| 硬件兼容 | [BIOS 兼容规则（Quirks）](hardware/quirks.md) | 固件差异规避规则格式、校验与社区提交流程 |
| 硬件兼容 | [82WM 实机接口清单](hardware/hardware_interfaces_82wm.md) | Legion R9000P ARX8（82WM）WMI / EnergyDrv / 显示与外设接口记录 |
| 插件开发 | [Lua 插件 SDK v2](plugin-sdk/README.md) | 事件插件、声明式 UI 扩展点与游戏库扫描插件规范 |
| 桌面 UI | [UI 踩坑与防回归记录](ui/pitfalls.md) | Slint 1.19 + winit 0.30 实际问题复盘与回归测试约束 |

## 其他目录说明

- 仓库根目录 [AGENTS.md](../AGENTS.md) 与 [crates/legion-ui/AGENTS.md](../crates/legion-ui/AGENTS.md)：面向 AI Coding Agent 的构建、安全与 UI 工程规范。
- [独立插件仓库](https://github.com/wxz0/legion-rust-plugins) 与 [插件贡献指南](https://github.com/wxz0/legion-rust-plugins/blob/main/CONTRIBUTING.md)：官方与社区签名插件的源码、模板、打包和发布文档。
- `docs/plan/`：本地开发规划与交接草稿目录，由 `.gitignore` 排除，不纳入版本控制。
