# Lua 插件 SDK v1

Agent 只从 `--plugins DIR` 指定的目录加载插件。每个插件包含同名的 `.toml` 和 `.lua`，文件名、清单 `id` 与 CLI 使用的 ID 相同。复制示例后即可调试。

```powershell
cargo run -p legion-agent -- --mock --plugins plugins/examples
cargo run -p legion-cli -- --mock status
cargo run -p legion-cli -- --mock plugin battery-quiet disable
cargo run -p legion-cli -- --mock plugin battery-quiet enable
cargo run -p legion-cli -- --mock plugins-reload
```

示例在设备切换到电池供电时请求安静模式。模拟 Agent 可以验证加载、启用和停用，实际电源事件来自 Windows 真机 Agent。

## 清单与回调

清单包括 `id`、`host_version = 1`、`enabled`、`events` 和 `permissions`。插件脚本返回一个 `function(event, state)`。Agent 仅向订阅了该事件的已启用插件调用回调。

| 事件 | 触发时机 |
| --- | --- |
| `startup` | Agent 启动 |
| `on_ac`、`on_battery` | 交流电源连接或断开 |
| `suspend`、`resume` | Windows 进入休眠或恢复 |
| `thermal_mode_changed` | Agent 检测到外部性能模式变化 |
| `display_changed` | Windows 通知显示配置变化 |
| `temperature` | 已启用温度采样，约每两秒提供一帧 |
| `game_started`、`game_stopped` | 自动化配置中指定的进程启动或退出 |

| 权限 | 提供的数据或函数 |
| --- | --- |
| `read_state` | `state.performance_mode`、`state.battery_conservation`、`state.gpu_temperature`、`state.battery_percent`。无有效读数时为 `nil`。 |
| `set_performance` | `legion.set_performance("quiet")`。也可传 `balanced` 或 `performance`，以设备报告的能力为准。 |
| `set_conservation` | `legion.set_conservation(true)`，布尔值指定电池养护开关。 |

回调最多提出四个动作。Agent 在回调成功后按优先级处理这些动作，手动操作和内置规则拥有更高优先级。动作仍需通过硬件能力与安全校验。插件停用、超限或租约到期时，如果设置仍等于该插件最后写入的值，Agent 会尝试恢复先前状态。

每个 Lua VM 的内存上限为 1 MiB，单次回调约有十万条 Lua 指令。可用标准库为基础运算、`math` 和 `table`，脚本没有文件、网络、进程或动态模块能力。错误或超限会自动停用该脚本。修复脚本后使用 `plugin ID enable` 重新加载。
