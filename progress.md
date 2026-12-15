# Legion Rust 工作记录

## 2026-12-15

- 完成八页界面、明暗主题、动态导航、按需监控、自动化、插件、预设、快充和四区 RGB 的前期实现，分三次提交。
- 用户在管理员 PowerShell 停止 LZService，确认 Vantage 服务已停止，并启动真机 Agent。五项实机写入测试回读成功并恢复。另从 App 完成均衡 → 安静 → 均衡验证。
- 用户指出设计稿内的完整传感器卡和其他功能仍缺失。已逐页审查当前实现并查证 Windows、NVIDIA 和 Lenovo 的读取接口。
- 会话经中断后恢复。用户指定 `planning-with-files-zh` 记录工作。已建立任务计划、发现和进度文件。
- 首页遥测已接线。协议新增 CPU 温度与频率、GPU 利用率与频率和双风扇转速，兼容旧 Agent 缺字段的响应。首页、数据表与 CSV 使用这些字段。
- 真实机型没有功耗范围时保留只读风扇曲线，隐藏不能执行的自定义切换入口。
- 模拟首页已截屏。新建的模拟进程已退出，旧版真机管理员 Agent 没有被替换。

## 验证记录

| 验证项 | 结果 |
| --- | --- |
| 上一轮 workspace 测试、Clippy、Release 构建 | 通过，12 项测试 |
| 上一轮模拟窗口三轮最小化与恢复 | 采样每次停止并恢复 |
| 真机五项写入及恢复 | 全部通过，恢复均衡、240 Hz，养护及快充关闭 |
| 新增首页遥测 | 工作区 13 项测试、Clippy 和 Release 构建通过。模拟桌面读到 9 个字段，最小化停采样、恢复后重启。峰值工作集 30.6 MiB |
| 新增遥测的实机读数 | 待切换到新版管理员 Agent 后读回验证 |
| 其他设计缺口 | 已逐页记录，仍待实现 |

## 恢复入口

当前需要用新版 Release Agent 复核 82WM 的 CPU 温度、频率、GPU 指标和两路风扇值。新版在 `target/slint-memory-comparison/artifacts/release/`，模拟截图在 `target/ui-review/telemetry-dashboard.png`。完整差距和来源见 [findings.md](findings.md)。当前工作区存在未跟踪的 `.vscode/` 与 `docs/plan/`，保持原样。
