# Legion Rust 游戏自动调度功能实施规划（GPT 开发交接版）

> **文档定位**：面向 `Legion_Rust` 仓库（3 App + 10 Crate）的完整「游戏自动调度」设计与分阶段实施手册，按工作包（`WP-G1` ~ `WP-G5`）逐步落地。
> **参考项目**：[LenovoLegionToolkit](https://github.com/LenovoLegionToolkit-Team/LenovoLegionToolkit)（`GameAutoListener`、`GameConfigStore`、`EffectiveGameMode`、串行化状态迁移与按需监听设计）。
> **验证基线**：Windows 11 / Lenovo Legion R9000P ARX8（`82WM`，BIOS `LPCN65WW`，Ryzen 9 7945HX + RTX 4060 Laptop，2560×1600 高分屏）及 `--mock` 模拟设备。

---

## 0. 给执行者（GPT）的强制工程约束

在修改任何代码前，**必须严格遵守以下红线**（与 `docs/plan/implementation_gap_and_plan.md` 保持一致）：

1. **零自研内核驱动与零新增外部依赖**：
   - 仅使用 Windows 原生 Win32/NT API、NVAPI 与联想官方签名驱动（`root\WMI` / `\\.\EnergyDrv`）；
   - 工作区使用离线 `.cargo-cache`，**禁止随意引入新第三方 Crate**，复用现有 `windows-sys`、`tokio`、`serde`、`serde_json`、`toml`、`slint`、`tracing`。
2. **轻量化与零独显唤醒原则**：
   - 游戏探测默认不调用 NVAPI；即使开启「独显活跃进程」辅助探测，也**必须**先通过 `gpu::device_power()` 确认独显处于 `PowerDeviceD0`，休眠（`D3`）或电源未知时严禁加载/查询 NVAPI；
   - `legion-ui` 保持 Slint `winit + software` 渲染器；非首页/非显卡页维持被动订阅；
   - 严禁高频 WMI 轮询（进程枚举使用纯用户态 `Toolhelp32`）。
3. **安全边界与向后兼容**：
   - `LegionAgent.exe` 以管理员权限运行：右下角弹窗**禁止**包含打开网页/启动任意程序的交互，仅允许“展示信息 + 自动关闭 + 点击关闭”；读写用户目录配置文件必须通过 `interactive_user::as_user` + 防符号链接/重解析点校验；
   - `legion-common` 现有结构体（如 `Extensions`、`Snapshot`）新增字段**必须**添加 `#[serde(default, skip_serializing_if = "Option::is_none")]`（或 `#[serde(default)]`），确保旧版客户端协议兼容；
   - 不可信 Lua 插件（`ControlOrigin::Plugin`）**继续保持禁止**操作外设锁（`FnLock`/`WinKeyLock`/`TouchpadLock`）与 `RestartDiscreteGpu`，仅向新增的 `ControlOrigin::GameScheduler` 放行外设锁。
4. **构建与验收纪律**：
   - 若本机已有运行中的管理员 `LegionAgent.exe`，验证编译使用 `--target-dir target/dev-game` 隔离目录，避免锁文件冲突；
   - 每个 WP 完成后必须全部通过：
     - `cargo fmt --all -- --check`
     - `cargo clippy --workspace --all-targets -- -D warnings`
     - `cargo test --workspace`
   - 严禁恢复用户已删除的旧 UI 组件（首页手动独显采样按钮、实时监控表格/折线图、首页剩余电量卡片）。
5. **已确认的产品与架构拍板（强制执行，无需再向用户二次确认）**：
   - **放宽外设锁插电限制**：解除 `FnLock`、`TouchpadLock`、`WinKeyLock` 的 `ACLineStatus == 1` 硬限制（硬件在电池下安全可用，但仍保留联想控制冲突服务校验），同时**严格保留**电池供电下禁止自动切换野兽模式与自定义功耗的限制；
   - **内存清理默认策略**：默认仅执行安全低抖动的**后台进程工作集裁剪（`WorkingSetOnly`）**，将清理系统 Standby List（`WorkingSetAndStandby`）作为**进阶可选开关**（默认关闭），仅在进入游戏时执行一次，严禁游戏内周期清理；
   - **桌面 UI 入口布局**：在现有「自动化调度」页（`crates/legion-ui/ui/pages/automation.slint`）顶部新增双页签切换 **`游戏自动调度` | `通用自动化规则`**，**保持左侧栏 8 项整洁，不新增侧栏一级页面**。

---

## 1. 需求清单与现有代码差距对照

### 1.1 全部功能需求

1. **参考 Lenovo Legion Toolkit 的多源游戏识别与串行调度**：支持手动档案 + Windows `GameConfigStore` 自动发现 + 可选零唤醒 dGPU 活跃进程 + 排除黑名单；按需启停监听，状态迁移严格串行防竞态。
2. **状态保存与恢复机制**：
   - 进入首个游戏前保存当前完整基线（性能模式或自定义模式含全部功耗/温墙/10 点风扇曲线/风扇全速，以及 Fn 锁、触控板锁、可选 Win 键锁）；
   - 进入游戏后切换至用户选择的**野兽模式（Performance）**或**自定义模式（Custom）**（也支持保持当前/均衡）；
   - 所有游戏退出后按安全顺序恢复原状态，支持 Agent 异常重启兜底恢复。
3. **进入游戏前可选动作（全局默认 + 单游戏覆写）**：
   - **右下角弹窗提醒**：进入游戏前在主屏右下角弹出非抢焦点悬浮提示卡片，展示游戏名、目标模式与已执行准备项，**几秒后自动关闭**（默认 `4` 秒，可配置开关与时长 `2..=15` 秒，点击可提前关闭）；
   - **类 Legion Zone 内存清理**：进入游戏前执行一次安全后台进程工作集裁剪（可选叠加系统 Standby List 清理），跳过系统关键进程/反作弊/游戏自身，统计并展示释放内存（MB）；
   - **开启 Fn 锁**：按需开启 `FnLock`（退出恢复）；
   - **触控板防误触**：按需开启 `TouchpadLock`（退出恢复；同时顺带支持可选 `WinKeyLock`）。
4. **五大调度优化**：
   - **多游戏检测**：维护活跃游戏集合，所有游戏全部退出后才触发恢复；多游戏并存时按确定优先级切换策略；
   - **电源检测**：电池供电时禁止自动切换野兽模式（及依赖 AC 的自定义模式），支持游戏中途拔电/插电动态处理；
   - **用户优先**：用户通过 UI/CLI/托盘或 `Fn+Q` 手动切换模式后，当前游戏会话**暂停自动调度**，直到手动恢复或所有游戏退出后自动重置；
   - **延迟恢复**：所有游戏退出后等待可配置秒数（默认 `5 秒，范围 `0..=120` 秒），期间若有游戏启动/重启则自动取消恢复，防止频繁切换；
   - **独立游戏配置**：不同游戏可配置不同的目标模式、功耗/温墙限值、散热策略（固件默认 / 风扇全速 / 10 点风扇曲线）与进游戏前动作。
5. **可选游戏库扫描**：Agent 内置安装库扫描只读 Windows `GameConfigStore`。已授权的平台与自选目录由同一个 Lua 游戏库扫描插件处理，结果汇总至「扫描游戏」供用户导入。设计和实施阶段见[游戏库扫描插件计划](game_library_scanner_plugin_plan.md)。

### 1.2 现有代码关键触点（精准定位）

| 现有文件 | 当前行为 | 本次需改动/注意的点 |
|---|---|---|
| `crates/legion-service/src/lib.rs:163-168` | 非 `ControlOrigin::User` 一律拒绝 `is_peripheral_lock()` | 新增 `ControlOrigin::GameScheduler`，仅放行 `GameScheduler` 调用外设锁，`Plugin` 保持拒绝 |
| `crates/legion-service/src/lib.rs:309-312, 386-404` | `ThermalModeChanged` 一律按 `from_hotkey = true` 写入 `ControlOrigin::User` | 必须增加**软件自触发抑制窗口（如 1500ms）**，避免调度器切模式后 WMI 回声误判为用户按 `Fn+Q` 导致自我暂停 |
| `crates/legion-service/src/lib.rs:505-542` | `watch_games` 仅按精确 `.exe` 文件名 2s 轮询，无状态跟踪 | 保留给旧 `Pipelines` 使用或重构复用同一底层进程快照；新增独立 `GameScheduler` 任务 |
| `crates/legion-device/src/hardware.rs:602-618` & `crates/legion-hal/src/backends/touchpad.rs:74-76` | 外设锁写入目前调用 `check_power_setting_write()` 强制要求插电 | **必须**拆出 `check_tuning_conflicts_only()` 放宽 `FnLock`/`WinKeyLock`/`TouchpadLock` 的插电限制（电池下安全可用，仍检查冲突服务），同时严格保持野兽模式与自定义功耗校验 AC |
| `crates/legion-hal/src/backends/touchpad.rs:78-83` | 用户按住 `Ctrl/Shift/Alt/Win` 时返回 `HalError::Conflict` | 调度器执行触控板锁时增加**有界重试**（3 次 × 200ms），仍失败则记日志软降级，不阻断性能模式切换 |
| `crates/legion-service/src/presets.rs` | 已实现 10 项 `PowerLimit` 的安全升/降序写入规划与逆序回滚 | 直接复用于自定义游戏档案应用与自定义基线恢复（抽象出内部 `apply_power_preset_with_origin`） |
| `apps/legion-agent/src/tray.rs` | 独立 Win32 消息线程管理托盘与右键菜单 | 仿照其线程/窗口管理模式新增 `apps/legion-agent/src/popup.rs` 实现右下角自动关闭弹窗，并在托盘菜单增加调度快捷开关 |

---

## 2. 总体架构与状态机

### 2.1 模块协作图

```mermaid
flowchart TD
    subgraph HAL["legion-hal (纯 Win32 用户态)"]
        P1["processes.rs: 进程枚举 + 候选全路径 + 前台 PID"]
        P2["game_store.rs: 读取 HKCU\\System\\GameConfigStore\\Children"]
        P3["memory.rs: 安全工作集裁剪 + 可选 StandbyList 清理"]
        P4["gpu.rs: 零唤醒 D0 检查 + 活跃进程过滤"]
    end

    subgraph Service["legion-service::game_scheduler"]
        D["Detector: 多源游戏发现 + 黑名单过滤 + 多游戏 PID 追踪"]
        FSM["GameScheduler 串行状态机 (单一状态锁)"]
        SS["BaselineStore: 基线快照 + game_session.json 崩溃兜底"]
        EX["Executor: 弹窗通知 -> 内存清理 -> 模式/功耗/风扇 -> 外设锁"]
    end

    subgraph AgentUI["apps/legion-agent & crates/legion-ui"]
        POP["popup.rs: 右下角非抢焦点自动关闭弹窗"]
        TRAY["tray.rs: 托盘状态与暂停/恢复快捷项"]
        IPC["legion-protocol: 按需配置读写 + 轻量实时摘要"]
        UI["automation.slint: 游戏自动调度 / 通用规则 双页签"]
    end

    P1 & P2 & P4 --> D
    D --> FSM
    FSM <--> SS
    FSM --> EX
    EX --> P3
    EX --> POP
    FSM --> IPC --> UI
    TRAY --> FSM
```

### 2.2 串行状态机转换规则

```mermaid
stateDiagram-v2
    [*] --> Disabled: enabled = false
    Disabled --> Idle: enabled = true

    Idle --> Active: 首个游戏启动 (0 -> 1)\n1. 保存基线快照 + 写 game_session.json\n2. 触发右下角弹窗提醒\n3. 内存清理(若开启)\n4. 电源检查并切模式/功耗/风扇\n5. 外设锁(Fn/触控板/Win)
    Active --> Active: 多游戏增减 (N >= 1)\n不覆盖基线; 按优先级切换目标档案\n不重复清理内存; 档案变化可轻提示
    Active --> Active: 中途拔电/插电\n拔电降级防报错; 插电按需升档
    Active --> PausedByUser: 收到用户手动切模式 (UI/CLI/托盘/Fn+Q)\n暂停自动调度, 保留基线供参考
    Active --> RestorePending: 全部游戏已退出 (1 -> 0)\n启动 restore_delay_seconds 倒计时

    RestorePending --> Active: 倒计时内有游戏启动/重启\n取消倒计时, 无缝续接
    RestorePending --> Idle: 倒计时归零\n恢复基线状态 + 删除 game_session.json\n可选弹窗提示已恢复
    RestorePending --> PausedByUser: 倒计时期间用户手动切模式\n取消性能模式恢复

    PausedByUser --> Active: 用户手动点击“恢复自动调度”\n立即按当前活跃游戏重应用
    PausedByUser --> RestorePending: 全部游戏已退出 (1 -> 0)\n延迟后重置暂停状态(默认仍恢复未改外设锁)

    Active --> Disabled: 用户关闭总开关 (立即恢复基线)
    RestorePending --> Disabled: 用户关闭总开关 (立即恢复基线)
    PausedByUser --> Disabled: 用户关闭总开关 (清理会话)
```

---

## 3. 核心功能详细规范

### 3.1 右下角弹窗提醒（`apps/legion-agent/src/popup.rs`）

**为什么采用原生 Win32 悬浮窗而非 `Shell_NotifyIconW(NIF_INFO)` 气泡？**
- Windows 专注助手（Focus Assist）在全屏/游戏启动时会自动吞掉系统托盘气泡与 Toast；
- 原生 Win32 边框less 悬浮窗可精确控制**不抢焦点**、**精确倒计时自动关闭**、**不依赖 `LegionUI.exe` 存活**且**零新增外部依赖**（`apps/legion-agent/Cargo.toml` 已包含 `Win32_Foundation`、`Win32_Graphics_Gdi`、`Win32_UI_WindowsAndMessaging`）。

**实现规范**：
1. **线程与通信**：
   - `PopupHost::start() -> io::Result<Self>` 启动独立线程 `"legion-popup"`，维护单个隐藏顶层窗口与 `std::sync::Mutex<Option<PopupNotice>>` + `PostMessageW(hwnd, WM_APP_SHOW, 0, 0)`；
   - 对 Tokio 侧暴露完全非阻塞的 `popup.show(notice: PopupNotice)`；`Drop` 时发送 `WM_CLOSE` 并 `join()`，确保 Agent 退出干净无悬挂线程。
2. **窗口样式与防抢焦点（严禁打断游戏启动）**：
   - 扩展样式：`WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED`；
   - 窗口样式：`WS_POPUP`；
   - 显示方式：`SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW)`，严禁调用 `SetForegroundWindow` 或 `SW_SHOW`；
   - 窗口过程处理 `WM_MOUSEACTIVATE => MA_NOACTIVATE as isize`，即使鼠标点击关闭也绝不抢夺前台焦点。
3. **DPI 适配与右下角定位**：
   - 使用 `SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work_area, 0)` 获取主屏不含任务栏的工作区矩形；
   - 通过 `GetDC(null_mut())` + `GetDeviceCaps(hdc, LOGPIXELSX)` 计算缩放因子 `scale = dpi / 96.0`（2560×1600 150%/175% 下清晰不发糊）；
   - 基础逻辑尺寸：`width = 340px`, `height = 116px`, `margin = 16px`（均乘以 `scale`）；
   - 左上角坐标：`x = work_area.right - w - margin`, `y = work_area.bottom - h - margin`。
4. **视觉呈现与深浅主题跟随**：
   - 读取 `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\AppsUseLightTheme` 判断深/浅色模式（复用与 `legion-app/src/config.rs` 一致的逻辑）；
   - 使用 GDI 绘制圆角卡片（`RoundRect`）+ 左侧 4px 强调色条（加速激活=蓝/青色，电池限档=琥珀色，已恢复=绿色）+ `Segoe UI` / `Microsoft YaHei UI` 清晰字体：
     - **标题行**（加粗 14px）：如 `Legion Rust · 即将进入游戏模式` / `Legion Rust · 已恢复原状态` / `Legion Rust · 电池模式已限档`；
     - **正文行 1**（12px）：游戏名与目标模式，如 `黑神话：悟空 → 野兽模式` 或 `原神 → 自定义模式 (PL1 55W / TGP 115W)`；
     - **正文行 2**（11px 次要色）：进游戏前准备项摘要，如 `清理内存 · 开启 Fn 锁 · 锁定触控板`（若内存清理已完成可刷新显示释放量，如 `已释放内存 1,280 MB`）；
     - **底部倒计时细进度条**（3px 高）：每 `100ms` 刷新一次进度条宽度，直观反馈剩余自动关闭时间。
5. **自动关闭与防堆叠**：
   - `SetTimer(hwnd, TIMER_TICK, 100, None)` 驱动进度条与剩余时间计算；到达 `duration_secs`（默认 `4` 秒，配置范围 `2..=15` 秒）后自动 `KillTimer` + `ShowWindow(hwnd, SW_HIDE)`；
   - 左键或右键点击卡片任意位置立即隐藏（`WM_LBUTTONUP | WM_RBUTTONUP`）；
   - 若上一条弹窗尚未关闭又收到新通知：原地更新文本并重置倒计时，不堆叠多个窗口；
   - 配置支持：`popup_enabled: bool`（默认 `true`）、`popup_duration_seconds: u8`（默认 `4`，范围 `2..=15`）、`popup_on_restore: bool`（退出恢复时是否提示，默认 `true`）。
   - **触发时机**：首个游戏被检测到时**第一时间弹出**“即将进入游戏模式”（告知即将切入的模式与准备动作，让玩家在游戏加载画面前立刻看到提示），清理/切换完成后若弹窗仍可见则原地更新为最终结果（例如附带释放内存 MB 或电池限档说明），并继续自动倒计时关闭。

---

### 3.2 多源游戏检测与多游戏并发仲裁

1. **进程快照增强（`crates/legion-hal/src/backends/processes.rs`）**：
   - 新增 `ProcessInfo { pid: u32, exe_name: String, full_path: Option<String> }`；
   - 提供 `snapshot_matching(candidates: &MatchIndex) -> io::Result<Vec<ProcessInfo>>`：单次 `TH32CS_SNAPPROCESS` 遍历，仅当 `exe_name` 命中候选集（用户档案 / `GameConfigStore` 索引 / dGPU PID）时，才调用 `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` + `QueryFullProcessImageNameW` 获取规范化小写完整路径；
   - 新增 `foreground_pid() -> Option<u32>`（`GetForegroundWindow` + `GetWindowThreadProcessId`），**仅在当前存活游戏数 ≥ 2 时调用**，用于多游戏前台策略仲裁。
2. **Windows `GameConfigStore` 读取（`crates/legion-hal/src/backends/game_store.rs`，参考 LLT）**：
   - 通过 `interactive_user::as_user` 枚举 `HKEY_CURRENT_USER\System\GameConfigStore\Children` 下的子键；
   - 读取 `MatchedExeFullPath`（`REG_SZ`）与 `Flags`（`REG_DWORD`）、`TitleId`/`DisplayName`（若有）；
   - 过滤掉不存在或系统目录（`C:\Windows\`）下的非游戏路径；每 30 秒或配置变更时刷新一次内存缓存，避免高频遍历注册表；
   - 提供 `discover_installed_games()` 给 IPC `game_scheduler.discover_games`，合并 `GameConfigStore` 记录供 UI 一键导入。
3. **零唤醒 dGPU 活跃进程（可选，默认 `false`）**：
   - 在 `legion-hal/src/backends/gpu.rs` 暴露轻量只读函数 `active_processes_without_wake() -> Option<Vec<GpuProcess>>`：
     - 先检查 `find_device()` 确认 `device.power == PowerDeviceD0` 且已接 AC；否则直接返回 `None`，绝不初始化 NVAPI；
     - 过滤内置非游戏系统/创作/浏览器黑名单（`dwm.exe`、`explorer.exe`、`chrome.exe`、`msedge.exe`、`firefox.exe`、`obs64.exe`、`discord.exe`、`steamwebhelper.exe`、`wallpaper32.exe`、`wallpaper64.exe`、`blender.exe` 等）与用户 `excluded_executables`。
4. **多游戏追踪与档案选择优先级**：
   - `active_games: BTreeMap<String, ActiveGame>`（键为规范化全路径或进程名，记录存活 `pids: BTreeSet<u32>`、`display_name`、`source`、`profile_id: Option<String>`、`started_at`）；
   - 任意游戏新 PID 出现则加入集合；某游戏全部 PID 退出后移出集合；
   - 仅当 `active_games` 从 `0 -> 1` 时保存基线、弹进游戏提示、执行内存清理；仅当 `active_games` 从 `1 -> 0` 时进入 `RestorePending`；
   - 当 `active_games.len() >= 2` 时，选出**主游戏（primary game）**决定生效档案：
     1. 若当前前台进程属于某个活跃游戏 → 选中该游戏（若前台切到浏览器/桌面等非游戏窗口，**保持上一次主游戏不变**，防止 Alt+Tab 抖动）；
     2. 否则，优先选有显式 `GameProfile` 的游戏；
     3. 否则，选最近启动的游戏。

---

### 3.3 类 Legion Zone 内存清理（`crates/legion-hal/src/backends/memory.rs`）

- **数据结构**：
  ```rust
  #[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
  #[serde(rename_all = "snake_case")]
  pub enum MemoryCleanupMode {
      #[default]
      Off,
      WorkingSetOnly,         // 默认推荐：仅裁剪后台进程工作集
      WorkingSetAndStandby,   // 进阶可选：工作集裁剪 + 清理系统 Standby List
  }

  pub struct MemoryCleanupReport {
      pub trimmed_processes: u32,
      pub standby_purged: bool,
      pub before_avail_mb: u32,
      pub after_avail_mb: u32,
      pub reclaimed_mb: u32,  // after_avail_mb.saturating_sub(before_avail_mb)
  }
  ```
- **安全执行步骤**（在 `tokio::task::spawn_blocking` 中运行，设置 3 秒超时保护）：
  1. 调用 `GlobalMemoryStatusEx` 读取清理前 `dwMemoryLoad`（使用率 %）与 `ullAvailPhys`；若 `dwMemoryLoad < min_percent` 则跳过；
  2. 枚举进程并跳过以下白名单：
     - `pid <= 4` 与自身 `GetCurrentProcessId()`；
     - 关键系统与音频进程：`smss.exe`、`csrss.exe`、`wininit.exe`、`services.exe`、`lsass.exe`、`svchost.exe`、`dwm.exe`、`fontdrvhost.exe`、`winlogon.exe`、`audiodg.exe`、`explorer.exe`、`memory compression`；
     - 常见反作弊与驱动伴生进程（前缀/精确匹配）：`easyanticheat*`、`beservice.exe`、`vgc.exe`、`vgtray.exe`、`ace-*`、`sguard*`、`faceit*`、`punkbuster*`；
     - 自身组件：`legionagent.exe`、`legionui.exe`；
     - **保护集合**：当前启动的游戏 PID 集合及其父进程 PID（如 Steam/WeGame/启动器，避免刚拉起游戏就被裁工作集）。
  3. 对其余进程调用 `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA, 0, pid)`，成功则调用 `SetProcessWorkingSetSizeEx(handle, usize::MAX, usize::MAX, 0)`（静默忽略权限不足/已退出进程）；
  4. 若选择 `WorkingSetAndStandby`：在当前管理员令牌上通过 `AdjustTokenPrivileges` 启用 `SeProfileSingleProcessPrivilege`，使用 `GetModuleHandleW(w!("ntdll.dll"))` + `GetProcAddress("NtSetSystemInformation")` 调用 `NtSetSystemInformation(80 /* SystemMemoryListInformation */, &4u32 /* MemoryPurgeStandbyList */, 4)`；
  5. 再次调用 `GlobalMemoryStatusEx` 计算 `reclaimed_mb` 返回。
- **全局默认配置约定**：`GameProfileSpec::default()` 中 `memory_cleanup` 设为 `WorkingSetOnly`（勾选清理内存时默认仅执行安全工作集裁剪）；UI 中将其拆分为“进游戏前清理内存（安全工作集裁剪）”主开关与“进阶：同时清理系统 Standby List”二级可选开关（默认关），清晰提示后者可能轻微增加开放世界游戏首次切图加载耗时。
- **频率保护**：仅在会话进入（`0 -> 1`）时执行**一次**，并附带 `60s` 全局冷却时间；**严禁**在游戏运行期间定时重复清理。

---

### 3.4 状态保存与恢复、电源检测、用户优先与延迟恢复

1. **基线快照（`BaselineSnapshot`）**：
   - 包含 `thermal: BaselineThermal`（`Standard(PerformanceMode)` 或 `Custom { limits: Vec<PowerSetting>, fan_table: Option<[u16; 10]>, fan_full_speed: Option<bool> }`）、`fn_lock: Option<bool>`、`touchpad_lock: Option<bool>`、`win_key_lock: Option<bool>`；
   - 同时记录 `applied: AppliedMask`（记录调度器实际写入过的项及目标值）；
   - 原子保存到 `%LOCALAPPDATA%\LegionRust\game_session.json`（`--mock` 用 `game_session.mock.json`），恢复完毕后删除；Agent 启动时若发现残留文件且当前无游戏运行，自动执行一次安全恢复并清理文件。
2. **自定义游戏档案应用顺序（含功耗与散热）**：
   - 若目标为 `GameTargetMode::Custom(profile)`：
     1. 先调用 `ActivateCustomMode`（已处于 Custom 模式则跳过）；
     2. 若 `profile.power_limits` 非空：筛选出当前设备 `LimitState` 支持且在合法范围内的项（过滤越界项并记录告警），调用 `apply_power_preset_with_origin(ControlOrigin::GameScheduler, limits)`（复用 `presets::plan` 安全升/降序与失败回滚）；
     3. 应用 `profile.fan_strategy`：
        - `FirmwareDefault` → 关 `FanFullSpeed(false)`（若为 true）+ `ResetFanTable`；
        - `FullSpeed` → `FanFullSpeed(true)`；
        - `Table(levels)` → 校验 `validate_fan_table(&levels)`，关 `FanFullSpeed(false)`（若为 true）+ `FanTable { levels }`。
3. **电源检测规则**：
   - 实时结合 `legion_hal::backends::power::power_status()?.ACLineStatus == 1`（`--mock` 模式增加可配置模拟供电状态，默认 AC）与 `Trigger::OnAc` / `Trigger::OnBattery`；
   - 当 `block_performance_on_battery == true` 且当前为**电池供电**：
     - 禁止切换到 `Performance` 与 `Custom`（固件写自定义功耗同样需要 AC）；
     - 按 `battery_fallback` 执行：`SkipModeSwitch`（保持当前模式）或 `Balanced`（切均衡模式）；
     - 置位 `status.power_blocked = true`，在右下角弹窗显示“电池供电，已跳过野兽/自定义模式”；
     - 若外设锁（Fn 锁/触控板防误触）与内存清理已勾选，**仍可执行**（需配合解除 `hardware.rs:605` 与 `touchpad.rs:74` 对外设锁的 AC 硬限制）；
   - 游戏中途收到 `OnBattery`：更新 `power_blocked = true`，不尝试写野兽/自定义；
   - 游戏中途收到 `OnAc` 且状态为 `Active`（非 `PausedByUser`）：自动补执行目标 AC 性能/自定义档案。
4. **用户优先与 WMI 回声去重**：
   - 在 `LegionService` 维护 `recent_software_mode: Option<(SoftwareModeTarget, Instant)>`（每次 `set_performance` / `ActivateCustomMode` 成功写入后更新）；
   - 当 `listen()` 收到 `HardwareEvent::ThermalModeChanged` 并在 `refresh(true)` 发现模式变化时：
     - 若变化后的模式与 `recent_software_mode` 一致且耗时 `< 1500ms` → 判定为**软件自触发回声**，忽略；
     - 否则 → 判定为**真实用户物理 `Fn+Q` 切换**，向 `GameScheduler` 发送 `ManualOverrideEvent::ThermalMode`；
   - 当 UI/CLI/托盘通过 `ControlOrigin::User` 成功执行 `Performance` / `ActivateCustomMode` / `PowerLimit` / `FanTable` / `FanFullSpeed` 时，同样发送 `ManualOverrideEvent::ThermalMode`；
   - 当用户通过 `ControlOrigin::User` 手动修改 `FnLock`/`TouchpadLock`/`WinKeyLock` 时，发送 `ManualOverrideEvent::PeripheralLock(kind)`，将对应项从 `applied` 恢复掩码中清除（不触发整体暂停，仅避免退出游戏时顶掉用户的手动开关）；
   - 收到 `ManualOverrideEvent::ThermalMode` 且 `pause_on_manual_mode_change == true` 时：
     - 状态切为 `PausedByUser`（冻结自动模式切换）；
     - 所有游戏退出并过完延迟后：**不恢复性能/自定义模式**（尊重用户选择），但**默认仍恢复未被用户手动改过的外设锁**，随后自动重置回 `Idle`（下次开游戏恢复自动调度）。
5. **延迟恢复**：
   - `1 -> 0` 时启动 `tokio::time::sleep(Duration::from_secs(restore_delay_seconds))`（每秒更新一次 `RestorePending { remaining_secs }` 供 UI 展示）；
   - 倒计时期间若有任意受管游戏启动（如启动器拉起主程序、游戏热重启），立即取消计时器返回 `Active`；
   - 收到 `Trigger::Suspend`（进入休眠）时取消未完成倒计时，唤醒 `Resume` 后重新对账当前存活游戏与电源状态。

---

## 4. 数据结构、配置文件与 IPC 协议

### 4.1 配置文件路径与格式（`game_scheduler.toml`）

- 默认路径：`%LOCALAPPDATA%\LegionRust\game_scheduler.toml`（`--mock` 使用 `game_scheduler.mock.toml`），上限 `128 KiB`，独立于 `automation.toml`。
- 配置示例：

```toml
enabled = true
restore_delay_seconds = 8
pause_on_manual_mode_change = true
block_performance_on_battery = true
excluded_executables = ["obs64.exe", "wallpaper64.exe"]

