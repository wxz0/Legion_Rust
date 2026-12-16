# Legion Rust 设计稿核对与实机发现

## 已完成的基线

- UI 提交为 `809d476`、`f356a2b`、`04b1385`。采用 Slint 1.19.1 软件渲染。上一轮 Release 模拟首页的私有提交内存约 10.5 MiB，峰值工作集约 32 MiB。
- 实机为 Legion R9000P ARX8，机型 82WM，BIOS LPCN65WW。管理员 Agent 下 Lenovo WMI、EnergyDrv 均就绪。用户已停止 LZService 和 LenovoVantageService。
- 实机写入和回读已验证安静、均衡、野兽、电池养护、快充设置位及 120/240 Hz 内屏刷新率。已恢复均衡、养护关闭、快充关闭及 240 Hz。App 到实机 Agent 的模式切换也通过。快充实际功率未测。
- 真机未报告可写功耗范围，当前只有固件风扇曲线可读。显卡保持独显直连，未测试需要重启的切换。真机未探测到当前实现支持的 RGB 键盘。

## 八个页面的缺口

| 页面 | 当前实现 | 待补或待验证 |
| --- | --- | --- |
| 性能总览 | 82WM 真机已验证 CPU/GPU 与双风扇。自动采样首张 NVIDIA 卡；模式徽章保留 | 独显采样按钮、实时监控（含 CSV）和剩余电量卡片明确不恢复。无功耗范围时隐藏自定义切换 |
| 自定义模式 | 按固件范围显示 PL1/PL2/TGP、保存和应用预设、查看固件风扇曲线 | 温度墙和可编辑 10 点曲线。82WM 尚无已验证的写入范围或曲线写回能力 |
| 显卡与显示 | 混合和独显切换入口、重启提示、内屏刷新率与亮度读数 | 纯核显、独显占用进程与驱动重启、HDR、OD。混合与直连切换尚未做真机验证 |
| 电池与电源 | 养护和快充控制；电池健康、循环数和功率已接线，82WM 只读探测通过 | 关机 USB、翻盖开机；非零充放电功率尚未做真机场景验证 |
| 键盘与外设 | 白光背光（82WM 关闭 / 低 / 高均已验证）、四区 RGB 独立静态色、Spectrum 亮度 | Spectrum 单键效果、Fn 锁、Win 键锁、触控板锁待做 |
| 自动化调度 | 启用、规则和动作排序、触发器编辑、实时应用、TOML 导出；内屏亮度动作（模拟规则执行通过） | 真机内屏亮度仅验证读取；规则跨重启目前通过导出并用 `--automation FILE` 恢复 |
| 插件与扩展 | 脚本启停、重载、权限、已生效的 BIOS 规则和独立运行日志页签 | 独立视图已有交互回归测试 |
| 设置与诊断 | 三态主题、自启、驱动状态、脱敏诊断导出、打开 Windows 服务 | 一键禁用和恢复联想服务、任务计划程序自启、语言设置。现有自启通过当前用户 Run 项，系统主题通过读取注册表更新 |

## 传感器接口线索

