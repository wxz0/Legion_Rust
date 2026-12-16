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

后续从 [task_plan.md](task_plan.md) 的阶段 4 和 [findings.md](findings.md) 的八页差距清单继续。旧版 Release 与截图仅为历史产物；本轮验收版在 `target/verify-p3/debug/`。现有 `.vscode/` 与 `docs/plan/` 保持原样。

## 2026-12-15 · 本轮接续

- 上轮实机已确认 82WM 自动显示 NVIDIA 核心温度 49 °C、两路风扇约 3600–3800 RPM；测试截图 `target/ui-review/real-single-gpu-dashboard.png`。只读，无硬件设置修改。
- 以最新用户要求为准，明确不恢复独显采样按钮、实时监控及剩余电量卡片。既有未提交工作保留。
- 已重读 UI 设计与源码，进入阶段 3；余项继续记录在 `task_plan.md` 和 `findings.md`，不把前端按钮当作已完成的硬件能力。
- 已贯通 Windows 电池读数 → Agent 快照 → 电池页，新增无独显采样的电池页订阅，补上独立插件日志页签。正在验证协议兼容、数据单位和有/无读数布局。
- 阶段 3 工作区单元测试通过，新增电池与日志回归用例。默认 Debug 程序文件锁定，保留并改用独立输出。
- 只读 CIM 核实 82WM 有单个活动 `WmiMonitorBrightness` 与配套 Methods 实例，当前 100%、报告 101 档；推进阶段 4 的内屏亮度动作，使用原生能力和回读，而非键盘亮度替代。
- 真机 `LegionAgent --probe` 读到设计 80.00 Wh、满充 71.54 Wh、64 次循环、当时功率 0 W；计算健康度 89.4%。未修改电池或供电设置。
- 内屏亮度已接入 Agent、CLI 和自动化编辑器。只在单个活动读数有匹配控制实例时显示能力；不猜外接屏或多候选目标，不提供 0% 自动化预设。
- `cargo test --workspace --offline` 全部通过（19 个用例）；严格 Clippy 和格式检查通过。Mock Agent 启动规则从 75% 调到 50%，拒绝未支持的 63%；真机亮度仅只读验证。
- 已检查模拟电池页和插件页截图 `target/ui-review/p3-mock-battery.png`、`target/ui-review/p3-mock-plugins.png`；通过 Slint 测试单独确认日志页签和两类内容互斥。阶段 3 完成。
- 旧版真机 Agent 仍正常服务，未替换或执行硬件写入。新版产物为 `target/verify-p3/debug/LegionAgent.exe` / `LegionUI.exe`。阶段 4 下一步：验证 HDR 与独显活跃进程；固件及设置缺口仍列在计划中。

## 2026-12-15 · 白光键盘（阶段 4）

- 已恢复计划追踪，确认现有亮度只面向 RGB。核对上游原始实现和本机 WMI 方法定义；开始实现白光探测与分档控制。
- 82WM 真机使用新 `WindowsHardware` 路径确认「关闭 → 低 → 高 → 关闭」，每档用新实例重新探测，拒绝越界档 3；恢复初始亮度。独立验证没有绑定 IPC 或替换前一版 Agent。
- 全工作区测试 21 项通过（Windows 沙盒内命名管道测试返回 1314，用正常权限重跑通过）；包含 EnergyDrv 能力及状态解码与白光 UI 回归。
- 交付新版 Agent、CLI 和桌面程序在 `target/verify-p3/debug/`。要在桌面联机显示白光设置，正常退出旧 Agent，再启动新版 Agent 和新版 LegionUI。Fn / Win / 触控板锁及 Spectrum 单键效果不在本次交付范围。
- 最终交付版再次只读确认 `white / 0 / 2`；格式检查、严格 Clippy 与 `git diff --check` 均通过。

## 2026-12-15 · 排查真机 Agent 启动拒绝访问

- 新 Agent 启动日志显示 Win32 5。只读检查发现旧 `LegionAgent`（PID 28024）仍在当前会话运行；新版 CLI 能连接真机端点，但读取 `keyboard: null` 且没有新亮度字段。按代码的独占首个命名管道实例规则，应先退出旧 Agent，再以管理员身份启动新版；未代用户停止进程。

- 用户补测 82WM 白光背光：Fn + 空格 与软件调节共存，未发现冲突；保留官方 Fn 热键作为外设功能后续验收条件。