[popup]
enabled = true
duration_seconds = 4
notify_on_restore = true

[detection]
use_game_config_store = true
use_discrete_gpu_processes = false
poll_interval_ms = 1500

[default_profile]
target_mode = { kind = "performance" }
battery_fallback = "skip_mode_switch"
memory_cleanup = "working_set_only"
memory_cleanup_min_percent = 0
fn_lock = "enable"
touchpad_lock = "enable"
win_key_lock = "keep"

[[profiles]]
id = "black-myth-wukong"
name = "黑神话：悟空"
enabled = true
match_target = { type = "executable", value = "b1-win64-shipping.exe" }
target_mode = { kind = "custom", power_limits = [
  { limit = "cpu_pl1", watts = 55 },
  { limit = "cpu_pl2", watts = 75 },
  { limit = "gpu_tgp", watts = 115 },
  { limit = "cpu_temp_limit", watts = 92 },
], fan_strategy = { type = "table", levels = [2, 3, 4, 5, 6, 7, 8, 9, 10, 10] } }
memory_cleanup = "working_set_and_standby"
fn_lock = "enable"
touchpad_lock = "enable"
```

### 4.2 核心类型位置（`crates/legion-common/src/game_scheduler.rs`）

- 配置结构：`GameSchedulerConfig`、`GamePopupConfig`、`GameDetectionConfig`、`GameProfile`、`GameMatchTarget`、`GameProfileSpec`、`GameProfileOverride`、`GameTargetMode`、`CustomThermalProfile`、`GameFanStrategy`、`BatteryGamePolicy`、`MemoryCleanupMode`、`TriStateAction`；
- 运行时轻量摘要（挂在 `Extensions.game_scheduler: Option<GameSchedulerStatus>`，带 `#[serde(default, skip_serializing_if = "Option::is_none")]`）：
  ```rust
  #[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
  pub struct GameSchedulerStatus {
      pub enabled: bool,
      pub phase: GameSchedulerPhase,
      #[serde(default)]
      pub active_games: Vec<ActiveGameSummary>,
      #[serde(default, skip_serializing_if = "Option::is_none")]
      pub active_profile_name: Option<String>,
      #[serde(default)]
      pub power_blocked: bool,
      #[serde(default, skip_serializing_if = "Option::is_none")]
      pub last_memory_reclaimed_mb: Option<u32>,
      #[serde(default)]
      pub config_revision: u32,
      #[serde(default)]
      pub recent_events: Vec<String>, // 保留最近 10 条
  }
  ```
