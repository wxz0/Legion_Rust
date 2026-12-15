# Legion Rust

面向联想拯救者的 Windows 性能控制工具。Agent 保持运行，桌面程序和 CLI 通过本机命名管道连接。工程包含三个可执行程序及十个分层库。

## 使用模拟设备

在两个 Windows 终端里分别运行以下命令。模拟设备的状态保存在 Agent 进程内。

```powershell
cargo run -p legion-agent -- --mock
```

```powershell
cargo run -p legion-cli -- --mock status
cargo run -p legion-cli -- --mock set-mode quiet
cargo run -p legion-cli -- --mock battery-conservation on
cargo run -p legion-cli -- --mock watch
cargo run -p legion-desktop -- --mock
```

## 真机探测与控制

`cargo run -p legion-agent -- --probe` 输出只读探测结果，包括机型、BIOS、驱动状态和冲突服务。
在同一个 Windows 登录会话内，以管理员身份运行 `cargo run -p legion-agent`，再从普通终端运行 `cargo run -p legion-cli -- status`。
真机写入根据运行时能力、供电和联想控制服务状态放行。

普通用户可运行 `cargo run -p legion-desktop` 打开性能总览。侧栏根据设备能力显示硬件页面，可在底部切换明暗主题和打开设置。首页支持 CPU 温度、利用率和 Windows 报告的平均频率、双风扇转速，以及 NVIDIA 独显核心温度、利用率和频率。独显遥测可在首页或「显卡与显示」手动开启。实时数据支持趋势图、数据表、暂停和 CSV 导出。离开首页、暂停、最小化或关闭界面都会释放桌面采样订阅。

WMI 方法与 EnergyDrv 电池协议的参考版本为 [Lenovo Legion Toolkit ab16eb1](https://github.com/LenovoLegionToolkit-Team/LenovoLegionToolkit/tree/ab16eb1b7972eee998cd845a7ca0b2c5c5e67997)。[上游采用 GPLv3 并附带插件链接例外](https://github.com/LenovoLegionToolkit-Team/LenovoLegionToolkit/blob/ab16eb1b7972eee998cd845a7ca0b2c5c5e67997/LICENSE)。

### 高级控制

`LegionCLI status` 的 `advanced` 字段列出固件可读的功能、功耗范围和当前主屏可用刷新率。以下命令可先在模拟设备上运行。

```powershell
cargo run -p legion-cli -- --mock custom-mode
cargo run -p legion-cli -- --mock power-limit pl1 50
cargo run -p legion-cli -- --mock refresh-rate 165
cargo run -p legion-cli -- --mock graphics-mode hybrid
cargo run -p legion-cli -- --mock keyboard-color 80c8ff
cargo run -p legion-cli -- --mock keyboard-brightness 2
```

自定义功耗写入要求设备已处于自定义模式并连接交流电源。每次写入都会重新读取固件范围和步长。显示器控制使用 Windows 枚举出的主屏刷新率并先验证候选模式。当前 HID 支持四区 RGB 静态颜色和 Spectrum 亮度，固件风扇曲线以只读数据提供。

桌面自定义模式可以保存当前功耗为命名预设，按机型与 BIOS 版本管理。应用预设前，Agent 校验全部功耗档位，并按安全顺序调整 PL1 和 PL2。EnergyDrv 报告充电模式时，电池页提供养护和快充控制，两者互斥。

Agent 接收 Windows 的电源与显示变化通知，并在可用时订阅 Lenovo WMI 热模式事件。唤醒和检测到外部模式切换后会重新读取设备状态。

## 自动化

Agent 可通过 `--automation config/automation.example.toml` 加载规则。规则包含触发条件、冷却时间和按顺序运行的动作。支持交流电源切换、休眠唤醒、指定进程启动与退出、温度阈值和设备状态变化。

通过 `--plugins DIR` 加载 Lua 插件目录。插件需要显式授权读取状态或请求写入。使用 `LegionCLI plugins-reload` 重读目录，或用 `LegionCLI plugin ID disable` 热停用一个插件。手动控制优先，所有硬件写入继续经过驱动、供电和范围检查。

桌面「自动化调度」支持编辑触发条件、调整规则与动作顺序并将草稿应用到当前 Agent。需要在重启后保留规则时，导出 TOML，并在下次启动 Agent 时通过 `--automation FILE` 加载。在「插件与扩展」可以查看权限、生效的 BIOS 规则和最近运行日志，并热重载或停用插件。

## 诊断与兼容性

桌面「设置与诊断」及 `cargo run -p legion-cli -- diagnose` 均能导出脱敏 JSON，包含型号、结构化 BIOS 版本、驱动健康、可用能力、兼容规则和控制冲突。模拟设备使用 `cargo run -p legion-cli -- --mock diagnose`。Agent 未启动时，可用 `cargo run -p legion-agent -- --probe` 直接做只读探测。

固件能力掩码缓存以机型和 BIOS 版本为键，版本变更会触发重探测。写入权限、功能状态和功耗边界仍来自当前设备。规则和脚本的用法见 [BIOS 兼容规则](docs/hardware/quirks.md) 和 [Lua 插件 SDK](docs/plugin-sdk/README.md)。

## 验证

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
