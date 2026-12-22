# 参与贡献（Contributing Guide）

**简体中文** | [English](docs/en/CONTRIBUTING.md)

感谢你关注并考虑为 **Legion Rust** 做出贡献！无论你是熟悉 Rust / Slint 的开发者、拥有不同型号联想拯救者的硬件测试玩家，还是希望编写扩展的插件作者，都可以通过以下方式帮助项目持续演进。

> 如果你使用 AI Coding Agent 辅助开发，请同时查阅仓库根目录的 [AGENTS.md](AGENTS.md) 与桌面 UI 专项规范 [crates/legion-ui/AGENTS.md](crates/legion-ui/AGENTS.md)。

---

## 1. 你可以如何参与

| 贡献方向 | 是否需要拯救者真机 | 推荐入口 |
| --- | --- | --- |
| **桌面 UI、CLI、自动化引擎、Mock 测试、文档** | **不需要**（完整支持 `--mock` 模式） | 直接参考下方「本地开发与运行」 |
| **新机型适配与 BIOS 兼容规则（Quirks）** | 需要拯救者真机（只读探测即可起步） | 遵循 [新机型硬件探测与适配贡献指南](docs/hardware/contributing-hardware.md) 与 [BIOS 兼容规则](docs/hardware/quirks.md)，提交硬件适配 Issue 或 PR |
| **硬件后端（WMI / EnergyDrv / HID / NVAPI）** | 建议具备对应硬件或完整探测日志 | 查阅 [软件架构概览](docs/architecture/overview.md) 与 [82WM 接口清单](docs/hardware/hardware_interfaces_82wm.md) |
| **Lua 插件（事件 / UI / 游戏发现）** | 不需要（支持 `--mock` 校验） | 请直接向独立插件仓库 [wxz0/legion-rust-plugins](https://github.com/wxz0/legion-rust-plugins) 提交 PR（参见 [SDK v3 文档](docs/plugin-sdk/README.md)） |

---

## 2. 开发环境准备

Legion Rust 目标平台为 **Windows 10 / 11（x86_64）**，本地编译需要以下工具：

1. **Rust 工具链**：稳定版 Rust（支持 Rust Edition 2024 与 Cargo Resolver v3，要求 **Rust 1.85+**），并安装 `rustfmt` 与 `clippy`：
   ```powershell
   rustup toolchain install stable --component rustfmt,clippy
   ```
2. **MSVC 构建工具**：Visual Studio Build Tools（勾选 **使用 C++ 的桌面开发** 及 Windows 10/11 SDK），用于链接 `windows-sys`、`hidapi` 与 Slint。
3. **可选（仅本地制作安装包与发版脚本时需要）**：
   - [Inno Setup 6](https://jrsoftware.org/isinfo.php)（`ISCC.exe`）
   - OpenSSL（用于 Ed25519 签名验证流程）

---

## 3. 拉取代码与安全运行（Mock 优先）

```powershell
git clone https://github.com/wxz0/Legion_Rust.git
cd Legion_Rust
```

### 3.1 使用 `--mock` 模式开发（推荐默认方式）

模拟模式将所有硬件状态保存在内存的 `MockHardware` 中，**不会触碰任何真实硬件、驱动或系统服务**。在两个 PowerShell 终端分别运行：

```powershell
# 终端 1：启动模拟后台 Agent（可选 --mock-power ac|battery|unknown）
cargo run -p legion-agent -- --mock
```

```powershell
# 终端 2：启动桌面 UI 或执行 CLI 命令
cargo run -p legion-desktop -- --mock
cargo run -p legion-cli -- --mock status
cargo run -p legion-cli -- --mock set-mode quiet
```

### 3.2 真机只读探测与调试注意事项

- **只读探测**（安全，不写入硬件）：
  ```powershell
  cargo run -p legion-agent -- --probe
  ```
- **真机联调**：仅在你明确理解风险并希望测试本机硬件时，以管理员权限运行 `LegionAgent`，再以普通权限运行 `LegionUI` / `LegionCLI`。
- **Windows 编译文件锁提醒**：在执行 `cargo build` / `cargo run` 前，请确认当前没有正在运行的 `LegionAgent.exe`、`LegionUI.exe` 或 `LegionCLI.exe`（尤其是托盘常驻实例），否则会因文件占用导致链接失败：
  ```powershell
  Get-Process -Name LegionAgent, LegionUI, LegionCLI -ErrorAction SilentlyContinue | Select-Object Name, Id, Path
  ```

---

## 4. 代码地图速览

详细分层与数据流见 [docs/architecture/overview.md](docs/architecture/overview.md)：

- **`apps/`（3 个可执行程序）**
  - `legion-agent` → `LegionAgent.exe`（后台常驻、命名管道服务端、系统托盘、OSD、游戏调度、插件宿主）
  - `legion-desktop` → `LegionUI.exe`（Slint 桌面界面入口，单实例互斥锁）
  - `legion-cli` → `LegionCLI.exe`（命令行客户端、诊断导出、插件校验）
- **`crates/`（12 个分层库）**
  - `legion-common`（领域模型与通用校验）→ `legion-protocol`（版本化 IPC 协议）→ `legion-ipc`（命名管道与 DACL）
  - `legion-hal`（WMI / EnergyDrv / HID / Win32 / NVAPI / `MockHardware`）→ `legion-device`（动态能力探测与 BIOS Quirks）
  - `legion-service`（业务编排、手动优先仲裁、自动化与游戏调度）
  - `legion-app`（客户端 IPC 封装与诊断）→ `legion-ui`（Slint 软件渲染桌面界面）
  - `legion-plugin` / `legion-plugin-sdk`（受限 Lua 5.4 插件沙箱与契约）
  - `legion-trust` / `legion-update`（Ed25519 签名验证与多源更新检查）

新增一个跨层功能时，通常沿 **`legion-common` → `legion-hal`（含 `MockHardware`）→ `legion-device` → `legion-protocol` → `legion-service` → `legion-app` → `legion-cli` / `legion-ui`** 依次接入并补齐单元测试。详细逐层实操清单请见 [如何新增一个硬件控制项](docs/dev/adding-a-feature.md)。

---

## 5. 必须遵守的工程与安全红线

PR Review 会重点检查以下约束：

1. **零自研内核驱动**：仅使用 Windows 原生 API、官方签名驱动（Lenovo WMI、`\\.\EnergyDrv`）、标准 USB HID 与 NVIDIA 官方接口。
2. **独显按需采样红线**：
   - 仅「性能总览」与「显卡与显示」按需请求独显数据；
   - 独显休眠或电源状态未知时不加载 NVAPI；
   - 切页、最小化或关闭窗口释放订阅；电池页与插件页严禁触发独显轮询。
3. **硬件写入安全**：手动控制优先于自动化与插件；所有硬件写入必须经过驱动健康、供电条件、冲突服务与固件范围/步长校验，并在 `--mock` 下可安全验证。
4. **桌面 UI 防闪烁与防卡死**：修改 `crates/legion-ui` 时，务必阅读 [crates/legion-ui/AGENTS.md](crates/legion-ui/AGENTS.md) 与 [docs/ui/pitfalls.md](docs/ui/pitfalls.md)（禁止整表替换 `VecModel`、禁止在点击回调中同步调用 Win32 `MessageBoxW`）。
5. **依赖与许可合规**：
   - 根 `Cargo.toml` 中 `slint` 与 `slint-build` 锁定为 `=1.19.1`，未经维护者讨论请勿随意升级；
   - 本仓库采用 **`GPL-3.0-only`**，新增或变更依赖时请确认许可证兼容，并同步核查 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)（可运行 `.\scripts\collect-notices.ps1` 辅助检查）。
6. **保持默认构建目录**：复用 `target/debug/` 与 `target/release/`，避免在提交脚本或配置中引入杂乱的临时目录。

---

## 6. 提交 PR 前的本地验证

请确保以下命令全部通过（与 [.github/workflows/ci.yml](.github/workflows/ci.yml) 对齐；更完整的单测、无头 UI 测试与联调技巧见 [测试与回归验证指南](docs/dev/testing.md)）：

```powershell
# 1. 代码格式、静态检查与全量测试
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

按改动范围补充运行对应回归：

```powershell
# 修改游戏自动调度或桌面编辑器配置同步逻辑时：
.\apps\legion-agent\tests\mock_scheduler.ps1 -DesktopEditor

# 修改发布镜像同步脚本时：
pwsh -NoProfile -File scripts/test-release-mirrors.ps1

# 修改插件发现运行时（需在上级目录或指定路径克隆 wxz0/legion-rust-plugins）：
$env:LEGION_SCANNER_FIXTURE_DIR = "..\Legion_Rust_plugins\plugins\official\game-library-scanner"
cargo test --locked -p legion-plugin discovery::tests -- --ignored
```

---

## 7. Pull Request 提交流程

1. Fork 本仓库并从 `main` 切出语义化的特性/修复分支（如 `feat/add-xxx`、`fix/gpu-polling`、`docs/update-quirks`）。
2. 保持每次 PR 聚焦单一主题；提交信息简洁清晰（推荐 Conventional Commits，如 `fix(ui): ...`、`feat(hal): ...`、`docs: ...`）。
3. 发起 PR 时完整填写 [PR 模板](.github/PULL_REQUEST_TEMPLATE.md)，写明改动动机、验证方式（Mock / 真机机型与 BIOS）以及文档是否同步更新。
4. 切勿提交敏感数据或本机诊断文件（`diagnose*.json`、`*.pem`、`*.key` 等已在 `.gitignore` 中排除）。

---

## 8. 行为准则与安全上报

- 参与本社区的讨论、Issue 与 PR 需遵守 [行为准则（CODE_OF_CONDUCT.md）](CODE_OF_CONDUCT.md)。
- 如果你发现了安全漏洞（提权、管道越权、插件沙箱逃逸、签名校验绕过等），**请勿公开提交 Issue**，请按 [安全政策（SECURITY.md）](SECURITY.md) 私密上报。