- 发现候选结构：`DiscoveredGame { display_name: String, executable: String, full_path: Option<String>, source: GameSource }`。

### 4.3 IPC 协议扩展（`crates/legion-protocol/src/lib.rs`）

为不突破 `MAX_FRAME = 64 KiB` 且兼容旧版客户端：
- `Request` 维持 `VERSION = 1`；
- `Call` 新增：
  - `game_scheduler.get_config` → 返回 `Outcome::GameSchedulerConfig(Box<GameSchedulerConfig>)`（或独立的 `Call` 响应变体；注意评估现有 `Outcome` 只有 `Result(Box<Snapshot>) | Error(ApiError)` —— 为保持 `legion-ipc` 极简统一，也可以将 `GameSchedulerConfig` 放入专用方法响应 `Outcome::GameSchedulerConfig` 或新增轻量 `Outcome` 变体，旧客户端不发这些新方法即完全无感知！）；
  - `game_scheduler.replace_config { revision: u32, config: GameSchedulerConfig }` → 乐观锁校验（冲突返回 `ApiError::AutomationChanged`）+ 校验 + 原子保存 + 热更新，返回最新 `Snapshot`；
  - `game_scheduler.set_paused { paused: bool }` → 手动暂停/恢复，返回 `Snapshot`；
  - `game_scheduler.discover_games` → 返回 `Outcome::DiscoveredGames(Vec<DiscoveredGame>)`；
  - `game_scheduler.test_popup` → 触发一次示例右下角弹窗（用于 UI/CLI 预览效果与真机验收）；
  - `game_scheduler.clean_memory { mode: MemoryCleanupMode }` → 手动触发一次内存清理并返回最新 `Snapshot`（含 `last_memory_reclaimed_mb`）。