- Windows `PROCESSOR_POWER_INFORMATION.CurrentMhz` 是系统报告的处理器频率。合并多个逻辑处理器时按平均频率标注。 [Microsoft 文档](https://learn.microsoft.com/en-us/windows/win32/power/processor-power-information-str)
- NVIDIA NVAPI 已接入核心温度，可复用同一物理设备读取图形引擎利用率和实时核心频率。继续按需查询，避免唤醒休眠独显。 [NVIDIA 利用率接口](https://docs.nvidia.com/nvapi/group__gpupstate.html) [NVIDIA 时钟接口](https://docs.nvidia.com/nvapi/group__gpuclock.html)
- 联想 WMI 的 Other Method 提供 CPU 温度和风扇转速读取。旧机型也可能通过 Fan Method 提供 RPM。82WM 的曲线表中的 RPM 是档位目标，不能当作当前转速。 [同机型参考](https://github.com/johnfanv2/LenovoLegionLinux/blob/main/docs/compatible-models.md) [联想 WMI 接口观察记录](https://johnfanv2.github.io/LenovoLegionLinux/docs/FEATURES_AND_TESTING.html)

## 阶段 3 设计与实现

- 电池健康与剩余电量不同：通过 Windows 电池类驱动的只读 Query Tag / Information / Status 读取首块系统电池。不把相对容量单位当 mWh，不把未报告的循环数当 0，也不把交流供电状态当作正在充电。电池页通过被动订阅刷新，不请求独显采样；依旧只在有数据或支持充电控制时显示入口。
- 电池页把状态放在两个充电控制卡片上方：左列字段名、右列数值，沿用 Segoe UI 与系统明暗主题。插件页按「插件与规则 / 运行日志」分视图；最新记录在前，长记录可换行。保留现有中性色（白天 #F3F4F6/#EAECEF/#FFFFFF，夜间 #121418/#181B21/#1E222A），不新增装饰色或动画。

## 阶段 4 已验证的屏幕能力

- 82WM 在独显直连模式下，`ROOT\WMI` 有单个有效内屏亮度实例、一个名称匹配的控制实例、101 个有效亮度级别。新版 Agent 只读探测显示 100%。TOML 启动规则已在 Mock Agent 兑现 75% → 50%；不支持的 63% 档位被拒绝。未实际更改真机亮度。
- 新版与现有真机 Agent 不应同时绑定同一 IPC 端点；同一登录会话内先正常退出旧 Agent，再启动 `target/verify-p3/debug` 中的 Agent 和 UI。

## 阶段 4：白光键盘（2026-12-15）

- 固定版本 Legion Toolkit（README 参考版本）对白光优先使用 Lenovo Lighting WMI（能力记录为 ID=0 / Interface=0 / Type=1，亮度 1–3），其次使用 EnergyDrv 键盘协议（能力查询、状态查询、写入各有独立操作码）；RGB HID 仍优先于白光选择。
- 82WM 有 Lighting WMI 方法定义，但普通权限不能读取 Lenovo WMI 实例；同权限下 EnergyDrv 可打开。因此先用 EnergyDrv 做只读探测。
- 82WM / LPCN65WW (`mock: false`) 实际通过 EnergyDrv 探测到 `keyboard: white`、最大档位 `2`；初始为 `0`。真机独立探测逐项确认 `1`、`2` 与恢复后的 `0`，越界 `3` 被拒绝。探测无联想控制服务冲突。
- 实现保留 RGB HID 探测优先级；白光优先选用通过能力和状态验证的 EnergyDrv，Lenovo Lighting WMI 作为后备（本机普通权限 WMI 拒绝访问，未在后备路径实机写入）。写入后必做驱动回读；已有周期刷新会重读白光档位。
- Slint 回归验证三个等宽按钮、写入前等待回读、不支持隐藏、一档机型仅关闭/开启、白光没有 RGB 面板；四区 RGB 面板仍依据能力显示。
- 用户实机反馈：82WM 保留联想 Fn 热键的情况下，`Fn + 空格` 与 Legion Rust 的白光背光调节都能正常使用，本次未观察到冲突。该结论只覆盖键盘白光；Fn 锁、Win 键锁、触控板锁和 A 面 LOGO 灯仍需分别验收。

## 2026-12-15 · WP1 真机预检

- 沙盒外确认机型 `82WM`；当前普通权限可读取 `LENOVO_CAPABILITY_DATA_01` 的 14 条 Custom 范围行及风扇 WMI 方法签名，`LENOVO_CAPABILITY_DATA_00` 返回拒绝访问。
- 核对 `Fan_Set_Table` 入参为 UInt8Array，`Fan_Get_Table` 档位表为 UInt32Array，索引入参为 UInt8。
- 管理员权限下，最终版 `LegionAgent --probe` 报告 `LPCN65WW`、Balanced、GodMode V2、22 个能力 ID、10 项限制（PL1 50–115 W、PL2 60–130 W、CPU 温墙 85–100 °C、GPU 温墙 75–87 °C）；主板温度本次 62 °C。
- `Fan_Get_Table(1,1)` 与 Agent 一致：`[1,2,3,4,5,6,10,10,10,10]`，全速关闭。真机返回 `ReturnValue=True`，因此读取状态码采用 WMI 原生 Variant，而不是假设只有整数零。
- 管理员真机探测仍见 `ImControllerService`、`LenovoLightingService` 运行；按 WP1 冲突保护未切 Custom、未写功耗或风扇，未改原厂服务或 Fn 热键。

### WP1 真机写入验收（冲突服务由用户手动停止后）

- 82WM / LPCN65WW：确认 AC 与无冲突，Balanced → Custom；CPU PL1 `110 → 109 → 110 W`，CPU 温墙 `100 → 99 → 100 °C`。
- 风扇表 `1,2,3,4,5,6,10,10,10,10` → `2,2,3,4,5,6,10,10,10,10` → 原表，两次回读确认；全速 `关 → 开 → 关`。
- 操作后以独立 `LegionAgent --probe` 与 `Fan_Get_Table` 核对：已恢复 Balanced、10 项原始限制、十点曲线和全速状态；官方 Fn 热键服务仍在运行。GPU 参数仅做只读验证，未调用 NVAPI 采样。不改变任何联想服务的启动类型。

## 2026-12-15 · WP2 真机验收

- `82WM` 管理员探测：AC 在线、冲突服务列表空，电池 `24.8 °C` / 出厂 `2023-12-11` / 首用 `2024-06-04`；设计 `80,000 mWh`、满充 `71,540 mWh`、循环 64 次。
- Always-On USB 初始 `off`，实测 `off → on_when_sleeping → off` 与 `off → on_always → off`；每步经生产 WindowsHardware 路径写入，独立刷新回读。夜间充电初始关闭，`关 → 开 → 关` 同样通过。最终 USB 与夜间充电均为关闭，翻盖开机保持关闭（仅做只读实测，不测试翻盖触发上电）。
- 翻盖开机优先读取 WMI `0x00030000`；UEFI 回退仅接受已存在、属性 `0x7` 的 4 字节 `FBSWIF`。只读探测可回退，写失败不切换后端；回退选择和数据格式有回归覆盖，未实机写入 UEFI。
- 隔离的真实 Agent 无自动化/插件和首页客户端。Slint 电池页测试走生产订阅路由，12 次更新均无 GPU 字段，Agent 记录遥测启动/结束且未进入 NVAPI 加载。未停止、启动或改动原厂联想服务。

## 2026-12-15 · A 面 Logo 灯（只读实机确认）

- `82WM / LPCN65WW` 下，管理员可读取 `ROOT\WMI`：`LENOVO_LIGHTING_DATA` 的 Logo 灯条目为 `Lighting_ID=3 / Control_Interface=1 / Lighting_Type=0`，`Active=True`、`State_Type_Num=2`。本次枚举没有看到有效 `ID=5` 条目，不把其他灯光区域当作 Logo 或接口灯。
- 对 `LENOVO_LIGHTING_METHOD.Get_Lighting_Current_Status` 传入 `Lighting_ID=3` 成功回读：`ReturnValue=True / Current_State_Type=0 / Current_Brightness_Level=0`。先记录原始状态和亮度码，不将 `Brightness_Level=0` 当作不支持，也不从单次回读推定开关编码。`Set_Lighting_Current_Status` 可枚举但本次没有调用，未验证亮灯和原值恢复。
- 仅只读探测，未改服务、未启动 NVAPI 或推进后续 WP。原始记录见 `target/dev-next/logo-light-readonly.json`。

## 2026-12-15 · A 面 LOGO 写验和 WP3 真机结果

- LOGO 复用 Lenovo Lighting WMI（`ID=3 / Interface=1 / Type=0`），与白光键盘 `ID=0` 分开。只接受有效的二态能力记录、状态码 0/1 和驱动成功应答；写入始终使用亮度参数 0。确认 AC、无冲突后，真机驱动回读 `false → true → false`，没有用肉眼确认亮灭。记录：`target/dev-wp3/82wm-logo.jsonl`。
- CCD 识别出 `CSO161B` 内屏，刷新率档位 30/48/60/100/120/240 Hz。HDR `关 → 开 → 关`，前后保持 240 Hz。OD 的 `0x001A0000` 能力在本机未枚举，回退 GameZone，`开 → 关 → 开`。记录：`target/dev-wp3/82wm-display.jsonl`、`target/dev-wp3/82wm-wmi-display.json`。
- 本机 `IsSupportGSync=2`、`IsSupportIGPUMode=3`，支持标志按非零处理；iGPU `0x00010000` 能力为 7。当前 GSync 状态为 1（独显直连）。真机已枚举独显活跃进程并返回 `monitor_connected`；重启请求被冲突保护拒绝，没有调用 PnPUtil。记录：`target/dev-wp3/82wm-gpu.jsonl`。
- 纯核显/自动混合仅做真机能力探测及 Mock 回读。真机写验要求普通混合模式已经随 Windows 重启生效；本轮未改变 MUX 或重启系统。独显采样先检查操作系统报告的设备电源状态，再按需读取 NVAPI；电池页真机复测未进入 NVAPI 加载路径。

## 2026-12-15 · WP4 82WM 真机接口

- Fn 锁：82WM 的 `SystemFamily=Legion R9000P ARX8`，EnergyDrv 原始 DWORD 的 bit 10 正向解码。真机开关、独立读回与恢复 `关 → 开 → 关` 通过。未知机型不按 Lenovo 厂牌猜极性。`target/dev-wp4/82wm-fn.jsonl`。
- Win 键锁：GameZone `IsSupportDisableWinKey=1`，`0 → 1 → 0` 回读通过，收到两次锁状态事件。事件只作为重新探测的信号，不把 payload 当最终状态。`target/dev-wp4/82wm-win.jsonl`。
- 本机是 Precision 触控板，`HKCU` 的 `Enabled` 为 DWORD `1`；但管理员运行 `GetIfSupportOrVersion(0x12)` 实测返回 `0`，不满足 Precision 快捷键入口的判据 `>= 0x18`。因此未注入 `Ctrl+LWin+F24`，选用 GameZone（`IsSupportDisableTP=1`）。GameZone 状态 `1 → 0 → 1` 回读、恢复通过，Windows `Enabled` 始终为 `1`；只确认固件回读，未物理验证触控输入是否被禁用。原始记录 `target/dev-wp4/82wm-locks-readonly.json`、`target/dev-wp4/82wm-touchpad.jsonl`。
- 未停止或改动原厂服务，`LenovoFnAndFunctionKeys` 在运行。`Fn+Space` 在以前的白光背光任务已由用户确认，此轮未代按实体键。外设锁命令仅手动，所有写入做 AC 与冲突检查；已选触控板后端写失败不切换到另一个后端。
- 管理员真机 Agent 在无遥测订阅时，收到外部 Win 键锁 WMI 变更并通过 `LegionCLI status` 发布切换及恢复值；`SetWinKeyStatus` 无返回字段，使用独立 getter 判断结果。Fn 服务切换前后均为 Running，未加载 NVAPI。记录：`target/dev-wp4/82wm-win-agent-event-retry.jsonl`。

## 2026-12-15 · WP5 设计边界

- 用户反馈 WP4 各项锁定正常。以前明确是临时「暂停联想服务」，覆盖 ImControllerService / LenovoLightingService；以该要求覆盖实施稿中的改启动类型和结束进程。Fn 服务只读提示。
- 沿用设置页外观与 Slint token，仅增加「后台服务」和冲突组件的操作；后台自启与已有的普通权限界面自启明确分开。
- 真机 WP5 前 Vantage 和 Legion Zone 已安装但未运行，Legion Space 未检测到；官方 `LenovoFnAndFunctionKeys` 与 `lenovoutilityservice.exe` 在运行。未改变此状态。服务跟踪只保留本次 Windows 启动期；仅暂停成功后才记入恢复记录，避免对初始已停止的服务产生启动副作用。
- 真机 UAC 关联令牌不具备文件模拟所需级别（1346）；改为确认同一用户的普通权限桌面令牌执行规则文件读写。前台 UI 由现有 Explorer 实例启动（不回退到管理员令牌）；真机查询 `TokenElevation=0`，使用设置页入口避免请求 GPU 遥测。
- 真机确认开发路径拒绝注册最高权限任务，结果仍为关闭。挂载到受保护的 `%ProgramFiles%\LegionRust` 后才允许启用；未安装、未做登录触发测验。

## WP5 补充 · Windows 联想自启

- 82WM 本机唯一符合严格白名单的既有登录任务是 `\Lenovo\LenovoNowTask`：路径与 Lenovo Now 可执行文件一致，含登录、时间和事件触发器；禁用该任务会暂停全部触发器。三个 Lenovo Now 的其他任务及已停用的 UDC 诊断任务不改。实际未发现受控的联想经典启动应用；Lenovo Hotkeys 是商店 StartupTask，排除。
- 经典启动项使用 `StartupApproved` 的对应注册表值，不删除原始 `Run` 或快捷方式；只写已识别的 12 字节状态或原先不存在的值。专用 HKLM 日志先落盘，再写目标；恢复只对仍匹配原定义且状态未被用户改变的项目进行。匹配进程使用完整规范化路径及用户 SID，不按进程名强杀，也不改 SCM。
- 82WM 在 Lenovo Now 未运行时短暂禁用真任务及本轮临时 HKCU `Run` 测试条目，Agent 重启后仍能恢复，随后恢复任务并清除测试条目。任务和服务状态与基线一致，未进入 NVAPI。记录见 `target/dev-wp5-startup/real-startup-5497e0edb55d49ebb4d2c2774960639d/result.txt`。

## WP5 补充 · Agent 管理员自启未安装

- 82WM 上 `C:\Program Files\LegionRust\LegionAgent.exe` 不存在，任务计划程序没有 `\LegionRust\LegionAgent`，当前 UI 来自 `target/dev-wp5-startup/debug`。前轮同场景真机日志确认受保护路径检查拒绝开发版；本轮未重发启用写入请求。
- 原先读取任务状态不检查启用资格，导致开发版可以点击启用但只看到通用操作失败。现在任务状态和启用受阻原因分别返回，共用同一安全检查，写入时仍复检。联想自启是独立操作，本轮只读回 `LenovoNowTask` 仍由本应用暂停。

## 游戏自动调度 · WP-G1

- 当前分支含既有未提交的 Instant Boot/遥测/UI 改动；仅叠加 WP-G1，不回退既有内容。
- 状态机验收使用 `MockHardware` 与可控时钟/电源；第一阶段不启用 Agent 驱动循环，不调用实际内存清理、弹窗或游戏探测。
- `game_session.json` 先写入调度目标，再确认回读；恢复时比较当前状态与本会话记录，手动覆盖优先。

## 游戏自动调度 · WP-G2

- WP-G1 保存为 520156b。在单独保存既有改动时零上下文补丁的位置偏移由 7ba05ba 修正；未改写历史。
- 注册表使用线程身份的 RegOpenCurrentUser。dGPU 复用现有 NVAPI 进程查询，仅在 Win32 PnP 返回唯一 NVIDIA 卡、确认 AC 与 D0 时，才允许初始化和查询；查询前再次复检。
- 82WM（BIOS LPCN65WW）当前用户 GameConfigStore 无可见子项，验证了空目录处理但无法验证真机正向命中；实测时独显为 D0，D3/未知/非 AC 不加载的约束由注入测试覆盖。
- 标准模式以受限交互令牌裁剪同一用户与会话的非关键后台进程，保护前台、游戏进程树和反作弊；Standby 仅在显式高级模式使用线程私有令牌，不改变进程全局权限。

## 游戏自动调度 · WP-G3

- 弹窗是独立 Win32 组件，未启动生产调度循环。只复用一个无激活顶层窗口；新通知重置倒计时，完成结果仅更新仍可见的弹窗。托盘已定义暂停／恢复动作，未提供调度状态源时显示灰色的「游戏调度：尚未接入」。
- 线程使用系统 DPI 配置和主屏工作区，避免改变托盘及其它 Agent 线程的 DPI。主题按当前用户 `AppsUseLightTheme` 读取；文本单行超过可用宽度时省略，不扩大窗口。
- 82WM 当前主屏是 2560×1600、144 DPI；实际弹窗矩形 (2026, 1402, 2536, 1576)。中文样例使用 GDI 在 144/168 DPI 测量，三个状态的文本均放得下；没有改系统缩放做 175% 目视检查。
- 首次分层绘制后进程 GDI 计数从 0 变为 1；预热后重新测试完整生命周期及额外三次显示／退出，句柄计数均恢复到预热基线，无持续增长。未启动或替换生产 Agent。

## 游戏自动调度 · WP-G4

- 仍使用 IPC v1/64 KiB framing。老请求保持 Snapshot 响应；只有新方法返回专用配置或候选列表。整份配置先验校验消息预算；发现结果按字节预算装入响应。配置以 revision 乐观锁校验，保存成功后才热更新。
- 生产默认关闭，损坏 TOML 降级且保留原文件；损坏会话日志使调度器单独不可用，避免猜测硬件基线。有效进程快照失败不视作游戏退出；休眠期间停止调度，唤醒后重新探测。关闭总开关时恢复由调度器接管的设置。
- Mock 只识别显式配置的测试进程，不查询真实游戏注册表和独显进程；弹窗仅记录日志，内存清理结果固定。实机手动清理必须有检测到的游戏，沿用现有保护与冷却；未运行真机清理。

## 游戏自动调度 · WP-G5

- Slint 控件是协议模型投影，草稿按字段编辑原类型，不丢失未展示的探测周期、恢复通知、档案电池回退或内存门槛覆盖等字段。自定义参数复制使用设备状态回读，不改设备、不读取自定义页未应用的值；弹窗预览使用已保存的持续秒数。
- IPC v1 不变：配置前后各读取状态，取一致 revision；写入前再核对 revision 与原配置内容（覆盖 Agent 重启后计数重置的常见情形），最终由 Agent 原子检查并持久化。只在游戏页签按需取得配置，缺少可选状态字段的旧 Agent 不请求新接口。
- 游戏页每秒读取状态以呈现恢复倒计时；不会为此启动遥测或新增 dGPU 查询。测试后端检查首页徽章、页签、旧 Agent 降级和冲突处理；Mock 不替代真机的硬件／通知验收。
