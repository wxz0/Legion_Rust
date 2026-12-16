# Legion Rust UI 界面与主题设计方案

> 版本：v1.0  
> 适用模块：`legion-ui`（Slint，MVVM 风格）  
> 核心目标：轻量化、动态能力裁剪、支持可折叠侧边栏及白天/夜间双主题无缝切换。

## 1. UI 设计原则与技术约束

- **动态能力裁剪（Capability-Driven UI）**：界面严格依据 `LegionAgent` 下发的能力表渲染。当前机型不支持的功能（如台式机或无 RGB 键盘机型）直接隐藏对应卡片或侧栏入口，避免出现大量置灰的无效控件。
- **渲染后端控制**：优先使用 Slint 的 **FemtoVG** 或 **Software** 渲染器，将 UI 进程内存控制在 `≤ 60 MB`，并避免打开界面时意外唤醒独立显卡。
- **按需刷新与节流**：首页传感器数据与实时表格默认按 `1 Hz`（每秒 1 次）刷新，支持手动暂停或导出 CSV；当窗口最小化或关闭 `LegionUI.exe` 时，立即通知后台停止高频传感器推送。

## 2. 整体布局与可折叠侧边栏

采用经典的“左侧可折叠导航栏 + 右侧主内容区”双栏布局：

- **展开态**：宽度约 `200px`，显示图标 + 页面名称；底部固定主题快捷切换按钮与“设置与诊断”入口。
- **收起态**：宽度约 `56px`，仅保留居中图标，鼠标悬停（Hover）时显示 Tooltip 提示页面名称。
- **导航分组**：上方为高频硬件控制与自动化“主功能区”，底部通过分割线隔开，固定放置“主题切换”与“设置与诊断”。

## 3. 页面详细规划（8 大核心页面）

| 导航分组 | 页面名称 | 对应文件 | 核心内容与控件规划 |
|---|---|---|---|
| **主功能区** | **1. 性能总览（首页）** | `dashboard.slint` | CPU/GPU 温度、利用率、当前频率、风扇转速状态卡片；安静 / 均衡 / 野兽 / 自定义四模式一键切换；实时数据监控表格（支持切换折线图/表格、暂停刷新、导出 CSV）；顶部展示电池养护、独显模式等只读状态徽章。 |
| | **2. 自定义模式** | `performance.slint` | 合并功耗与散热调校：CPU PL1/PL2、GPU TGP、温度墙滑块（上下限由 BIOS V2 动态下发）；可拖拽 10 点风扇曲线编辑器；支持保存与切换多套自定义预设。 |
| | **3. 显卡与显示** | `gpu.slint` | 显卡工作模式切换（混合 / 纯独显 / 纯核显，需重启时弹出明确提示）；独显活跃状态与占用进程列表（支持一键重启显卡驱动释放占用）；屏幕刷新率、HDR、OD（屏幕超频）开关。 |
| | **4. 电池与电源** | `battery.slint` | 电池健康度、循环次数、当前充放电功率；电池养护模式、快充模式、关机 USB 供电、翻盖开机开关（对应 `EnergyDrv` IOCTL 接口）。 |
| | **5. 键盘与外设** | `keyboard.slint` | 根据 USB HID 探测结果动态渲染白光 / 4 区 RGB / Spectrum 单键 RGB 灯效面板；Fn 锁、Win 键锁、触控板锁。 |
| | **6. 自动化调度** | `automation.slint` | 规则列表（启用开关 + 优先级排序）；规则编辑器：选择触发器（游戏启动、插拔电源、休眠唤醒、温度阈值）→ 编排动作链（切模式、改刷新率、调亮度）。 |
| | **7. 插件与扩展** | `plugins.slint` | 已加载 Lua 脚本列表（启用/停用、热重载、权限清单展示、独立运行日志面板）；当前生效的 TOML Quirks 补丁只读视图。 |
| **底部固定** | **8. 设置与诊断** | `settings.slint` | 原版软件冲突管理（一键禁用/恢复 Vantage、Legion Zone 后台服务）；驱动健康检查（`EnergyDrv` 与 WMI 状态）；开机自启（任务计划程序）；主题三态切换与语言设置；一键导出脱敏诊断报告。 |

## 4. 主题系统（白天 / 夜间 / 跟随系统）