---

## 5. 分阶段实施计划（按序每次交付 1 个 WP）

> **执行建议**：每次让 GPT 执行 **1 个 WP**，验收通过后再推进下一个，降低回归风险。

---

### WP-G1：数据模型、权限放行、WMI 回声去重与核心状态机

**目标**：建立完整的类型体系与 `GameScheduler` 状态机（可在无 UI、纯单元测试与 `--mock` 下完整验证全部核心逻辑）。

#### 必改/新增文件
1. **`crates/legion-common/src/game_scheduler.rs`（新增）** & **`crates/legion-common/src/lib.rs`**：
   - 定义 §4.2 全部配置、档案、状态摘要类型与参数校验辅助函数（档案数 ≤ 64、延迟 `0..=120`、弹窗 `2..=15`、进程名/路径非法字符拒绝）；
   - 在 `Extensions` 新增 `#[serde(default, skip_serializing_if = "Option::is_none")] pub game_scheduler: Option<GameSchedulerStatus>`。
2. **`crates/legion-service/src/arbitration.rs` & `crates/legion-service/src/lib.rs`**：
   - `ControlOrigin` 新增 `GameScheduler`（优先级介于 `User` 与 `Pipeline` 之间：`User = 1`, `GameScheduler = 2`, `Pipeline = 3`, `Plugin = 4`）；
   - `apply()` 放行 `ControlOrigin::GameScheduler` 操作 `is_peripheral_lock()`，保持拒绝 `ControlOrigin::Plugin`；
   - 抽出 `apply_power_preset_with_origin(&self, origin: ControlOrigin, limits: Vec<PowerSetting>)` 供 `User` 与 `GameScheduler` 共用；
   - 实现 `recent_software_mode` 抑制窗口（1500ms），准确区分软件自写模式与真实物理 `Fn+Q` 切换，通过 `broadcast::Sender<ManualOverrideEvent>` 向调度器广播用户手动覆盖事件；
   - 在 `LegionService` 新增 `update_game_scheduler_status(&self, status: GameSchedulerStatus)`。
