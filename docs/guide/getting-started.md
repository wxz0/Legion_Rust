# 快速上手与宿主设置

本文介绍如何在模拟环境或联想拯救者真机上运行 Legion Rust，以及系统托盘、联想官方冲突组件和登录自启的配置方式。

## 1. 模拟设备运行（推荐开发与试用）

模拟设备状态保存在 Agent 进程内存中，不会访问或写入任何真实硬件。在两个 Windows 终端分别运行：

```powershell
# 终端 1：启动模拟 Agent
cargo run -p legion-agent -- --mock
# 可选：指定模拟供电状态 ac | battery | unknown
cargo run -p legion-agent -- --mock --mock-power ac
```

```powershell
# 终端 2：通过桌面端或 CLI 连接
cargo run -p legion-desktop -- --mock
cargo run -p legion-cli -- --mock status
cargo run -p legion-cli -- --mock set-mode quiet
cargo run -p legion-cli -- --mock battery-conservation on
```

## 2. 真机探测与控制

1. **只读探测**（无需启动常驻 Agent，不修改硬件）：
   ```powershell
   cargo run -p legion-agent -- --probe
   ```
   输出机型、BIOS 版本、驱动健康状态（WMI / `EnergyDrv`）和检测到的联想冲突服务。
2. **真机运行**：
   - 在同一 Windows 登录会话内，以**管理员权限**启动 `LegionAgent.exe`（开发构建可使用 `cargo run -p legion-agent`，或附加 `--background` 静默后台运行）。
   - 以**普通用户权限**启动 `LegionUI.exe`（或 `cargo run -p legion-desktop`）和 `LegionCLI.exe`。
   - 真机硬件写入受运行时能力、交流供电条件、固件范围/步长及联想控制冲突状态约束。

### 启动参数速查

- **`LegionAgent`**
  ```text
  LegionAgent [--mock | --background] [--automation FILE] [--plugins DIR]
              [--mock-game-dir DIR] [--mock-power ac|battery|unknown]
              [--quirks FILE]
  LegionAgent --probe [--quirks FILE]
  LegionAgent --validate-quirks FILE
  ```
- **`LegionUI`**
  ```text
  LegionUI [--mock | --settings]
  ```
  `--settings` 直接打开「设置与诊断」页，不会启动仪表盘的独显遥测。

## 3. 硬件控制行为要点

- **独显按需采样**：仅「性能总览」和「显卡与显示」按需请求首张 NVIDIA 独显数据；休眠或电源状态未知时不加载 NVAPI。切出页面、最小化或关闭窗口会释放订阅；「电池与电源」页与插件页不请求独显数据。
- **自定义模式与功耗预设**：自定义功耗写入要求处于自定义模式且连接交流电源，每次写入都会重读固件范围与步长；命名预设按机型与 BIOS 版本管理，应用时按安全顺序调整 PL1 / PL2。
- **显卡与显示**：显示控制优先选择真实内屏并校验刷新率；HDR 切换会回读并确认刷新率未漂移。切换独显直连与混合模式后需手动重启 Windows；`gpu-restart` 仅在混合模式生效、独显已上电且未接外接显示器时放行。
- **电池与电源**：EnergyDrv 报告充电模式时提供互斥的养护与快充开关；支持 Windows 电池类驱动读数时显示健康度、满充/设计容量、循环次数和充放电功率。
- **键盘与外设**：仅展示本机探测到的背光类型（例如 82WM 白光背光通过 EnergyDrv 控制关闭/低/高并回读，不显示 RGB 控件；四区 RGB 静态色与 Spectrum 亮度保留 HID 实现）。Logo 灯、Fn 锁、Win 键锁、触控板锁按能力展示；外设锁不要求交流供电，但受冲突检查约束。

## 4. 系统托盘、联想组件与登录自启

### 托盘交互
- `LegionAgent.exe` 启动后常驻通知区域。关闭 `LegionUI.exe` 仅退出界面进程，Agent 保持运行。
- 点击托盘图标或选择「打开 Legion Rust」会拉起或聚焦「性能总览」（以普通权限启动界面）。右键菜单支持切换性能档位和退出 Agent。

### 联想冲突组件管理
- 在「设置与诊断 → 联想冲突组件」中，可临时暂停正在运行的 Vantage、Legion Zone、Legion Space 白名单服务（包括 `ImControllerService` 和 `LenovoLightingService`），不修改服务启动类型、不强杀进程。
- 恢复仅作用于本应用在本次 Windows 启动周期内暂停的服务；用户手动停止的服务不会被恢复。
- `LenovoFnAndFunctionKeys` 仅做状态展示；它运行时 `Fn+R` 交由原厂处理，Legion Rust 只回读。

### 联想开机自启
- 在「设置与诊断 → 联想开机自启」中，点击「禁用自启」会禁用已识别的注册表 `Run` 项、启动文件夹快捷方式和计划任务（如 `\Lenovo\LenovoNowTask`），还会禁用并停止路径匹配的 `LZService`、`LenovoVantageService` 和 `ImControllerService`。Lenovo Hotkeys 不受影响。
- 点击「恢复自启」会还原 Legion Rust 记录的原始启动设置。服务恢复原来的启动类型，不会立即启动。
- 该操作跨重启生效；「恢复联想自启」仅还原本应用修改过且未被替换的项目，不会立即启动它们。

### 管理员自启与安装路径安全校验
- 「后台 Agent 管理员自启」管理计划任务 `\LegionRust\LegionAgent`，与「登录时打开控制界面」相互独立。
- 为防止以最高权限运行可被普通用户替换的开发构建，仅当 `LegionAgent.exe` 安装在 `%ProgramFiles%\LegionRust\` 且目录 ACL 权限检查通过时才允许启用自启；开发目录运行会提示原因并禁用按钮。
- 如需手工安装验证：在管理员 PowerShell 中创建 `%ProgramFiles%\LegionRust`（保留默认系统目录权限），从同一构建复制 `LegionAgent.exe` 与 `LegionUI.exe`，先退出开发版 Agent，再以管理员身份启动安装版 Agent，最后普通权限打开安装版 `LegionUI.exe --settings` 启用自启。
