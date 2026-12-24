# Lua 插件 SDK v3

Legion Rust 的插件体系基于**业务无关的能力宿主（Capability-Driven Host）**：主程序不内置具体游戏平台规则或特定插件 ID，插件通过 `manifest.toml` 声明自身需要的权限、事件、UI 扩展槽位与游戏发现 Provider，由宿主按最小权限原则注入受控沙箱 API。

官方插件、社区插件和开发示例统一维护于 [legion-rust-plugins](https://github.com/wxz0/legion-rust-plugins)。在两个仓库的上级目录克隆插件仓库后，可从 Legion Rust 主仓库运行以下命令：

```powershell
git clone https://github.com/wxz0/legion-rust-plugins.git ../Legion_Rust_plugins
cargo run -p legion-agent -- --mock --plugins ../Legion_Rust_plugins/plugins/examples
cargo run -p legion-cli -- --mock status
cargo run -p legion-cli -- --mock plugin battery-quiet disable
cargo run -p legion-cli -- --mock plugin battery-quiet enable
cargo run -p legion-cli -- --mock plugins-reload
```

> 本地开发目录包（含 `manifest.toml` 与 `plugin.lua`）也可以在桌面端「插件与扩展 → 本地插件」中开启「允许本地未签名插件」后点击「导入本地插件」直接加载测试。

## 统一插件包清单（`host_version = 3`）

所有打包插件（事件插件、纯 UI 插件、游戏发现插件、混合能力插件）使用统一的 `manifest.toml`：

```toml
id = "my-plugin"
name = "我的扩展"
version = "1.0.0"
host_version = 3
kind = "plugin" # 可选："plugin"（默认）、"event"、"game_discovery"
trust_tier = "development" # 签名发布包为 "official" 或 "community"
entry = "plugin.lua"

events = ["startup", "on_battery"]
ui_slots = ["sidebar", "automation", "game_scheduler.discovery"]
permissions = ["read_state", "set_performance", "game_discovery_read"]

[[providers]]
id = "gog"
label = "GOG Galaxy"
default_enabled = true
file_extensions = ["json", "xml"]
well_known_roots = ["%ProgramData%\\GOG.com\\Galaxy"]
registry_enum_hints = [
  { hive = "HKLM", path = "SOFTWARE\\WOW6432Node\\GOG.com\\Games", values = ["path", "exe", "gameName"], wow64 = "view32" }
]
```

规则说明：
- 至少声明 `events`、`ui_slots` 或 `[[providers]]` 中的一项；可自由组合。
- 若声明 `[[providers]]`，必须在 `permissions` 中包含 `"game_discovery_read"`。
- 启用插件或插件升级新增权限、`registry_hints`、`well_known_roots`、`ui_slots` 或新的 `provider.id` 时，宿主会自动停用并要求用户重新确认授权。

## 入口模块约定

入口 `plugin.lua` 推荐返回一个模块表，按需导出回调：

```lua
return {
    on_event = function(event, state) ... end,
    render_ui = function(state) ... end,
    on_ui_action = function(control_id, value, state, view_id) ... end,
    discover = function(provider_id) ... end,
}
```

（纯事件开发脚本也可直接返回 `function(event, state)`，纯发现脚本也可直接返回 `function(provider_id)`。）

每个 Lua VM 的内存上限为 1 MiB，单次回调受严格 Lua 指令预算限制。标准库仅开放基础运算、`math`、`table`、`string`（已移除 `string.dump`），禁止直接文件、网络、进程或动态库访问。支持通过 `legion.include("lib/helper.lua")` 加载同包内的已验签/已审批纯文本模块。

## 事件与设备控制权限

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
| `set_performance` | `legion.set_performance("quiet" \| "balanced" \| "performance")`，受硬件能力与仲裁安全校验约束。 |
| `set_conservation` | `legion.set_conservation(true \| false)`，切换电池养护开关。 |
| `game_discovery_read` | 受限只读游戏发现能力（见下方章节）。 |

单次事件或 UI 动作回调最多提出 4 个控制动作，手动操作与内置规则拥有更高优先级。错误或超限会自动停用该脚本并实时从 UI 移除。

## 声明式 UI 扩展点

任何插件都可在 `ui_slots` 中声明以下槽位，通过 `render_ui(state)` 返回单张或数组卡片，通过 `on_ui_action(control_id, value, state, view_id)` 处理交互：

- **支持的槽位（`ui_slots`）**：
  - `sidebar`：动态侧边栏独立页面
  - `dashboard`：性能总览
  - `performance`：自定义模式
  - `gpu`：显卡与显示
  - `battery`：电池与电源
  - `keyboard`：键盘与外设
  - `automation`：自动化调度
  - `game_scheduler.discovery`：自动化调度 → 游戏自动调度（游戏清单区域）
- **支持的控件（`kind`）**：
  - `toggle`：`{ kind = "toggle", id, label, value = bool, description?, enabled? }` → 动作 `value` 为布尔值
  - `select`：`{ kind = "select", id, label, value = string, options = { { value, label }, ... }, description?, enabled? }` → 动作 `value` 为选中字符串
  - `slider`：`{ kind = "slider", id, label, value = int, min, max, step?, unit?, description?, enabled? }` → 动作 `value` 为整数
  - `button`：`{ kind = "button", id, label, danger?, confirm?, description?, enabled? }` → 若提供 `confirm` 文本，UI 自动展示内联二次确认后触发 `on_ui_action`
  - `input`：`{ kind = "input", id, label, value = string, placeholder?, max_len?, description?, enabled? }` → 点击「应用」后以字符串形式回传 `on_ui_action`
  - `progress`：`{ kind = "progress", id, label, value = 0..100, detail?, tone?, description? }` → 只读进度条
  - `directory_list`：`{ kind = "directory_list", id, label, items = { { path, enabled }, ... }, description?, enabled? }` → 点击「添加目录」由宿主调起原生目录选择器，回传 `{ op = "add", path }`、`{ op = "toggle", path, enabled }`、`{ op = "remove", path }`；若插件拥有 `game_discovery_read`，用户亲选目录会自动获得只读扫描授权
  - `text`：`{ kind = "text", id, label, text = string }`
  - `badge`：`{ kind = "badge", id, label, tone? }`（`tone` 支持 `neutral` / `accent` / `positive` / `warning`）
- **图标白名单（`icon`）**：`extension`、`spark`、`sliders`、`bolt`、`gauge`、`battery`、`keyboard`、`display`、`shield`、`game`。
- **安全边界**：`render_ui` 严禁调用硬件写入函数或写入 `legion.storage`，且不得挂载未在清单声明的槽位。

## 插件私有 KV 存储（`legion.storage`）

用于保存插件自身的业务设置（例如启用的平台开关、自定义目录列表、过滤关键字等），落盘在普通用户数据目录 `%LOCALAPPDATA%\LegionRust\plugins\storage\<plugin_id>.json`，与宿主安全授权元数据物理隔离：

| API | 允许调用的回调 | 行为 |
| --- | --- | --- |
| `legion.storage.get(key)` | 全部回调（含 `render_ui`、`discover`） | 读取私有键值（不存在返回 `nil`） |
| `legion.storage.keys()` | 全部回调 | 返回已排序的键名数组 |
| `legion.storage.set(key, value)` | 仅 `on_ui_action`、`on_event` | 写入基础 JSON 标量或浅层表/数组 |
| `legion.storage.delete(key)` | 仅 `on_ui_action`、`on_event` | 删除键 |

限额：单插件总大小 ≤ 16 KiB，最多 64 个 key，单 key 长度 ≤ 64 字符，最大嵌套深度 4。

## 通用文本解析原语（`legion.parse`）

适用于所有 Lua 插件（事件、UI 与游戏发现）：

- `legion.parse.json(text)`：将 JSON 文本安全解析为 Lua 值（输入 ≤ 256 KiB，嵌套深度 ≤ 16），成功返回 `(value, nil)`，失败返回 `(nil, err)`。
- `legion.parse.xml(text)`：将 XML 文本解析为只读节点表 `{ tag, attrs, text, children }`（禁用 DTD，输入 ≤ 256 KiB，节点 ≤ 4096，深度 ≤ 24），成功返回 `(node, nil)`，失败返回 `(nil, err)`。

## 游戏发现能力原语（`discover(provider_id)`）

拥有 `game_discovery_read` 权限并声明 `[[providers]]` 的插件，在游戏扫描时由 Agent 在普通用户上下文中以独立 Lua VM 和时间/读取预算执行每个 provider 的 `discover(provider_id)`：

| 宿主 API | 行为与安全边界 |
| --- | --- |
| `legion.roots()` | 返回当前 provider 已获准的全部只读根目录（已审批的 `well_known_roots` + 队列审批目录 + `directory_list` 用户亲选目录，排除已拒绝目录）。 |
| `legion.approve_root(path)` | 若路径已在获准根内返回 `true`；否则将路径加入待确认队列并返回 `false`，由用户在游戏调度页点击「授权此目录」后生效。 |
| `legion.read_text(path)` | 仅允许读取获准目录内、且扩展名同时属于当前 provider `file_extensions` 与宿主纯文本总白名单（`acf/cfg/ini/item/json/manifest/toml/txt/vdf/xml/yaml/yml`）的文件。 |
| `legion.list_files(path)` | 枚举获准目录的一层文件和子目录（防重解析点与路径穿越）。 |
| `legion.registry.read_string(hive, path, value, wow64?)` | 只读查询已在 `manifest.toml` `registry_hints` 声明且获用户审批的精确 `REG_SZ`/`REG_EXPAND_SZ` 值；`HKCU` 强制在交互用户令牌下查询；宿主硬拦截非 `Software\...` 及敏感分支。 |
| `legion.registry.enum_subkeys(hive, path, values, wow64?)` | 只读枚举已在 `registry_enum_hints` 声明且获批的子键与指定字符串值，返回 `{ { name = ..., values = { ... } }, ... }`。 |
| `legion.candidate(path, title, platform_id?, options?)` | 验证获准目录内的本地 `.exe` 并提交候选游戏，来源自动归属当前 `plugin_id + provider_id + provider_label`。清单明确指定主程序时可传 `{ verified = true }` 作为宿主分类的依据。`verified` 须为布尔值，缺省为 `false`。仍可使用 2 或 3 个参数，提供选项但省略平台 ID 时，第 3 个参数传 `nil`。 |
| `legion.exclude(path)` | 请求宿主在合并发现结果时排除当前 provider 获准目录内的文件或目录。返回 `true` 表示宿主接受了排除项，宿主尚未支持排除时返回 `false`。 |
| `legion.storage.get(key)` / `legion.storage.keys()` | 只读读取插件私有设置（如用户在 `game_scheduler.discovery` 槽位中切换的平台开关或目录偏好）。 |

`well_known_roots` 仅支持 `%ProgramData%`、`%LOCALAPPDATA%`、`%APPDATA%`、`%PUBLIC%` 四个安全已知目录占位符。

## 本地校验与 CLI 命令

```powershell
# 校验任意 v3 插件包（清单、语法、沙箱与发现回调）
LegionCLI plugin-validate ../Legion_Rust_plugins/plugins/official/game-library-scanner
LegionCLI plugin-validate ../Legion_Rust_plugins/plugins/examples/quick-controls --json

# 注册并检查本地已安装签名包
LegionCLI plugin-install-local game-library-scanner 2.0.0
LegionCLI plugin-discovery-settings game-library-scanner
LegionCLI game-discover-report
```