3. **`crates/legion-device/src/hardware.rs` & `crates/legion-hal/src/backends/touchpad.rs`**：
   - 外设锁（`FnLock`/`WinKeyLock`/`TouchpadLock`）改为仅校验联想控制冲突服务（`check_tuning_conflicts_only`），解除不必要的 `ACLineStatus == 1` 硬阻塞，使电池下也可防触控板误触和开 Fn 锁；野兽模式与自定义功耗继续严格校验 AC。
4. **`crates/legion-service/src/game_scheduler/`（新增目录：`mod.rs`, `config.rs`, `state.rs`, `session.rs`）**：
   - `config.rs`：`game_scheduler.toml` 校验、加载与原子保存（复用防重解析点校验）；
   - `session.rs`：`BaselineSnapshot`、`AppliedMask` 与 `game_session.json` 原子落盘/恢复/清理；
   - `state.rs`：纯逻辑可测状态机（抽象 `Clock`、`PowerProvider`、`ActionExecutor`、`PopupSink` Trait，方便全覆盖单元测试）：
     - `0 -> 1` 保存基线 → 弹窗 → 内存清理 → 电源检查切模式/自定义功耗/风扇 → 外设锁（含冲突重试）；
     - 多游戏 `N >= 1` 追踪与前台优先仲裁；
     - `1 -> 0` 延迟恢复倒计时与期间重启自动取消；
     - 电池拦截野兽/自定义、中途拔电降级、中途插电补升档；
     - 用户手动切模式转 `PausedByUser`、退出游戏不覆盖模式但默认恢复未改外设锁、结束后重置回 `Idle`。