## 2026-12-15 · WP1

- 开始按 WP1 单独交付；`target/dev-next` 独立离线构建，保留既有 Agent 和工作区改动。
- 完成 V2 读写 ID 掩码、离散范围、温墙、十点曲线和全速控制；扩展预设排序与逆序回滚，保持 IPC v1 并对老客户端隐藏新增枚举值。
- 最终版 82WM 管理员只读探测与独立 CIM 风扇回读一致；报告 `target/dev-next/wp1-probe-admin.json` / `target/dev-next/wp1-fan-admin.json`。写入与恢复未验，原因是联想控制服务冲突。
- `cargo fmt --all -- --check`、离线 Clippy、离线工作区 28 项测试通过；Named Pipe 用例按交付清单在沙盒外通过。Mock CLI 验证温墙、风扇全速、自定义曲线及恢复默认。
- 正式二进制位于 `target/dev-next/debug/`，未替换既有产物，WP2–WP5 未推进。
- 用户已手动停止 WP1 的冲突服务，并要求在 WP5 将 `ImControllerService` / `LenovoLightingService` 纳入「暂停联想服务」选项；待办写入 `task_plan.md`，不在 WP1 实现。
- 用户暂停冲突服务后，完成 WP1 真机写入验收。管理员测试程序直接调用 WindowsHardware，不启动常驻 Agent；逐项恢复原值，随后独立只读复验通过。完整日志：`target/dev-next/wp1-write-acceptance.jsonl`。WP1 验收完成；WP5 仅记录需求，未改设置页功能。

## 2026-12-15 · WP2

- 完成 EnergyDrv 扩展电池数据、USB/夜充写入保护与回读回滚；翻盖开机走 CompositeFeature（WMI → UEFI），电池页用被动订阅。IPC v1 保留；WP1 客户端不会收到无法识别的 WP2 自动化动作，也不能覆盖隐藏规则。
- 离线格式检查、严格 Clippy、离线工作区构建及 `git diff --check` 通过。工作区 37 项测试通过（沙盒命名管道报 1314，在沙盒外通过）。Mock CLI 验证三档 USB 和夜充/翻盖两种状态及诊断。
- 真机只读记录 `target/dev-next/wp2-admin--probe.jsonl`；真机写入、回读、恢复记录 `target/dev-next/wp2-admin--write-and-restore.jsonl`；真实 Agent + 电池页被动订阅记录 `target/dev-next/wp2-passive-battery-page.txt`、`target/dev-next/wp2-passive-agent.log`。临时测试 Agent 已退出。
- 交付于 `target/dev-next/debug/LegionAgent.exe`、`LegionCLI.exe`、`LegionUI.exe`；本轮仅 WP2。设置页「暂停联想服务」仍保留为 WP5 待办。

## 2026-12-15 · A 面 LOGO 补项和 WP3

- LOGO 卡片、内屏选择、HDR、OD、四态显卡模式、独显状态/进程及重启保护已接到 Windows/Mock、UI 与 CLI。固定 IPC v1，通过可选 `display_controls` 能力向旧客户端隐藏不兼容动作，旧客户端不能覆盖被隐藏的规则。
- 82WM 真机完成 LOGO、HDR、OD 的写入、回读及原值恢复；独显直连下枚举独显占用进程，确认重启请求被阻止。详细日志在 `target/dev-wp3/82wm-*.json*`。
- `cargo fmt --all -- --check`、严格离线 Clippy、离线工作区构建与 44 项工作区测试通过（在沙盒外验证 Windows 命名管道）。`target/dev-next/wp3-mock-cli.jsonl` 记录 Mock CLI 的 LOGO、HDR、OD 与混合模式回读。
- 单独启动临时管理员 Agent 复验电池页，12 次更新没有独显字段，Agent 未进入 NVAPI 加载路径，临时 Agent 已退出。记录：`target/dev-next/wp3-passive-battery-page.txt`、`target/dev-next/wp3-passive-agent.log`。
- 交付 `target/dev-next/debug/LegionAgent.exe`、`LegionUI.exe`、`LegionCLI.exe`。真机混合子模式写验待用户切普通混合并手动重启；没有实机重启独显驱动，没有改服务状态或启动类型。WP4、WP5 未推进。

## 2026-12-15 · WP4

