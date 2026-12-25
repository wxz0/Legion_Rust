# 变更日志（Changelog）

**简体中文** | [English](docs/en/CHANGELOG.md)

本文档记录 **Legion Rust** 的主要版本演进，格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，版本号遵循 [语义化版本（Semantic Versioning）](https://semver.org/lang/zh-CN/)。各版本的完整发布说明位于 `release-notes/` 目录及 [GitHub Releases](https://github.com/wxz0/Legion_Rust/releases)。

---

## [Unreleased]

---

## [0.1.11] - 2026-12-25

详见 [release-notes/v0.1.11.md](release-notes/v0.1.11.md)。

### Added

- 支持单独检查插件更新、查看更新说明、跳过指定版本并确认新增权限。
- 支持批量更新、重试失败项，以及回退到保留的上一版本。

---

## [0.1.10] - 2026-12-25

详见 [release-notes/v0.1.10.md](release-notes/v0.1.10.md)。

### Changed

- 游戏扫描会合并 Windows 记录和插件结果。手动扫描后，可将待确认程序加入草稿或忽略。
- 游戏列表显示程序图标，搜索和恢复忽略项移至独立工具栏，改善窄窗口布局。

---

## [0.1.9] - 2026-12-23

详见 [release-notes/v0.1.9.md](release-notes/v0.1.9.md)。

### Changed

- 「插件与扩展」新增「已安装」「插件市场」「本地插件」三个页签。可搜索插件、查看版本和状态，并在「已安装」统一管理官方与本地插件。首次进入市场会自动获取目录，失败后可手动重试。
- 「设置」按常规、启动、联想官方软件、关于与诊断组织选项。页面顶部集中显示应用版本、更新进度及下载或安装入口。检测到联想官方软件正在运行时，会自动展开对应详情。
- 游戏悬浮窗按已开启的指标请求监控数据，并减少文字绘制和 1% Low 帧率计算的开销。桌面端只在需要显示时枚举独显进程。
- 游戏运行期间暂停定期游戏库扫描，游戏结束后延迟 30 秒恢复。内置游戏库的定期扫描间隔调为 2 分钟。

### Fixed

- 实时 CPU 频率优先使用 Windows 内核提供的处理器性能数据。数据不可用时回退到系统报告的频率。
- 改善游戏切换时的独显进程识别。缓存身份失效时会重新探测，避免把已退出或 PID 被复用的进程继续识别为游戏。

---

## [0.1.8] - 2026-12-22

详见 [release-notes/v0.1.8.md](release-notes/v0.1.8.md)。

### Added

- 「性能调优」支持保存多套命名配置，每套可设置 CPU 和 GPU 功耗及温度上限、风扇策略和 Windows 电源计划。可在其他性能模式下编辑，切入自定义模式时应用选用的配置。
- 游戏自动调度可为游戏指定一套自定义配置，也可跟随当前选用的配置。

### Changed

- 游戏库目录支持批量授权，重新扫描会等待游戏调度编辑器可接收结果后再更新列表。
- 桌面端按自动更新偏好在启动后及运行期间检查更新，运行期间的检查间隔在约 3 小时上下浮动。
- 旧版桌面功耗预设和旧游戏规则中单独保存的功耗与风扇设置需要在新版中重新配置。

### Fixed

- 游戏结束时保留用户手动选择的 Windows 电源计划。
- 自定义配置应用成功后才更新生效状态。进入自定义模式后若配置应用失败，可从页面重新应用。
- 已删除的配置 ID 不再分配给新配置，避免旧游戏规则关联到无关的配置。

### Documentation

- 补充双语贡献指南、维护手册、社区规范和 Issue 模板。修订 Lua 插件 SDK v3、自定义安装路径和 82WM 硬件接口说明。

---

## [0.1.7] - 2026-12-22

详见 [release-notes/v0.1.7.md](release-notes/v0.1.7.md)。

### Changed & Optimized
- **硬件监控**：修复部分处理器 CPU 频率始终显示基准频率的问题，首页与游戏悬浮窗统一每秒刷新动态睿频/降频后的实时频率，采集失败时自动回退。
- **后台内存优化**：监控停止且游戏调度空闲约 10 秒后，后台 Agent 主动释放可回收内存及闲置 WMI 组件，重连、监控恢复或进入游戏时自动取消/延后。
- **多源分发可靠性**：主程序发布与 Gitee / Cloudflare R2 镜像同步解耦运行；完善 R2 插件包与目录的定期巡检、SHA-256 校验与失败重试补传机制。

### Fixed
- 修复插件游戏发现集成测试未正确使用隔离 Mock 目录的问题，完善测试覆盖。

---

## [0.1.6] - 2026-12-19

详见 [release-notes/v0.1.6.md](release-notes/v0.1.6.md)。

### Added
- **Lua 插件 SDK v3 与游戏发现**：支持声明式游戏发现 Provider、注册表提示与安全已知目录占位符；新增受限 JSON/XML 解析、插件私有 KV 存储与用户目录授权能力。
- 更新桌面端插件 UI 与游戏自动调度编辑器，支持插件自定义发现配置。
- 改进 Steam、Epic、EA、Ubisoft 等游戏库发现流程与测试覆盖。

### Changed
- 优化插件发现、运行时与自动调度状态同步，完善桌面端插件配置界面与错误处理。

---

## [0.1.5] - 2026-12-19

详见 [release-notes/v0.1.5.md](release-notes/v0.1.5.md)。

### Added
- **Cloudflare R2 多源分发**：GitHub Actions 正式发布同步上传至 Cloudflare R2，客户端支持 GitHub / R2 / Gitee 自动故障切换，沿用 Ed25519 签名与 SHA-256 校验。
- 插件镜像补传工作流同时支持 Gitee 与 R2，并配置分级缓存策略。

---

## [0.1.4] - 2026-12-18

详见 [release-notes/v0.1.4.md](release-notes/v0.1.4.md)。

### Added
- **GPU 超频**：在「性能调优」页新增 GPU 超频页签，支持核心/显存频率偏移、官方默认参数、归零重置、自动识别固件范围与步长，以及拔电/切模式/休眠恢复/异常退出保护。
- **CPU 超频**：新增 CPU 超频页签，适配 Legion Zone 官方协议与 AMD PBO（Scalar / Boost Clock Override / Curve Optimizer）识别与状态展示。
- **联想服务管理**：新增 `LenovoLightingService` 自启动禁用与恢复支持。
- **NVML + NVAPI 双通道监控**：GPU 功耗优先使用 NVML 并自动回退 NVAPI，温度/利用率/频率/显存增加 NVML 备用读取，保持独显按需采样红线。

### Changed & Fixed
- 统一桌面端视觉风格、分段控件与游戏调度表单布局。
- 修复部分机型悬浮窗 GPU 功耗显示 `--`、GPU 超频页签未显示、超频开关状态不同步、CPU 超频功能 ID 识别等问题。

---

## [0.1.3] - 2026-12-17

详见 [release-notes/v0.1.3.md](release-notes/v0.1.3.md)。

### Added
- 后台定期同步 Windows 识别的游戏记录至游戏清单，并保留用户正在编辑的配置及删除记忆。
- 桌面端「设置」页新增版本更新提示与安装前更新内容预览。
- 安装向导支持自定义安全安装路径及桌面/开始菜单快捷方式选项；中文卸载向导支持保留个人配置与按需恢复联想启动项。

---

## [0.1.0] ~ [0.1.2] - 2026-12-16 ~ 2026-12-17

- 首个公开迭代系列：建立零自研内核驱动的双进程权限分离架构（`LegionAgent` / `LegionUI` / `LegionCLI`）、基础性能与功耗/风扇/显示/电池/键盘控制、通用自动化与游戏自动调度、BIOS Quirks、Lua 插件沙箱、Inno Setup 安装包与 Ed25519 签名发布流水线。

---

[Unreleased]: https://github.com/wxz0/Legion_Rust/compare/v0.1.11...HEAD
[0.1.11]: https://github.com/wxz0/Legion_Rust/compare/v0.1.10...v0.1.11
[0.1.10]: https://github.com/wxz0/Legion_Rust/compare/v0.1.9...v0.1.10
[0.1.9]: https://github.com/wxz0/Legion_Rust/compare/v0.1.8...v0.1.9
[0.1.8]: https://github.com/wxz0/Legion_Rust/compare/v0.1.7...v0.1.8
[0.1.7]: https://github.com/wxz0/Legion_Rust/compare/v0.1.6...v0.1.7
[0.1.6]: https://github.com/wxz0/Legion_Rust/compare/v0.1.5...v0.1.6
[0.1.5]: https://github.com/wxz0/Legion_Rust/compare/v0.1.4...v0.1.5
[0.1.4]: https://github.com/wxz0/Legion_Rust/compare/v0.1.3...v0.1.4
[0.1.3]: https://github.com/wxz0/Legion_Rust/compare/v0.1.2...v0.1.3
[0.1.0]: https://github.com/wxz0/Legion_Rust/releases/tag/v0.1.0
