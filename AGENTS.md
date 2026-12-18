# Legion Rust — AGENTS.md

面向联想拯救者的 Windows 性能控制工具（Rust Workspace，GPL-3.0-only）。所有在本仓库工作的 AI Agent 须遵守以下规范。

## 1. 构建与产物目录规范（强制）

### 固定构建目录，禁止新建临时 target 目录
- **开发与调试构建**：统一使用默认 debug profile，产物与缓存复用 `target/debug/`。
- **发布前测试与 Release 验证**：统一使用 `--release`，产物与缓存复用 `target/release/`。
- **官方发版脚本例外**：仅在执行 `scripts/build.ps1`、`scripts/package.ps1`、`scripts/release.ps1` 时，允许使用 `target/x86_64-pc-windows-msvc/release/` 与 `target/dist/`。
- **发布 GitHub 仓库前的测试安装包**：统一输出/存放在 `target/githurb_realease_test/`（`E:\Project\Legion_Rust\target\githurb_realease_test`，执行打包脚本时可通过 `.\scripts\package.ps1 -Output target/githurb_realease_test` 指定）；保留该目录供发布前安装验证，不按临时产物清理。
- **严禁**通过 `--target-dir`、`CARGO_TARGET_DIR` 或临时自定义 Cargo profile 创建按任务命名的目录（如 `target/dev-*`、`target/verify-*`、`target/r5-*` 等），避免重复编译依赖导致磁盘空间暴涨。
- 仅允许保留上述标准构建目录、发布前测试安装包目录及 IDE 缓存（如 `target/rust-analyzer`、`target/flycheck0`）。

### 编译前检测运行中进程（Windows 文件锁处理）
- 在执行会生成或覆写可执行文件的编译命令前（如 `cargo build`、`cargo run`、`scripts/build.ps1`），**先检测** `LegionAgent`、`LegionUI`、`LegionCLI`（对应 `LegionAgent.exe`、`LegionUI.exe`、`LegionCLI.exe`）是否正在运行：
  ```powershell
  Get-Process -Name LegionAgent, LegionUI, LegionCLI -ErrorAction SilentlyContinue | Select-Object Name, Id, Path
  ```
- 若检测到上述进程正在运行（尤其是路径指向当前工作区 `target/`），或编译过程中因目标 `.exe` 被占用而失败：
  1. **立即停止当前编译**；
  2. **明确告知用户哪些进程正在运行，请用户手动退出/停止后再继续编译**；
  3. **禁止**私自强杀用户正在运行的托盘/后台进程，也**禁止**通过新建 `--target-dir` 绕过文件占用。

### 目录整洁
- 不要在 `target/` 或仓库根目录长期遗留临时 `.patch`、一次性探针脚本或测试输出；确需临时文件时用完即清理。

## 2. 真机硬件与系统安全边界

- 开发、调试和自动化回归**默认使用 `--mock` 模式**（`cargo run -p legion-agent -- --mock`、`legion-cli -- --mock ...`、`legion-desktop -- --mock`）或只读探测（`cargo run -p legion-agent -- --probe`）。
- **未经用户明确确认，禁止执行以下真实环境变更**：
  - 向真机写入硬件状态（性能模式、功耗墙 PL1/PL2、刷新率/HDR、键盘灯/Logo 灯、外设锁、电池充电模式、真实内存清理等）；
  - 暂停、修改或恢复联想官方服务、启动项、计划任务；
  - 修改 `%ProgramFiles%\LegionRust`、计划任务 `\LegionRust\LegionAgent` 或执行提权安装操作。

## 3. 标准验证与质量门禁

代码改动完成后，优先在默认 `target/` 下运行以下检查（在确认无运行中进程占用目标 `.exe` 后执行）：

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

- 修改游戏自动调度或自动化配置逻辑时，补充运行隔离回归脚本：
  ```powershell
  .\apps\legion-agent\tests\mock_scheduler.ps1
  ```
  （涉及桌面编辑器配置同步时可加 `-DesktopEditor`）。

## 4. 工程结构与环境速查

- **环境与工具链**：Windows + PowerShell，Rust Edition 2024（`resolver = "3"`）。
- **依赖版本锁定**：`slint` 与 `slint-build` 在根 `Cargo.toml` 锁定为 `=1.19.1`，未经明确要求不要修改或升级。
- **可执行目标（`apps/`）**：
  - `apps/legion-agent` → `LegionAgent.exe`（后台 Agent + 系统托盘 + 命名管道服务）
  - `apps/legion-desktop` → `LegionUI.exe`（Slint 桌面控制界面）
  - `apps/legion-cli` → `LegionCLI.exe`（命令行客户端）
- **核心分层库（`crates/`）**：`legion-common`、`legion-protocol`、`legion-ipc`、`legion-hal`、`legion-device`、`legion-service`、`legion-app`、`legion-ui`、`legion-plugin`、`legion-plugin-sdk`、`legion-trust`、`legion-update`。
- **发版与辅助脚本（`scripts/`）**：`build.ps1`、`package.ps1`、`release.ps1`、`collect-notices.ps1`、`generate-manifest.ps1`。
- **按需查阅文档**：完整索引见 `docs/README.md`；架构与发版见 `docs/architecture/`；硬件兼容与 quirk 见 `docs/hardware/quirks.md`；Lua 插件 SDK 见 `docs/plugin-sdk/README.md`；桌面 UI 专项规范与踩坑记录见 `crates/legion-ui/AGENTS.md` 与 `docs/ui/pitfalls.md`。

## 5. 核心架构与合规红线

- **独显按需采样**：保持首页与「显卡与显示」按需请求独显数据；设备休眠或电源状态未知时不加载 NVAPI；切页、最小化或关闭窗口时释放订阅；电池页不请求独显数据。
- **硬件写入安全**：手动控制优先；所有硬件写入路径必须经过驱动健康、供电条件、冲突服务与固件范围/步长校验。
- **开源许可合规**：主仓库为 `GPL-3.0-only`；增删依赖或准备发布产物时，注意同步核查 `THIRD-PARTY-NOTICES.md`（可使用 `scripts/collect-notices.ps1`）。