- 完成三项外设锁、Win 锁事件刷新、Precision → GameZone 探测回退、GUI/CLI/诊断与兼容旧客户端的 IPC v1 可选能力；触控板固件路径在界面明确标明其状态来源。
- 82WM 真机三项均完成驱动/固件写入、回读及原值恢复；另外用最终版管理员 Agent 验证外部 Win 锁变更同步。测试时官方 Fn 服务保持运行、未载入 NVAPI；触控板实体输入及 Fn+Space 手动复验待补。日志在 `target/dev-wp4/82wm-*.json*`。
- `cargo fmt --all -- --check`、严格离线 Clippy、离线工作区构建、49 项工作区测试、Mock CLI（3 项外设锁及 LOGO）通过。输出 `target/dev-wp4/debug/LegionAgent.exe`、`LegionUI.exe`、`LegionCLI.exe`。WP5 未开始。
- 真机电池页的单独回归通过：12 次更新均无独显字段，未进入 NVAPI 加载路径，临时 Agent 已退出。记录：`target/dev-wp4/wp4-passive-battery-page.txt`。

## 2026-12-15 · WP5

- 完成冲突服务诊断及临时暂停/恢复、管理员任务计划自启、Agent 通知区域托盘、UI 关闭即退出、自动化原子落盘和联想 WMI 热键分流。按用户要求保留原厂 Fn 服务，不杀联想进程、不变更服务启动类型；未恢复已删 UI，IPC 继续使用 v1。
- 通过格式检查、严格 Clippy、独立离线构建和 54 项工作区测试；另运行 82WM 专用的电池页测试。Mock 跨进程重启恢复规则、写失败保留当前规则与修订号、服务暂停/恢复、自启开关回读通过。
- 82WM（LPCN65WW）：四套组件与自启状态回读；Elevated Agent 保存禁用规则到独立文件；托盘注册成功，向真实托盘窗发送两次左键通知，证明可普通权限启动 UI、关闭进程、重开且 Agent 常驻。电池页 12 次更新均无 GPU 字段，验收日志无 NVAPI 加载。证据：`target/dev-wp5/real-00594453c4a843c980028f71cc4139a7/results.txt`。本次启动的测试进程已退出。
- 未改变官方 Fn 服务、自启任务、GPU 模式或电源档位；未启动用户手动停止的联想服务。真实登录任务、服务写操作、托盘右键档位写入和实体热键仍待补验。未推进 WP6。

## WP5 补充 · 暂停联想自启

- 「设置与诊断 → 联想启动应用与计划任务」新增二次确认的暂停/恢复；同时保留原来的服务暂停和 Agent 自启。IPC v1 只新增可选状态和 RPC，提供 `LegionCLI lenovo-startup pause|resume`。
- 82WM 已用最终版完成读取、暂停 `LenovoNowTask` 及临时 `Run` 项、重启 Agent、恢复、清理的回归。未终止正在使用的联想应用、未修改服务启动类型，官方 Fn 服务保持运行，其他联想任务原状，未载入 NVAPI。没有永久禁用本机任务。独立产物：`target/dev-wp5-startup/debug`；未进入 WP6。

## WP5 补充 · Agent 自启启用失败

- 新增兼容 IPC v1 的可选启用受阻原因，开发版提示先安装到 Program Files 并禁用启用按钮；实际注册仍复检受保护路径和权限。旧 Agent 交互保持兼容。
- 独立产物 `target/dev-wp5-autostart/debug`；格式检查、严格离线 Clippy、离线工作区测试与构建均通过。新增路径拒绝、协议兼容和 UI 按钮测试通过。
- 新版 Mock 通过 IPC 回读开关 `关 → 开 → 关`。真机只读确认 `\LegionRust\LegionAgent` 未注册，`\Lenovo\LenovoNowTask` 仍为本应用已暂停。未安装或替换运行中的 Agent，未更改计划任务或硬件配置；未进入 WP6。记录：`target/dev-wp5-autostart/autostart-acceptance.txt`。

## 游戏自动调度 · WP-G1