#### WP-G1 验收标准
- 单元测试覆盖不少于 10 个核心场景：单游戏进入/恢复、Custom 基线完整恢复（含风扇曲线）、多游戏交错启停（A 启 → B 启 → A 退不恢复 → B 退才恢复）、多游戏前台切换、延迟窗口内重启取消恢复、电池启动拦截野兽、游戏中途拔电/插电、用户手动切模式暂停与退出重置、WMI 自触发回声不误暂停、`game_session.json` 重启恢复；
- `cargo fmt` / `clippy -D warnings` / `cargo test --workspace` 全绿。

---

### WP-G2：多源游戏检测（LLT 风格）与纯 Win32 内存清理

**目标**：补齐 `legion-hal` 底层能力：全路径进程采集、`GameConfigStore` 识别、零唤醒 dGPU 进程读取、纯 Win32 安全内存清理。

#### 必改/新增文件
1. **`crates/legion-hal/src/backends/processes.rs`**：
   - 新增 `ProcessInfo`、`enumerate_matching(...)`（仅对候选进程打开句柄查全路径）与 `foreground_pid()`。
2. **`crates/legion-hal/src/backends/game_store.rs`（新增）**：
   - 枚举 `HKCU\System\GameConfigStore\Children`（通过 `interactive_user::as_user`），解析 `MatchedExeFullPath` / `Flags` / `DisplayName`，过滤系统路径，提供带缓存的查询与 `discover_games()`。
