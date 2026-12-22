# 诊断与故障排查

## 1. 导出脱敏诊断信息

在反馈机型兼容问题或提交 BIOS 兼容规则时，请附带脱敏诊断 JSON：

- **Agent 正在运行时**：
  - 桌面端：打开「设置与诊断」点击导出诊断；
  - 命令行：
    ```powershell
    LegionCLI diagnose > diagnose.json
    # 模拟模式：
    LegionCLI --mock diagnose
    ```
- **Agent 未启动时（离线只读探测）**：
  ```powershell
  LegionAgent --probe
  # 测试自定义 Quirks 文件命中情况：
  LegionAgent --probe --quirks path\to\quirks.toml
  ```

诊断内容包含：机器型号、结构化 BIOS 版本、WMI / `EnergyDrv` 驱动健康状态、探测到的硬件能力掩码、命中的 BIOS Quirks 规则与联想控制冲突状态。

> 提示：根 `.gitignore` 已忽略 `diagnose*.json`，可放心在仓库目录临时导出分析，不会误提交。

## 2. 常见问题排查

### 连接 Agent 失败 / 命名管道访问被拒绝（Win32 Error 5）
- **同一会话只能运行一个真机 Agent**：若后台已运行旧版或安装版 `LegionAgent.exe`，再次启动新实例会占用失败。请先从系统托盘右键退出旧 Agent（或执行 `LegionCLI shutdown`），再启动新实例。
- **权限与会话匹配**：`LegionAgent.exe` 需在当前 Windows 登录会话中以管理员身份运行，`LegionUI.exe` 与 `LegionCLI.exe` 以同一登录用户的普通权限连接。

### 硬件写入被拒绝或功能灰色不可用
Legion Rust 的所有写入路径均按以下顺序校验，任一项不满足都会安全拦截：
1. **驱动与固件能力**：检查 `LegionAgent --probe` 中的 WMI / `EnergyDrv` 是否健康，以及固件是否报告该能力。
2. **联想官方服务冲突**：Lenovo Vantage、Legion Zone、Legion Space 同时运行会抢占硬件控制权。可在「设置与诊断 → 联想冲突组件」临时暂停白名单服务。
3. **供电与模式前提**：自定义功耗墙（PL1 / PL2 / TGP）要求已处于自定义模式且接通交流电源；关机 USB / 翻盖开机 / 夜间充电等电源写入同样要求接通 AC 且无冲突服务。
4. **固件范围与步长**：每次功耗写入都会实时重读固件支持的上下限与步长，超界或非步长整数倍的值会被拒绝。
5. **BIOS Quirks 屏蔽**：若机型与 BIOS 版本命中了 `disable_features` 规则，对应功能会自动禁用，详见 [BIOS 兼容规则](../hardware/quirks.md)。

### 管理员自启按钮被禁用
- `\LegionRust\LegionAgent` 计划任务要求 `LegionAgent.exe` 位于通过安装向导写入 `HKLM\SOFTWARE\LegionRust\Installation` 的安全安装目录（默认为 `%ProgramFiles%\LegionRust\`，或首次安装时在固定本地磁盘上选择并通过 ACL、所有者与重解析点校验的独立安全目录，例如 `D:\LegionRust`），以防止普通用户替换提权可执行文件。开发目录（如 `target/`）下运行会主动禁用该开关，属于安全保护设计。

### `LegionUI` 无法同时打开两个窗口
- `LegionUI.exe` 使用命名互斥锁 `Local\LegionRust.UI` 保持单实例；再次启动时若已有界面运行，请先检查最小化/后台窗口或通过托盘图标唤起。

### 独显在电池页或后台被意外唤醒？
- 正常情况下，仅停留在「性能总览」或「显卡与显示」页时才按需采样 NVIDIA 独显；切换页面、最小化或关闭窗口会自动释放独显订阅，电池页与插件页不触发 NVAPI 查询。如观察到异常，请附带 `diagnose` 输出及当前所在页面反馈。
