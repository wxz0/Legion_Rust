# LegionCLI 命令参考

`LegionCLI.exe` 通过本机命名管道连接正在运行的 `LegionAgent.exe`，所有输出均为结构化 JSON。

在开发环境中可用 `cargo run -p legion-cli -- ...` 替代 `LegionCLI`。加上 `--mock` 前缀即可连接模拟 Agent：

```powershell
LegionCLI [--mock] <子命令> [参数...]
```

## 1. 状态、诊断与生命周期

| 命令 | 说明 |
| --- | --- |
| `status` | 输出完整设备快照（含 `advanced` 固件可读能力、功耗范围与可用刷新率） |
| `watch` | 订阅状态变更并持续流式输出快照 JSON |
| `diagnose` | 导出脱敏诊断报告 JSON（机型、BIOS、驱动健康、能力、Quirks、冲突状态） |
| `shutdown` | 请求当前会话的 Agent 安全退出 |

## 2. 性能、功耗与散热

| 命令 | 说明 |
| --- | --- |
| `set-mode <quiet\|balanced\|performance\|custom>` | 切换性能模式 |
| `custom-mode` | 激活自定义模式 |
| `power-limit <字段> <数值>` | 设置自定义功耗/温度上限；字段支持：`pl1`、`pl2`、`peak`、`cross`、`cpu-temp`、`tgp`、`gpu-boost`、`gpu-temp`、`gpu-tpp`、`gpu-to-cpu` |
| `fan-full-speed <on\|off>` | 开关风扇全速 |
| `fan-table <reset \| 10个逗号分隔档位>` | 重置或写入 10 点风扇表（经过单调与范围校验） |

## 3. 显卡、显示与悬浮监控（OSD）

| 命令 | 说明 |
| --- | --- |
| `graphics-mode <hybrid\|hybrid-igpu\|hybrid-auto\|discrete>` | 切换显卡工作模式（直连/混合切换需重启 Windows） |
| `gpu-restart` | 在混合模式满足安全前提时重启独显驱动 |
| `refresh-rate <HZ>` | 切换主内屏刷新率（自动校验候选列表） |
| `screen-brightness <PERCENT>` | 设置活动内屏亮度百分比（匹配系统支持档位） |
| `hdr <on\|off>` | 开关 HDR（回读并确认刷新率维持原值） |
| `overdrive <on\|off>` | 开关屏幕 Overdrive（OD） |
| `overlay status` | 查询悬浮性能监控（OSD）状态 |
| `overlay show \| hide` | 显示或隐藏悬浮性能监控 |
| `overlay mode <always\|game>` | 设置 OSD 显示时机（常驻 / 仅游戏内） |
| `overlay layout <horizontal\|vertical>` | 设置 OSD 布局方向（横排 / 竖排） |

## 4. 电池、电源与外设

| 命令 | 说明 |
| --- | --- |
| `battery-conservation <on\|off>` | 开关电池养护模式 |
| `night-charge <on\|off>` | 开关夜间充电模式 |
| `always-on-usb <off\|sleep\|always>` | 设置关机 USB 供电策略 |
| `instant-boot <off\|ac\|usb-pd\|both>` | 设置通电即开机策略 |
| `flip-to-start <on\|off>` | 开关翻盖开机 |
| `keyboard-brightness <LEVEL>` | 设置键盘背光亮度档位（如 82WM 白光：`0` 关、`1` 低、`2` 高） |
| `keyboard-color <RRGGBB>` | 设置支持设备（如四区 RGB）的静态颜色（如 `80c8ff`） |
| `logo-light <on\|off>` | 开关 A 面 Logo 灯 |
| `fn-lock <on\|off>` | 开关 Fn 锁 |
| `win-lock <on\|off>` | 开关 Win 键锁 |
| `touchpad-lock <on\|off>` | 开关触控板锁 |

## 5. 自动化、游戏自动调度与内存清理

| 命令 | 说明 |
| --- | --- |
| `automation-replace <JSON_FILE>` | 用指定 JSON 文件（最大 64 KiB）原子替换通用自动化规则 |
| `game-status` | 查询游戏自动调度当前会话、恢复倒计时与近期日志 |
| `game-scheduler <on\|off\|pause\|resume>` | 开关或显式暂停/恢复游戏自动调度 |
| `game-discover` | 运行游戏发现并返回候选游戏列表 |
| `game-discover-report` | 返回包含来源、待审批目录与合并结果的扩展发现报告 |
| `game-popup-test` | 使用已保存配置触发一次弹窗预览（Mock 模式仅写日志） |
| `memory-clean [--standby]` | 裁剪工作集；加 `--standby` 显式请求清理 Standby 列表（真机需检测到运行中游戏并受冷却限制） |

## 6. 插件管理

| 命令 | 说明 |
| --- | --- |
| `plugins-reload` | 热重载本地事件/UI 插件目录 |
| `plugin <ID> <enable\|disable>` | 热启用或停用指定插件 |
| `plugin-validate <DIR> [--json]` | 本地离线校验插件清单、Lua 源码与沙箱约束（无需运行 Agent） |
| `plugin-install-local <ID> <VERSION>` | 从用户目录验签并安装本地游戏发现插件包 |
| `plugin-discovery-settings <ID>` | 读取指定游戏发现插件的来源与已授权目录设置 |
| `plugin-discovery-replace <ID> <JSON_FILE>` | 按 `revision` 原子更新游戏发现插件的授权设置（最大 32 KiB） |

## 7. 宿主服务与自启管理

| 命令 | 说明 |
| --- | --- |
| `host-settings` | 只读刷新冲突组件、自启与托盘宿主状态 |
| `conflict-suite <vantage\|zone\|space> stop` | 临时暂停对应联想官方套件的白名单服务 |
| `lenovo-startup <pause\|resume>` | 暂停或恢复联想经典启动项与已知登录计划任务 |
| `agent-autostart <on\|off>` | 启用或关闭 `\LegionRust\LegionAgent` 管理员自启任务 |

## 8. 常用模拟验证示例

```powershell
cargo run -p legion-cli -- --mock custom-mode
cargo run -p legion-cli -- --mock power-limit pl1 50
cargo run -p legion-cli -- --mock refresh-rate 165
cargo run -p legion-cli -- --mock graphics-mode hybrid-igpu
cargo run -p legion-cli -- --mock keyboard-color 80c8ff
cargo run -p legion-cli -- --mock keyboard-brightness 2
cargo run -p legion-cli -- --mock logo-light on
cargo run -p legion-cli -- --mock fn-lock on
cargo run -p legion-cli -- --mock hdr on
cargo run -p legion-cli -- --mock overdrive on
```