- 基线：fmt 仅发现已有 telemetry.rs 格式差异；仓库离线缓存缺 i-slint-backend-testing 索引，准备检查本机缓存。
- 已交付 WP-G1：可选兼容状态字段、来源仲裁、1500 ms 软件回声去重、外设锁取消 AC 硬限制；野兽和自定义写入仍需 AC。
- 新增 19 项调度器测试：游戏进退、多前台/PID、倒计时、配置、Custom 回读恢复、手动接管、休眠、重启续档及电源策略等。
- 首次离线解析缺索引，改用现有用户 Cargo 缓存，无联网、无新增第三方包；复用了锁文件中已有的 `serde_json`。基线 `telemetry.rs` 格式差异由 `cargo fmt` 修正。初次编译发现恢复方法遗漏返回值及配置辅助函数可见性，已修复。
- 最终 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --offline --locked -- -D warnings`、`cargo test --workspace --offline --locked` 通过：85 通过、2 个既有用例按原标记忽略。未启动或替换正在运行的 Legion 程序，未做真机写入。

## 游戏自动调度 · WP-G2

- Git 本地保存：`6a10dea` 保存进入 WP-G1 前已有设备/界面改动，`7ba05ba` 修正零上下文补丁位置，`520156b` 保存 WP-G1。没有推送。WP-G2 尚未提交。
- 完成 Toolhelp 候选过滤、HKCU GameConfigStore 30 秒缓存、可选 dGPU 进程辅证和前台 PID，仅多游戏时读前台。
- 实现会话进入触发的内存清理、60 秒运行间隔、真实内存压力门槛、3 秒预算及确定性 Mock；默认仅裁剪进程工作集。
- 最终独立离线验证：fmt、严格 Clippy、97 通过、6 默认忽略；另运行四项本阶段 Windows smoke：82WM GameConfigStore 0 条、独显 D0、系统内存可读、仅对隔离测试进程裁剪成功（本次全局可用内存计数变化 +1 MiB，不代表普遍收益）。未裁剪真实后台应用、未清理 Standby、未更改当前 dGPU 电源状态。

## 游戏自动调度 · WP-G3

- 已在 `game-auto-scheduler` 本地提交 WP-G2（`d53064e`），未推送；WP-G3 保留在工作区。
- 完成 Win32 通知、倒计时、原位刷新、点击隐藏及托盘暂停／恢复入口。WP-G4 负责配置、调度器、实际菜单动作与 IPC/CLI 的联动。
- 82WM 独立 `interactive_popup_smoke` 通过：主屏 2560×1600 / 150%，工作区定位正确，前台 HWND 不变，两个鼠标消息均关闭卡片，重复触发复用窗口，自动隐藏后完成更新不重开，活动窗口退出及三次重启后无窗口残留或 GDI 计数增长。150%／175% 文本测量通过；未改系统显示设置、未重启现有 Agent。
- 最终离线验证：格式、严格 Clippy 和工作区测试通过（100 通过、7 默认忽略；本阶段的交互用例已单独运行）。未进入 WP-G4。

## 游戏自动调度 · WP-G4

- WP-G3 已本地提交 `c6d0c03`，没有推送。接通 Agent 调度循环、手动覆盖/电源/休眠事件、通知、托盘及六个 IPC v1 方法；CLI 暴露全部规划命令。
- 增加隔离 Mock 工具：独立管道／配置目录、可配置模拟供电。端到端验证：总开关、暂停／恢复、发现／静默预览、工作集与 Standby 模拟结果、共享冷却、游戏启动与退出恢复、手动模式优先、电池限档、重启重读及损坏配置降级。
- 格式、严格 Clippy 和离线工作区测试通过：104 通过、7 默认忽略。旧客户端兼容、六个消息往返、配置 revision 竞争与失败不改磁盘均有覆盖。未启动真实 Agent 或修改硬件；WP-G4 尚未提交，未进入 WP-G5。

## 游戏自动调度 · WP-G5

- 在 `game-auto-scheduler` 本地提交 WP-G4：`7d677b6`，未推送。WP-G5 留在工作区。
- 完成桌面双页签、状态和首页徽章、默认策略、进程／路径匹配及档案管理，支持设备功耗与温墙、风扇曲线、复制当前 Custom 和动作继承。
- 格式检查、严格 Clippy 和桌面可执行文件构建通过；工作区离线测试 109 通过、8 默认忽略。另以 `mock_scheduler.ps1 -DesktopEditor` 单独通过私有管道端到端测试（`target/dev-game/wpg5-smoke/wpg4-cb96339e80e14e29bde5523eb9f9a18e`），验证发现、保存、两客户端竞争、草稿保留、重新读取和预览；Mock 弹窗仅记录日志。
- 继续保留规划中的六项 82WM 真机验收。未启动或替换真实 Agent、写入设备、改变显示缩放、进行真实内存清理或拔插电源。
