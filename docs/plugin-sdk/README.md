# Lua 插件 SDK v2

`--plugins DIR` 用于加载本地开发插件。每个事件插件包含同名的 `.toml` 和 `.lua`，文件名、清单 `id` 与 CLI 使用的 ID 相同。SDK v2 继续接收原有的 v1 事件插件。

官方插件、社区插件和开发示例统一维护于 [legion-rust-plugins](https://github.com/wxz0/legion-rust-plugins)。在两个仓库的上级目录克隆插件仓库后，可从 Legion Rust 主仓库运行以下命令。

```powershell
git clone https://github.com/wxz0/legion-rust-plugins.git ../Legion_Rust_plugins
cargo run -p legion-agent -- --mock --plugins ../Legion_Rust_plugins/plugins/examples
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

每个 Lua VM 的内存上限为 1 MiB，单次回调约有十万条 Lua 指令。可用标准库为基础运算、`math`、`table` 和 `string`（移除 `string.dump`），脚本没有文件、网络、进程或动态模块能力。错误或超限会自动停用该脚本。修复脚本后使用 `plugin ID enable` 重新加载。

## 声明式 UI 扩展点（Phase 2）

插件可在清单中声明 `host_version = 2` 与 `ui_slots`（可与 `events` 并存，也可作为纯界面插件省略 `events`），通过返回模块表导出 `render_ui(state)` 和 `on_ui_action(control_id, value, state, view_id)`：

- 支持的槽位（`ui_slots`）：`sidebar`（动态侧边栏独立页面）、`dashboard`（性能总览）、`performance`（自定义模式）、`gpu`（显卡与显示）、`battery`（电池与电源）、`keyboard`（键盘与外设）。
- 支持的控件（`kind`）：`toggle`、`select`、`slider`、`button`、`text`、`badge`（`tone` 支持 `neutral`/`accent`/`positive`/`warning`）。
- 图标白名单（`icon`）：`extension`、`spark`、`sliders`、`bolt`、`gauge`、`battery`、`keyboard`、`display`、`shield`、`game`。
- 安全边界：`render_ui` 禁止调用硬件写入函数且不得挂载未在清单声明的槽位；`on_ui_action` 走与事件回调一致的权限、指令预算与硬件安全校验，异常时自动停用插件并从侧边栏/页面即时移除入口（若当前正浏览该插件页则自动回退到首页）。
- 完整标准包示例见独立插件仓库的 [plugins/examples/quick-controls/](https://github.com/wxz0/legion-rust-plugins/tree/main/plugins/examples/quick-controls)（含 `manifest.toml` 与 `plugin.lua`，可直接在「插件与扩展 → 本地插件」中点击「导入本地插件」加载）。

## 游戏库扫描插件

扫描包使用 `manifest.toml` 和入口 `plugin.lua`，入口返回 `function(source)`。清单声明 `host_version = 2`、`kind = "game_discovery"`、`permissions = ["game_discovery_read"]`、`sources`、`version` 和 `trust_tier`。官方源码位于独立插件仓库的 [plugins/official/game-library-scanner](https://github.com/wxz0/legion-rust-plugins/tree/main/plugins/official/game-library-scanner)。

| 宿主 API | 行为 |
| --- | --- |
| `legion.roots()` | 返回当前来源的已获准根目录。Steam 来源只为固有根目录查询 Valve 的注册表键。 |
| `legion.approve_root(path)` | 对已授权的根目录返回 true。发现新路径时，于扫描结果中呈报待确认路径。 |
| `legion.read_text(path)` | 读取获准范围内符合来源白名单的文本清单。 |
| `legion.list_files(path)` | 枚举获准目录的一层文件和子目录。 |
| `legion.candidate(path, title, platform_id)` | 验证本地 EXE 并提交候选。 |
| `legion.include("lib/name.lua")` | 执行已验签包内的 Lua 文本模块。 |

库访问由 Agent 的同步普通用户线程执行。每个来源使用独立 Lua VM 和扫描预算，授权更改会使进行中的扫描作废。启动、注册或重新加载插件时不调用扫描回调。

```powershell
LegionCLI plugin-validate ../Legion_Rust_plugins/plugins/official/game-library-scanner
LegionCLI plugin-install-local game-library-scanner 1.0.0
LegionCLI plugin-discovery-settings game-library-scanner
LegionCLI plugin-discovery-replace game-library-scanner approved-settings.json
LegionCLI game-discover-report
```

`plugin-install-local` 从用户的 `plugins/installed/<id>/<version>/` 读取包，验证 `package.sig` 及所有登记文件的哈希。首次注册保持停用。修改授权时使用刚读取的 `revision`，并在启用时确认 `game_discovery_read`。新增库路径必须写入对应来源的 `approved_roots` 后才可读取。

在主仓库运行官方扫描器的兼容性回归时，需要指定独立插件仓库中的源码目录：

```powershell
$env:LEGION_SCANNER_FIXTURE_DIR = (Resolve-Path ../Legion_Rust_plugins/plugins/official/game-library-scanner).Path
cargo test --locked -p legion-plugin discovery::tests -- --include-ignored
```
