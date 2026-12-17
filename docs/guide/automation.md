# 自动化规则与游戏自动调度

Legion Rust 提供两套互补的自动化能力：**通用自动化规则（Pipelines）** 与 **游戏自动调度（Game Scheduler）**。在桌面端均位于「自动化调度」页的不同页签中，所有自动化动作均遵循「手动控制优先」与硬件安全边界校验。

## 1. 通用自动化规则（Pipelines）

### 配置文件路径
- **默认真机路径**：`%LOCALAPPDATA%\LegionRust\automation.toml`
- **默认 Mock 路径**：`%LOCALAPPDATA%\LegionRust\automation.mock.toml`
- **显式指定文件**：启动 Agent 时传入 `--automation FILE`（例如 `config/automation.example.toml`），该文件同时作为加载与保存目标。

### 示例配置

参考仓库内的 [config/automation.example.toml](../../config/automation.example.toml)：

```toml
[[pipeline]]
trigger = "on_battery"
cooldown_seconds = 10

[[pipeline.actions]]
type = "performance"
mode = "quiet"

[[pipeline]]
trigger = "on_ac"
cooldown_seconds = 10

[[pipeline.actions]]
type = "performance"
mode = "balanced"
```

### 规则能力与编辑
- 支持的触发条件涵盖交流电源切换（`on_ac` / `on_battery`）、休眠唤醒、指定进程启动与退出、温度阈值及设备状态变化。
- 每条规则支持配置冷却时间（`cooldown_seconds`）和按顺序执行的动作序列。
- 桌面端「自动化调度 → 通用自动化规则」支持可视化编辑触发器、增删与重排动作；点击应用后由 Agent 校验并**原子落盘**，保存失败时自动维持原有生效规则。
- 也可通过 CLI `LegionCLI automation-replace <JSON_FILE>` 替换规则。

## 2. 游戏自动调度（Game Scheduler）

### 工作机制
- **默认关闭**：首次启用前不会干涉系统状态。配置文件保存在 `%LOCALAPPDATA%\LegionRust\game_scheduler.toml`。
- **档案与恢复**：检测到匹配的游戏进程启动时，按默认策略或独立游戏档案应用性能/刷新率等设置；游戏退出后按配置延迟恢复原有状态，且**保留用户在游戏期间手动修改过的设置**。
- **手动接管与显式暂停**：
  - 游戏运行期间手动切换性能档位，会仅暂停当前游戏会话的自动性能切换；
  - 通过桌面端、CLI（`LegionCLI game-scheduler pause`）或托盘发起的显式暂停，会持续到手动恢复或关闭总开关。
- **草稿与并发冲突保护**：桌面端编辑配置先暂存在草稿中，点击「应用配置」才提交；若期间 Agent 配置被其他客户端修改（`revision` 变化），界面会保留本地草稿并提示撤销后重新读取，避免静默覆盖。
- **游戏库发现**：支持结合系统安装信息与已授权的游戏库扫描插件（如 `game-library-scanner`）发现本地游戏；外部扫描来源与目录均需用户显式授权。

### 内存清理
- 支持按需或在游戏调度中执行内存清理：`LegionCLI memory-clean` 仅裁剪工作集，`LegionCLI memory-clean --standby` 显式请求清理 Standby 列表。
- 真机手动清理要求当前检测到运行中的游戏，并与自动清理共享冷却窗口；`--mock` 模式下不触碰真实内存。

### 隔离回归测试

修改游戏调度或桌面编辑器同步逻辑后，可运行仓库自带的隔离回归脚本（使用独立命名管道与 `--mock-game-dir`，不影响真机）：

```powershell
.\apps\legion-agent\tests\mock_scheduler.ps1
# 如涉及桌面编辑器发现、保存与并发冲突验证，追加 -DesktopEditor：
.\apps\legion-agent\tests\mock_scheduler.ps1 -DesktopEditor
```