3. **`crates/legion-hal/src/backends/gpu.rs`**：
   - 暴露 `active_processes_without_wake() -> Option<Vec<GpuProcess>>`，严格先检 `PowerDeviceD0` 与 AC，休眠绝不唤醒。
4. **`crates/legion-hal/src/backends/memory.rs`（新增）**：
   - 实现 `clean_memory(mode: MemoryCleanupMode, min_percent: u8, protected_pids: &BTreeSet<u32>) -> io::Result<MemoryCleanupReport>`；
   - 实现标准工作集裁剪（`SetProcessWorkingSetSizeEx`）+ 关键系统/反作弊/游戏进程白名单；
   - 实现可选 `WorkingSetAndStandby`（动态加载 `ntdll!NtSetSystemInformation` + 临时提权 `SeProfileSingleProcessPrivilege`）；
   - Mock 模式下提供确定性模拟清理报告，避免单测干扰宿主机。
5. **`crates/legion-hal/Cargo.toml`**：
   - 仅在需要时补充已离线缓存的 `windows-sys` feature（如 `Win32_System_Memory` / `Win32_Security`，验证离线编译通过）。

#### WP-G2 验收标准
- 单元测试：白名单过滤（系统进程、反作弊进程、当前游戏及其父进程均受保护）、`GameConfigStore` 路径归一化与系统目录过滤、最小内存门槛跳过逻辑；
- 82WM 真机只读测试：验证可列出本机 `GameConfigStore` 游戏清单、独显休眠时 `active_processes_without_wake()` 返回 `None` 且不唤醒独显、内存清理可成功返回真实 `reclaimed_mb`。

---

### WP-G3：右下角自动关闭弹窗提醒（`apps/legion-agent/src/popup.rs`）

**目标**：实现纯 Win32、非抢焦点、DPI 自适应、深浅主题跟随、自动倒计时关闭的右下角弹窗提醒模块。

#### 必改/新增文件
1. **`apps/legion-agent/src/popup.rs`（新增）**：
   - 实现 `PopupNotice { title, headline, detail, accent: PopupAccent, duration_secs: u8 }` 与 `PopupHost`；
   - 独立 `"legion-popup"` 消息线程，创建 `WS_POPUP` + `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED` 窗口；
   - 使用 `SPI_GETWORKAREA` + DPI 缩放定位到主屏右下角；
   - GDI 绘制圆角卡片、左侧状态色条、标题/游戏与模式行/准备动作摘要行、底部 100ms 刷新倒计时细进度条；
   - 自动按 `duration_secs` 隐藏，左/右键点击立即可关且返回 `MA_NOACTIVATE` 不抢焦点；
   - 连续触发时原地刷新内容并重置倒计时，不堆叠窗口；
   - `Drop` 时安全销毁窗口并回收线程与 GDI 字体/画笔资源（零 GDI 句柄泄漏）。
2. **`apps/legion-agent/src/tray.rs`**：
   - 右键菜单增加「游戏调度：暂停 / 恢复」（或启用状态切换）快捷入口，新增 `TrayAction::ToggleGameSchedulerPause`。

#### WP-G3 验收标准
- 单元测试：坐标计算函数（给定不同分辨率/DPI/工作区矩形，验证窗口完全落在工作区右下角内）与时长裁剪（`2..=15` 秒）；
- 真机视觉验收：触发示例弹窗时确认——① 不抢当前窗口焦点；② 2560×1600 高 DPI 下文字清晰无截断；③ 到达配置秒数后自动消失；④ 连续触发两次时原地更新不堆叠；⑤ 关闭 Agent 时无残留进程或卡死。

---

### WP-G4：IPC 协议、Agent 集成与 CLI 工具

**目标**：将 `GameScheduler`、`PopupHost`、`game_scheduler.toml` 完整接入 `LegionAgent` 与 `LegionCLI`。

#### 必改/新增文件
1. **`crates/legion-protocol/src/lib.rs` & `crates/legion-ipc/src/lib.rs`**：
   - 新增 §4.3 规划的 6 个 `Call` 方法与对应 `Outcome` 变体（向后兼容旧版客户端）；
   - 增加协议兼容性单测（验证旧客户端忽略 `Extensions.game_scheduler`、新命令 JSON 往返正确）。
