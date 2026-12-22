# 测试与回归验证指南

**简体中文** | [English](../en/dev/testing.md)

Legion Rust 在设计上保证了**绝大多数测试与联调无需联想拯救者真机即可在任意 Windows 10/11 环境下安全完成**。本文汇总本地开发、PR 提交前以及各子系统的测试方法，命令全部对齐 [.github/workflows/ci.yml](../../.github/workflows/ci.yml)。

---

## 1. 编译与测试前必查：Windows 文件锁

在 Windows 上，如果后台正运行着工作区编译出的 `LegionAgent.exe`、`LegionUI.exe` 或 `LegionCLI.exe`，Cargo 覆写二进制时会因文件锁失败。编译或运行测试前可先检查：

```powershell
Get-Process -Name LegionAgent, LegionUI, LegionCLI -ErrorAction SilentlyContinue | Select-Object Name, Id, Path
```

若存在运行中实例，请从系统托盘右键退出或执行 `LegionCLI shutdown` 后再编译。统一复用默认 `target/debug/` 与 `target/release/`，无需新建临时 target 目录。

---

## 2. 标准质量门禁（每次 PR 必跑）

```powershell
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

局部迭代时可先针对单个 Crate 快速运行：

```powershell
cargo test -p legion-common
cargo test -p legion-protocol
cargo test -p legion-service
cargo test -p legion-ui
cargo test -p legion-plugin
```

---

## 3. 离线无头桌面 UI 测试（`legion-ui`）

`crates/legion-ui` 基于 `i_slint_backend_testing::init_no_event_loop()` 提供无需真实窗口或硬件的离线 UI 回归测试（见 `crates/legion-ui/src/tests.rs` 及 `src/release_controls.rs`、`src/game_scheduler_editor/`）。

```powershell
cargo test -p legion-ui
```

编写新 UI 测试时的关键约定（详见 [crates/legion-ui/AGENTS.md](../../crates/legion-ui/AGENTS.md) 与 [UI 踩坑记录](../ui/pitfalls.md)）：
- 模拟点击 `ToggleRow` 开关时，`ElementHandle::find_by_accessible_label` 会同时命中标题 `Text` 和右侧 `ToggleSwitch`，**必须显式过滤** `el.accessible_role() == Some(AccessibleRole::Switch)`；
- 修复闪烁、防重读、模型原地更新或弹窗卡死问题时，应补充对应的离线回归用例。

---

## 4. 端到端 Mock 联调

无需管理员权限、不触碰真实硬件或联想服务：

```powershell
# 终端 1：启动模拟 Agent（可模拟供电状态 ac | battery | unknown）
cargo run -p legion-agent -- --mock --mock-power ac

# 可选：同时加载插件目录或自定义 Quirks 文件
cargo run -p legion-agent -- --mock --plugins ..\Legion_Rust_plugins\plugins\examples --quirks profiles\quirks\j2cn.toml
```

```powershell
# 终端 2：启动模拟桌面端或执行 CLI
cargo run -p legion-desktop -- --mock
cargo run -p legion-cli -- --mock status
cargo run -p legion-cli -- --mock diagnose
```

> 隔离命名管道提示：需要并行运行独立的模拟 Agent 实例（避免干扰其他终端）时，可设置环境变量 `$env:LEGION_MOCK_INSTANCE = "my-test"`，同一环境变量下的 Agent / UI / CLI 会连接到专属的命名管道。

### Quirks 与插件离线校验

```powershell
# 校验 BIOS Quirks TOML 格式与字段合法性
cargo run -p legion-agent -- --validate-quirks profiles\quirks\j2cn.toml

# 离线校验 Lua 插件包（清单、语法、沙箱与发现回调）
cargo run -p legion-cli -- plugin-validate ..\Legion_Rust_plugins\plugins\examples\quick-controls --json
```

---

## 5. 游戏自动调度隔离回归脚本

修改 `legion-service` 游戏调度、`legion-agent` 游戏运行时或 `legion-ui` 游戏调度编辑器同步逻辑后，请运行仓库自带的端到端隔离回归脚本。该脚本会自动创建独立的临时目录、私有模拟命名管道（`LEGION_MOCK_INSTANCE`）和模拟游戏进程，不影响真机配置：

```powershell
# 先构建 Agent 与 CLI（脚本会调用 target/debug/LegionAgent.exe 与 LegionCLI.exe）
cargo build -p legion-agent -p legion-cli

# 基础游戏调度回归
.\apps\legion-agent\tests\mock_scheduler.ps1

# 如涉及桌面编辑器发现、草稿保存与 revision 并发冲突测试，追加 -DesktopEditor：
.\apps\legion-agent\tests\mock_scheduler.ps1 -DesktopEditor
```

---

## 6. 跨仓库官方插件夹具测试（CI 同款）

[ci.yml](../../.github/workflows/ci.yml) 会拉取独立插件仓库 [wxz0/legion-rust-plugins](https://github.com/wxz0/legion-rust-plugins)，用官方 `game-library-scanner` 插件夹具验证宿主的插件发现运行时：

```powershell
# 在上级目录克隆插件仓库（如已克隆可跳过）
git clone https://github.com/wxz0/legion-rust-plugins.git ..\Legion_Rust_plugins

# 运行宿主发现集成测试
$env:LEGION_SCANNER_FIXTURE_DIR = (Resolve-Path ..\Legion_Rust_plugins\plugins\official\game-library-scanner).Path
cargo test --locked -p legion-plugin discovery::tests -- --ignored
```

---

## 7. 发布镜像同步脚本离线测试

如修改了 `scripts/sync-published-release.ps1` 或镜像/R2 同步逻辑，请运行完全离线的 PowerShell 单元测试（无需网络或生产密钥）：

```powershell
pwsh -NoProfile -File scripts/test-release-mirrors.ps1
```

---

## 8. 真机只读探测与安全提醒

- **只读探测（推荐首选）**：
  ```powershell
  cargo run -p legion-agent -- --probe
  # 测试自定义 Quirks 在本机的命中情况：
  cargo run -p legion-agent -- --probe --quirks path\to\quirks.toml
  ```
- **真机写入验证**：仅在你明确知晓改动影响且在自有拯救者设备上测试时执行；切勿将本机 `diagnose*.json`、日志或临时补丁提交进仓库。
