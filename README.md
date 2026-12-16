# Legion Rust

面向联想拯救者的 Windows 性能控制工具。Agent 保持运行，桌面程序和 CLI 通过本机命名管道连接。工程包含三个可执行程序及十个分层库。

Legion Rust 主仓库代码采用 GPL-3.0-only。参见[许可证全文](LICENSE)和[第三方许可声明](THIRD-PARTY-NOTICES.md)。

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

普通用户可运行 `cargo run -p legion-desktop` 打开性能总览。侧栏根据设备能力显示硬件页面，可在底部切换明暗主题和打开设置。首页显示 CPU 温度、利用率和 Windows 报告的平均频率、并排的双风扇转速，以及首张 NVIDIA 独显的核心温度、利用率和频率。首页和「显卡与显示」按需请求独显数据，先检查设备是否已上电；休眠或电源状态未知时不加载 NVAPI。切到其他页面会停止请求独显数据，最小化或关闭窗口会释放桌面采样订阅。电池页不会请求独显数据。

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
cargo run -p legion-cli -- --mock logo-light on
cargo run -p legion-cli -- --mock fn-lock on
cargo run -p legion-cli -- --mock win-lock on
cargo run -p legion-cli -- --mock touchpad-lock on
cargo run -p legion-cli -- --mock hdr on
cargo run -p legion-cli -- --mock overdrive on
cargo run -p legion-cli -- --mock graphics-mode hybrid-igpu
```

自定义功耗写入要求设备已处于自定义模式并连接交流电源。每次写入都会重新读取固件范围和步长。显示控制优先选择真实内屏，并校验候选刷新率。HDR 切换会回读状态并确认刷新率维持原值。Logo 灯是「键盘与外设」中的独立开关，只在检测到支持时显示。 同页的 Fn 锁、Win 键锁、触控板锁也按能力显示。外设锁不要求连接交流电，但仍受联想控制冲突检查。触控板锁优先使用受支持的 Precision 路径，其次使用 GameZone 固件；固件回读不等同于 Windows 设置里的启用状态。切换独显直连与混合模式后，需要手动重启 Windows；纯核显与自动混合是混合模式下的子模式。仅当混合模式已生效、独显已上电且未连接任何显示器等条件都满足时，才允许执行 `LegionCLI gpu-restart`。固件风扇曲线以只读数据提供。

桌面自定义模式可以保存当前功耗为命名预设，按机型与 BIOS 版本管理。应用预设前，Agent 校验全部功耗档位，并按安全顺序调整 PL1 和 PL2。EnergyDrv 报告充电模式时，电池页提供养护和快充控制，两者互斥。

Windows 电池驱动支持时，「电池与电源」显示电池健康度、满充与设计容量、循环次数及充放电功率。电池页不会请求独显采样。Windows 报告可控制的活动内屏时，「显卡与显示」显示当前亮度，CLI 可用 `screen-brightness PERCENT` 设置系统支持的档位。

「键盘与外设」仅显示探测到的背光类型。82WM 的白光背光通过 EnergyDrv 读取当前档位，支持关闭、低、高；设置成功后会回读确认。也可用 `cargo run -p legion-cli -- keyboard-brightness 2` 设置为高（`0` 关闭，`1` 低）。白光设备不显示 RGB 控件；已有四区 RGB 静态颜色与 Spectrum 亮度的 HID 实现保留。

Agent 接收 Windows 的电源与显示变化通知，并在可用时订阅 Lenovo WMI 热模式事件。唤醒和检测到外部模式切换后会重新读取设备状态。

## 自动化

Agent 可通过 `--automation config/automation.example.toml` 加载规则。规则包含触发条件、冷却时间和按顺序运行的动作。支持交流电源切换、休眠唤醒、指定进程启动与退出、温度阈值和设备状态变化。

通过 `--plugins DIR` 加载 Lua 插件目录。插件需要显式授权读取状态或请求写入。使用 `LegionCLI plugins-reload` 重读目录，或用 `LegionCLI plugin ID disable` 热停用一个插件。手动控制优先，所有硬件写入继续经过驱动、供电和范围检查。

桌面「自动化调度」支持编辑触发条件、调整规则与动作顺序。点击应用后，Agent 会先校验并原子保存，再更新生效规则；保存失败时继续使用原规则。下次启动自动读取 `%LOCALAPPDATA%\LegionRust\automation.toml`。`--mock` 使用独立的 `automation.mock.toml`；显式传入 `--automation FILE` 时，该文件同时是加载和保存目标。在「插件与扩展」可以查看权限、生效的 BIOS 规则，在独立「运行日志」页签查看近期记录，并热重载或停用插件。

## 游戏自动调度

在桌面端打开「自动化调度 → 游戏自动调度」，可查看当前会话、恢复倒计时和最近日志，并编辑默认策略与独立游戏档案。「通用自动化规则」仍在同一页的另一个页签。更改先留在草稿，点击「应用配置」后才会生效；如果 Agent 上的配置同时被其他客户端修改，界面会保留草稿并提示撤销后重新读取。弹窗预览使用 Agent 已保存的设置。

Agent 默认关闭游戏自动调度。启用后按 `%LOCALAPPDATA%\LegionRust\game_scheduler.toml` 中的档案应用设置；游戏退出后按配置延迟恢复，保留用户手动修改的设置。手动切档只暂停当前会话的自动性能切换；CLI 或托盘发起的显式暂停会持续到恢复或关闭总开关。

```powershell
LegionCLI game-status
LegionCLI game-scheduler on
LegionCLI game-scheduler pause
LegionCLI game-scheduler resume
LegionCLI game-scheduler off
LegionCLI game-discover
LegionCLI game-popup-test
LegionCLI memory-clean          # 只裁剪工作集
LegionCLI memory-clean --standby # 显式请求额外清理 Standby 列表
```

真机手动清理要求检测到运行中的游戏，并与自动清理共用冷却。加 `--mock` 不会写硬件或清理真实内存，弹窗预览仅写日志。模拟供电可在 Agent 启动时用 `--mock --mock-power ac|battery|unknown` 指定。

隔离回归脚本 `apps/legion-agent/tests/mock_scheduler.ps1` 使用独立命名管道和 `--mock-game-dir`，覆盖游戏启动、退出恢复、暂停／恢复、手动接管、电池限档、配置持久化及损坏降级。加 `-DesktopEditor` 可同时验证桌面编辑器的发现、保存和配置冲突处理。

## 托盘、联想服务与登录自启

- 启动同目录的 `LegionAgent.exe`（需管理员权限，开发构建可传 `--background` 静默运行）。关闭 `LegionUI.exe` 窗口会退出界面进程，Agent 继续运行。点击通知区域的 **Legion Rust** 图标，或从右键菜单选择「打开 Legion Rust」，会打开「性能总览」。界面已运行时会切到前台，未运行时会以普通权限启动。右键菜单可控制性能档位、电池养护或退出 Agent，硬件写入仍受原有保护。
- 「设置与诊断 → 联想冲突组件」可临时暂停正在运行的 Vantage、Legion Zone、Legion Space 白名单服务（包括 `ImControllerService` 和 `LenovoLightingService`），不改启动类型、不关闭进程。恢复仅针对本应用本次 Windows 启动期间暂停的服务。用户手动停掉的服务不会被恢复。官方 `LenovoFnAndFunctionKeys` 仅展示；它仍运行时，`Fn+R` 由原厂处理，Legion Rust 只回读。
- 「设置与诊断 → 联想启动应用与计划任务」是独立操作。确认「暂停联想自启」后，禁用可核对的经典启动应用（注册表 `Run` 与启动文件夹快捷方式）以及已识别的 Lenovo 登录任务，然后结束相应任务实例和当前用户的受控程序；不改 Windows 服务启动类型，也不影响 Lenovo Hotkeys。暂停跨 Windows 重启生效；「恢复联想自启」只还原本应用改过、且定义未被其他程序替换的项目，不立即启动它们。任务带有多个触发器时会暂停整项任务。本机已知任务是 `\Lenovo\LenovoNowTask`，同目录的更新和诊断任务不在范围内。
- 「后台 Agent 管理员自启」与「登录时打开控制界面」是独立选项。前者只管理 `\LegionRust\LegionAgent` 计划任务。为避免以最高权限运行可被普通用户替换的开发构建，只有安装在 `%ProgramFiles%\LegionRust\LegionAgent.exe` 且目录权限检查通过时才能启用。开发版会显示原因并禁用启用按钮。此阶段没有自动安装程序：在管理员 PowerShell 中创建 `%ProgramFiles%\LegionRust` 目录，从同一构建复制 `LegionAgent.exe` 和 `LegionUI.exe`（保留系统默认目录权限），先从托盘退出开发版 Agent，再以管理员身份启动安装版 Agent，最后以普通权限打开安装版 `LegionUI.exe --settings` 并确认启用。
- `LegionCLI host-settings` 可只读刷新组件、自启和托盘状态。`LegionUI --settings` 可直接打开设置页，不启动仪表盘的独显遥测。

## 诊断与兼容性

桌面「设置与诊断」及 `cargo run -p legion-cli -- diagnose` 均能导出脱敏 JSON，包含型号、结构化 BIOS 版本、驱动健康、可用能力、兼容规则和控制冲突。模拟设备使用 `cargo run -p legion-cli -- --mock diagnose`。Agent 未启动时，可用 `cargo run -p legion-agent -- --probe` 直接做只读探测。

固件能力掩码缓存以机型和 BIOS 版本为键，版本变更会触发重探测。写入权限、功能状态和功耗边界仍来自当前设备。规则和脚本的用法见 [BIOS 兼容规则](docs/hardware/quirks.md) 和 [Lua 插件 SDK](docs/plugin-sdk/README.md)。

电池页仅显示本机确认支持的项目。电源设置也可通过 CLI 修改：
`always-on-usb off|sleep|always`、`night-charge on|off`、`flip-to-start on|off`。
真机写入需要接通 AC、无冲突联想控制服务；`--mock` 可先验证命令和回读。

## 验证

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
