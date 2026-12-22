# Legion Rust 文档导航

**简体中文** | [English](en/README.md)

本目录收录 Legion Rust 的正式文档，按**使用指南、开发者指南、架构与硬件、插件开发、维护与发版**五类受众组织。

## 目录结构

| 分类 | 文档 | 英文版 | 说明 |
| --- | --- | --- | --- |
| **使用指南** | [快速上手与宿主设置](guide/getting-started.md) | — | Mock 模式、真机运行、托盘、联想冲突组件与自启配置 |
| **使用指南** | [LegionCLI 命令参考](guide/cli.md) | — | 全部命令行子命令、参数说明与模拟调试示例 |
| **使用指南** | [自动化规则与游戏调度](guide/automation.md) | — | 通用自动化 Pipeline（TOML）与游戏自动调度配置 |
| **使用指南** | [已验证机型与兼容性说明](guide/supported-devices.md) | [EN](en/guide/supported-devices.md) | 动态能力探测前提、已实机验证机型列表与常见固件差异 |
| **使用指南** | [诊断与故障排查](guide/troubleshooting.md) | — | `--probe` / `diagnose` 脱敏诊断、常见权限与冲突排查 |
| **开发者指南** | [贡献指南](../CONTRIBUTING.md) | [EN](en/CONTRIBUTING.md) | 环境要求、`--mock` 开发流、工程红线与 PR 提交流程 |
| **开发者指南** | [如何新增一个硬件控制项](dev/adding-a-feature.md) | [EN](en/dev/adding-a-feature.md) | 从 `legion-common` / `legion-hal` 到 `legion-ui` / `legion-cli` 的跨层实战清单 |
| **开发者指南** | [测试与回归验证指南](dev/testing.md) | [EN](en/dev/testing.md) | 全量单测、无头 Slint UI 测试、游戏调度与跨仓插件夹具回归 |
| **开发者指南** | [桌面 UI 踩坑与防回归记录](ui/pitfalls.md) | — | Slint 1.19 + winit 0.30 实际问题复盘与回归测试约束 |
| **架构与硬件** | [软件架构概览](architecture/overview.md) | — | Workspace 分层、双进程 IPC、独显按需采样与安全边界 |
| **架构与硬件** | [BIOS 兼容规则（Quirks）](hardware/quirks.md) | — | 固件差异规避规则格式、校验与社区提交流程 |
| **架构与硬件** | [新机型硬件探测与适配贡献指南](hardware/contributing-hardware.md) | [EN](en/hardware/contributing-hardware.md) | 只读探测采集、脱敏检查、提交适配 Issue 与编写 Quirks 规则 |
| **架构与硬件** | [82WM 实机接口清单](hardware/hardware_interfaces_82wm.md) | — | Legion R9000P ARX8（82WM）WMI / `EnergyDrv` / 显示与外设接口记录 |
| **插件开发** | [Lua 插件 SDK v3](plugin-sdk/README.md) | — | 事件插件、声明式 UI 扩展点、私有存储与游戏库扫描沙箱规范 |
| **维护与发版** | [构建、打包与签名发布](maintainers/release-and-signing.md) | [EN](en/maintainers/release-and-signing.md) | 静态 CRT 构建、Inno Setup 打包、Ed25519 双密钥签名与多源镜像运维 |

## 其他说明

- **社区与安全**：[安全政策](../SECURITY.md)（[EN](en/SECURITY.md)）、[变更日志](../CHANGELOG.md)（[EN](en/CHANGELOG.md)）、[行为准则](../CODE_OF_CONDUCT.md)（[EN](en/CODE_OF_CONDUCT.md)）。
- **AI Agent 工程规范**：仓库根目录 [AGENTS.md](../AGENTS.md) 与 [crates/legion-ui/AGENTS.md](../crates/legion-ui/AGENTS.md)。
- **独立插件仓库**：[wxz0/legion-rust-plugins](https://github.com/wxz0/legion-rust-plugins) 与 [插件贡献指南](https://github.com/wxz0/legion-rust-plugins/blob/main/CONTRIBUTING.md)。
- **本地草稿目录**：`docs/plan/` 由 `.gitignore` 排除，仅用于本地临时规划，不纳入版本控制。