### 4.1 切换入口与持久化
- **三态策略**：支持 `跟随系统`（默认）、`白天模式`、`夜间模式`，用户偏好持久化在 `legion-app/src/config.rs`。
- **快捷入口**：在侧边栏底部放置日/夜切换按钮（展开显示文字，收起仅显示太阳/月亮图标），点击瞬时切换。
- **系统跟随**：选择 `跟随系统` 时，Rust 端监听 Windows 注册表 `AppsUseLightTheme` 键值变化并实时同步到 Slint。

### 4.2 设计令牌（Design Tokens）色板

中性色随明暗主题切换；拯救者特有的**性能模式语义色**保持识别度一致，仅针对明暗底色微调明度与饱和度：

| 令牌名称 | 白天模式（Light） | 夜间模式（Dark） | 用途 |
|---|---|---|---|
| `bg-window` | `#F3F4F6` | `#121418` | 窗口主背景 |
| `bg-sidebar` | `#EAECEF` | `#181B21` | 可折叠侧边栏背景 |
| `bg-card` | `#FFFFFF` | `#1E222A` | 监控卡片、表格容器 |
| `border` | `#E2E5EA` | `#2C323D` | 分割线与卡片描边 |
| `text-primary` | `#111827` | `#F3F4F6` | 主标题、核心数值 |
| `text-muted` | `#6B7280` | `#9CA3AF` | 单位、次级说明 |
| `mode-quiet` | `#0284C7` | `#38BDF8` | 安静模式（蓝） |
| `mode-balanced` | `#4B5563` | `#E5E7EB` | 均衡模式（灰/白） |
| `mode-performance` | `#DC2626` | `#F87171` | 野兽模式（红） |
| `mode-custom` | `#7C3AED` | `#A78BFA` | 自定义模式（紫） |

### 4.3 Slint 响应式令牌定义

在 `legion-ui/ui/theme/tokens.slint` 中通过全局单态管理，所有页面与组件仅绑定令牌，实现零重载瞬时换肤：

```slint
export global Theme {
    in-out property <bool> is-dark: true;

    out property <color> bg-window:        is-dark ? #121418 : #F3F4F6;
    out property <color> bg-sidebar:       is-dark ? #181B21 : #EAECEF;
    out property <color> bg-card:          is-dark ? #1E222A : #FFFFFF;
    out property <color> border:           is-dark ? #2C323D : #E2E5EA;
    out property <color> text-primary:     is-dark ? #F3F4F6 : #111827;
    out property <color> text-muted:       is-dark ? #9CA3AF : #6B7280;

    out property <color> mode-quiet:       is-dark ? #38BDF8 : #0284C7;
    out property <color> mode-balanced:    is-dark ? #E5E7EB : #4B5563;
    out property <color> mode-performance: is-dark ? #F87171 : #DC2626;
    out property <color> mode-custom:      is-dark ? #A78BFA : #7C3AED;
}
```

### 4.4 Windows 原生标题栏同步
在 `legion-ui/src/window.rs` 中，当主题状态变化时同步调用 Win32 API `DwmSetWindowAttribute`，传入 `DWMWA_USE_IMMERSIVE_DARK_MODE`（属性值为 `20`），确保系统原生标题栏与窗口边框同步切换日/夜样式，消除视觉割裂感。

## 5. `legion-ui` 目录结构映射

```text
legion-ui/
├── ui/
│   ├── app.slint               # 主窗口框架 + 可折叠侧边栏 + 页面路由
│   ├── theme/
│   │   └── tokens.slint        # 日/夜色彩、字号、圆角与间距令牌
│   ├── components/
│   │   ├── sidebar.slint       # 可展开/收起侧边栏组件
│   │   ├── stat_card.slint     # CPU/GPU 监控状态卡片
│   │   ├── mode_selector.slint # 四性能模式切换器
│   │   ├── live_table.slint    # 实时数据监控表格
│   │   └── fan_curve.slint     # 10 点风扇曲线编辑器
│   └── pages/
│       ├── dashboard.slint
│       ├── performance.slint
│       ├── gpu.slint
│       ├── battery.slint
│       ├── keyboard.slint
│       ├── automation.slint
│       ├── plugins.slint
│       └── settings.slint
└── src/
    ├── bindings.rs             # ViewModel 与 Slint 属性/回调绑定
    └── window.rs               # 窗口生命周期与 DWM 标题栏暗黑模式同步
```