2. **`apps/legion-agent/src/main.rs`**：
   - 启动时通过 `interactive_user::as_user` 加载 `game_scheduler.toml`（损坏时记告警降级默认配置，不阻塞硬件控制）；
   - 启动 `PopupHost`（`--mock` 可选静默或支持 `test_popup`）；
   - 在 `tokio::select!` 中接入 `game_scheduler.run(...)`，订阅 `service.events()` 与 `ManualOverrideEvent`；
   - 在 `Agent::dispatch` 处理 6 个新 IPC 请求及 `TrayAction::ToggleGameSchedulerPause`。
3. **`apps/legion-cli/src/main.rs`**：
   - 新增命令：
     - `legion-cli game-status`
     - `legion-cli game-scheduler on|off|pause|resume`
     - `legion-cli game-discover`
     - `legion-cli game-popup-test`
     - `legion-cli memory-clean [--standby]`

#### WP-G4 验收标准
- 协议向后兼容单元测试通过；
- `--mock` 闭环验收：启动 `LegionAgent --mock`，使用 `LegionCLI --mock game-status` / `game-scheduler on` / `memory-clean` / `game-popup-test` 全部正常返回；模拟游戏进程启动与退出后日志与状态迁移符合预期。

---

### WP-G5：Slint 桌面 UI 与 82WM 真机联调

**目标**：在 `legion-ui` 中提供清晰易用的游戏自动调度配置界面，并完成 82WM 真机全场景实测。

#### 必改/新增文件
1. **`crates/legion-ui/ui/model.slint` & `crates/legion-ui/ui/pages/automation.slint`**：
   - 在「自动化调度」页顶部实现双页签切换：`游戏自动调度` | `通用自动化规则`（**必须**保持侧栏 8 项整洁，不新增侧栏一级页面）；
   - 「游戏自动调度」页签包含：
     1. **实时状态卡片**：总开关、当前状态徽章（空闲/游戏中/等待恢复倒计时/用户已暂停/电池已限档）、活跃游戏列表、上次清理释放内存量、暂停时显示「恢复自动调度」按钮、近期调度日志折叠/简表；
     2. **全局默认策略卡片**：
        - 目标模式选择（野兽 / 自定义 / 均衡 / 保持当前）；若选自定义，支持「从当前自定义页导入功耗与风扇曲线」按钮；
        - 进游戏前动作开关：`右下角弹窗提醒（+ 停留秒数 SpinBox + 预览弹窗按钮）`、`清理后台内存（默认仅安全工作集裁剪 + 进阶可选「同时清理系统 Standby List」开关 + 内存门槛 %）`、`开启 Fn 锁`、`触控板防误触`、`Win 键防误触`；
        - 优化项设置：`退出延迟恢复秒数 (0–120s)`、`电池供电禁止切野兽模式`、`手动切模式后暂停自动调度`、`Windows GameConfigStore 自动识别`、`零唤醒独显进程辅助识别` + 排除黑名单编辑；
     3. **独立游戏配置卡片**：
        - 游戏档案列表 + 「新建」/「从已识别游戏导入（调用 `game_scheduler.discover_games`）」/「删除」；
        - 单游戏编辑器：显示名、匹配方式（进程名 / 完整路径）、目标模式覆写（继承全局 / 野兽 / 自定义 / 均衡 / 保持）、独立功耗与温墙限值、独立散热策略（固件默认 / 风扇全速 / 10 点风扇曲线，可一键复制当前自定义模式参数）、进游戏前动作覆写（继承 / 开启 / 关闭）；
        - 底部「应用配置」与「撤销修改」按钮（复用乐观锁 `config_revision`）。
2. **`crates/legion-ui/ui/pages/dashboard.slint`**：
   - 在首页顶部/状态徽章区，当游戏调度处于 `Active` / `RestorePending` / `PausedByUser` 时展示一枚轻量状态徽章（不恢复任何历史已删组件）。
3. **`crates/legion-ui/src/game_scheduler_editor.rs`（新增）** & **`crates/legion-ui/src/bindings.rs`**：
   - 绑定全部回调、脏状态对比、按需拉取 `game_scheduler.get_config` 与 `discover_games`。

#### WP-G5 验收标准（含 82WM 真机清单）
- 全量静态与单测检查通过：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`；
- **82WM 真机逐项实测（管理员 Agent + 普通用户 UI）**：
  1. **基础全链路**：插电均衡模式下启动已识别游戏 → 右下角弹出非抢焦点提示并在配置秒数后自动关闭 → 内存清理汇报释放量 → 自动切入野兽模式、Fn 锁开启、触控板锁定 → 退出游戏等待延迟倒计时 → 全部恢复至均衡与原外设锁状态；
  2. **独立游戏自定义功耗与散热**：为测试游戏配置独立 Custom 档案（如 PL1 50W / PL2 65W / 自定义 10 点风扇曲线）→ 启动自动切 Custom 并回读验证生效 → 退出后完整恢复原模式与原功耗/风扇曲线；
  3. **多游戏检测**：同时开启游戏 A 与游戏 B → 退出 A 后保持加速不恢复 → 退出 B 后开始延迟倒计时并最终恢复；
  4. **延迟防抖**：退出全部游戏后在倒计时归零前再次启动游戏 → 倒计时取消、不发生模式抖动；
  5. **电源检测**：拔掉电源启动游戏 → 拦截野兽/自定义切换并弹窗提示电池限档，不报硬件写入错误；游戏中途插电 → 自动升档；
  6. **用户优先**：游戏中通过 UI 或 `Fn+Q` 手动切到安静模式 → 调度状态立即变为「已暂停」，不再强行切回野兽 → 退出游戏后维持安静模式不覆盖，但未改动的外设锁自动恢复，且下次启动游戏自动恢复调度。

---

## 6. 给 GPT 的每次交付自检清单

每完成一个 WP（`WP-G1` ~ `WP-G5`），在汇报前必须逐项确认：

1. `cargo fmt --all -- --check` 零差异；
2. `cargo clippy --workspace --all-targets -- -D warnings` 零警告；
3. `cargo test --workspace` 全部通过（若沙盒阻断 Named Pipe 测试，需在普通权限复测并如实汇报）；
4. 未引入离线缓存之外的新 Crate，未新增对休眠独显的 NVAPI 唤醒路径；
5. 若改动了 IPC/结构体字段，已补充向后兼容反序列化单元测试；
6. 若本仓库维护了 `task_plan.md` / `progress.md` / `findings.md`，同步记录本 WP 完成状态与验证结果。
