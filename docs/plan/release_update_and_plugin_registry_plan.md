# Legion Rust 发布、自动更新与官方插件仓库统筹实施规划（GPT 开发交接版）

> **文档定位**：统筹协调《Legion Rust 发布与自动更新方案（v1.1）》、《游戏库扫描插件实施计划》与**官方插件仓库（GitHub）**的单一权威规格，拆分为无冲突的工作包（`WP-R0` ~ `WP-R6`），供执行者（GPT）按序落地。
> **适用仓库**：主程序仓库 `OWNER/Legion-Rust`（本地 `Legion_Rust`）+ 官方插件仓库 `OWNER/legion-rust-plugins`（新建）。
> **验证基线**：Windows 11 / Lenovo Legion R9000P ARX8（`82WM`，BIOS `LPCN65WW`）及 `--mock` 模拟设备。

---

## 0. 给执行者（GPT）的强制工程约束

在修改任何代码前，必须严格遵守以下红线（与 `docs/plan/game_auto_scheduler_plan.md` 及现有代码保持一致）：

1. **命名、路径与架构基线不可随意改动**：
   - 可执行文件沿用现有 Cargo binary 名：`LegionUI.exe`（桌面入口，快捷方式展示名 `Legion Rust`）、`LegionAgent.exe`（高权限后台，承载硬件控制/托盘/悬浮窗/弹窗）、`LegionCLI.exe`（诊断与停机）。
   - **禁止迁移 Windows Service**：Agent 强依赖交互式桌面会话（`tray.rs`、`popup.rs`、`overlay.rs`、`interactive_user::as_user`）。
   - 安装与数据路径固定对齐：`%ProgramFiles%\LegionRust`、`%LOCALAPPDATA%\LegionRust`、`%ProgramData%\LegionRust`、计划任务 `\LegionRust\LegionAgent`、注册表 `HKCU\Software\LegionRust`、`HKCU\...\Run\LegionRust`、`HKLM\SOFTWARE\LegionRust\LenovoStartupPauseV1`。
2. **权限隔离与联网边界（最高安全红线）**：
   - **高权限 `LegionAgent.exe` 永不引入 HTTP 客户端、永不发起网络请求**；所有 GitHub 更新检查、插件目录拉取、安装包/插件包下载均只在普通权限 `LegionUI.exe` 侧完成。
   - 任何写入或读取 `%LOCALAPPDATA%\LegionRust` 的 Agent 操作**必须**在同步 worker 内通过 `interactive_user::as_user` 执行，并校验路径不包含重解析点/符号链接/越界路径。
   - **用户态下载的官方插件不得成为提权通道**：Agent 加载 `%LOCALAPPDATA%\LegionRust\plugins\` 下的官方插件时，必须先将文件完整读入内存，再在内存中用内置公钥 `plugin-key-1` 复验签名与逐文件 SHA-256，校验通过后直接编译内存源码（杜绝 TOCTOU）；游戏库扫描的只读宿主 API 全程在 `interactive_user::as_user` 下执行，Lua `io`/`os`/网络/文件写入/进程启动/硬件写入保持禁用。
   - 未经签名校验的外部内容不得直接作为安装或执行授权；开发态显式 `--plugins DIR` / `--mock` 仅用于本地调试，UI 必须明确标示「本地开发插件」。
3. **依赖与离线构建纪律**：
   - 仓库使用 `.cargo-cache`。新增第三方 crate 仅限于经本文档批准的最小集合（`ed25519-dalek`、`sha2`、`semver`、`reqwest`、`zip`——或用纯 Windows WinHTTP 替代 `reqwest` 亦可，二选一后需保持全仓统一），引入后必须同步更新 `Cargo.lock` 与 `.cargo-cache`；Win32 API 统一对齐现有 `windows-sys = "0.61"` 与 `windows = "0.62.2"`。
4. **协议与配置向后兼容**：
   - IPC 保持 `legion_protocol::VERSION = 1` 与 `MAX_FRAME = 64 * 1024`。`legion-common` 结构体新增字段必须标注 `#[serde(default, skip_serializing_if = "Option::is_none")]`（或 `#[serde(default)]`）；新能力通过 `Request` 可选布尔能力位协商，旧版客户端请求保持可用。
   - 保持左侧栏 8 项不变，不新增侧栏一级页面：主程序更新接入「设置与诊断」页，官方插件目录/下载/授权/自选目录接入现有「插件与扩展」页（`crates/legion-ui/ui/pages/plugins.slint`），候选导入复用「游戏自动调度 → 扫描游戏」。
5. **编译与验收纪律**：
   - 若本机正在运行管理员 `LegionAgent.exe`，开发编译与测试必须使用独立 `--target-dir`（如 `--target-dir target/dev-release`）避免文件占用冲突。
   - 每个 WP 完成后必须全部通过：
     - `cargo fmt --all -- --check`
     - `cargo clippy --workspace --all-targets -- -D warnings`
     - `cargo test --workspace`

---

## 1. 整体统筹架构：双仓库 + 共用信任层

将「主程序发布/更新」与「官方插件仓库/游戏库扫描插件」解耦为**两个 GitHub 仓库 + 两套独立 Ed25519 密钥 + 一套共用客户端信任与下载底座**：

```mermaid
flowchart TD
    subgraph GH_APP["主程序仓库: OWNER/Legion-Rust"]
        APP_REL["GitHub Releases (vX.Y.Z)"]
        APP_UPD["releases/latest/download/update.json + update.sig"]
    end

    subgraph GH_PLG["官方插件仓库: OWNER/legion-rust-plugins"]
        PLG_CAT["releases/download/catalog/catalog.json + catalog.sig"]
        PLG_PKG["releases/download/<id>-vX.Y.Z/<id>-X.Y.Z.zip + package.json + package.sig"]
    end

    subgraph LOCAL_UI["LegionUI.exe (普通权限 · 唯一联网端)"]
        UPD["crates/legion-update<br/>主程序更新 + 插件目录/下载"]
        TRUST_UI["crates/legion-trust<br/>Ed25519 / SHA-256 / SemVer / URL 白名单"]
        UPD --> TRUST_UI
    end

    subgraph LOCAL_AGENT["LegionAgent.exe (管理员权限 · 零联网)"]
        TRUST_AG["crates/legion-trust<br/>离线内存复验"]
        PLG_HOST["crates/legion-plugin<br/>Lua 沙箱 + 只读扫描宿主 API"]
        DET["legion-service/detection.rs<br/>GameConfigStore + 插件候选合并"]
        TRUST_AG --> PLG_HOST --> DET
    end

    APP_UPD -->|HTTPS 静态直链| UPD
    APP_REL -->|下载安装包| UPD
    PLG_CAT -->|HTTPS 静态直链| UPD
    PLG_PKG -->|下载插件包| UPD
    UPD -->|MVP: 验签通过后 UAC 拉起| SETUP["Legion-Setup.exe"]
    UPD -->|验签并安全解压到每用户目录| USER_PLG["%LOCALAPPDATA%\LegionRust\plugins\"]
    USER_PLG -->|as_user 读入内存 + 复验 package.sig| TRUST_AG
    LOCAL_UI <-->|Named Pipe · Logon SID 隔离| LOCAL_AGENT
```

### 1.1 为什么必须拆分独立的官方插件仓库？

1. **发版节奏解耦**：Steam / Epic / EA app / Ubisoft Connect 清单格式变化、热门游戏 EXE 映射规则（如 `594650 -> bin\win_x64\HuntGame.exe`）需要高频小版本更新，独立插件仓库可直接发 `game-library-scanner-v1.0.1`，无需重编主程序安装包。
2. **权限与密钥隔离**：
   - 主程序签名密钥：`release-key-1`（仅签主程序 `update.json` → `update.sig`），保护最高权限安装包的发布链路；
   - 插件签名密钥：`plugin-key-1`（仅签插件仓库 `catalog.json` → `catalog.sig` 与单包 `package.json` → `package.sig`）。
   - 两套私钥分别保存在各自仓库的受保护 GitHub Environment 中；两枚 32 字节原始公钥分别按 `key_id` 内置在 `crates/legion-trust` 中（为密钥轮换预留多公钥映射表）。
3. **统一零 API 限流分发**：两个仓库均优先使用 GitHub Releases 静态下载直链，不依赖未认证 `api.github.com`（规避 60 次/小时/IP 限流，且客户端永不解析未签名的 GitHub API JSON）。

---

## 2. 官方插件仓库详细规划（`OWNER/legion-rust-plugins`）

### 2.1 仓库目录布局

```text
legion-rust-plugins/
├── .github/
│   └── workflows/
│       ├── ci.yml                # 校验 manifest/schema、Lua 语法、脱敏样本单测
│       └── release-plugin.yml    # 打包指定插件、签名 package.sig、重建并签名 catalog.sig
├── plugins/
│   ├── official/
│   │   └── game-library-scanner/
│   │       ├── manifest.toml     # 插件元数据、host_version、声明权限、支持来源
│   │       ├── plugin.lua        # 入口与调度编排
│   │       ├── lib/
│   │       │   ├── steam.lua     # Steam 注册表/VDF/ACF/AppID 规则
│   │       │   ├── epic.lua      # Epic Manifests/*.item 规则
│   │       │   ├── ea.lua        # EA __Installer/installerdata.xml 规则
│   │       │   ├── ubisoft.lua   # Ubisoft 注册表与目录规则
│   │       │   ├── custom_dir.lua# 玩家自选目录受限 EXE 扫描
│   │       │   └── rules.lua     # 已知游戏 AppID / 目录到实际 EXE 的映射表
│   │       ├── tests/            # 脱敏样本（VDF/ACF/.item/XML）与回归用例
│   │       └── CHANGELOG.md
│   └── community/                # 社区开发者通过 PR 审核收录的插件（同目录结构）
├── templates/
│   ├── event-plugin/             # 社区事件触发插件脚手架模板
│   └── game-discovery-plugin/    # 社区只读游戏库扫描插件脚手架模板
├── schemas/
│   ├── catalog.schema.json
│   └── package.schema.json
├── scripts/
│   ├── pack-plugin.ps1           # 规范化打包 zip（固定时间戳/排序、生成 package.json）
│   ├── build-catalog.ps1         # 聚合 official/community 已发布版本生成 catalog.json
│   └── verify-artifacts.ps1      # 离线验签 + 哈希 + 解压安全自检
├── CONTRIBUTING.md               # 社区插件提交流程、审核红线与沙箱规范
├── LICENSE
└── README.md
```

### 2.2 GitHub Releases 拓扑与静态直链

1. **目录索引固定 Release（Tag：`catalog`）**：
   - 固定直链：
     - `https://github.com/OWNER/legion-rust-plugins/releases/download/catalog/catalog.json`
     - `https://github.com/OWNER/legion-rust-plugins/releases/download/catalog/catalog.sig`
   - 每次发布新插件版本时，CI 校验全部历史/最新插件元信息，原子更新 `catalog.json` 与 `catalog.sig`（先生成并本地自验，再覆盖上传到 `catalog` Release）。
2. **插件包版本 Release（Tag：`<plugin_id>-v<version>`，例如 `game-library-scanner-v1.0.0`）**：
   - 附件清单：
     - `game-library-scanner-1.0.0.zip`（仅含 `manifest.toml`、`plugin.lua`、`lib/*.lua` 等纯文本代码文件）
     - `package.json`（单包自描述 + 每个内部文件的相对路径与 SHA-256）
     - `package.sig`（`plugin-key-1` 对 `package.json` 原始字节的 64 字节 Ed25519 签名）
     - `SHA256SUMS.txt`

> **为什么同时设计 `catalog.json/sig` 与 `package.json/sig`？**
> - `catalog.json/sig` 用于 **UI 在线发现目录、展示卡片、选择兼容版本、校验下载的 `.zip` 包完整性和下载 URL 白名单**；
> - `package.json/sig` 随解压后的插件文件一起保存在本地 `%LOCALAPPDATA%\LegionRust\plugins\installed\<id>\<version>\`，用于 **高权限 Agent 每次离线启动/热重载时在内存中逐文件复验**，即使断网也能防本地篡改，且不需要把整个全局目录绑定到单个插件版本上。

### 2.3 `catalog.json` 与 `package.json` Schema 规范

`catalog.json` 示例：

```json
{
  "schema_version": 1,
  "registry": "LegionRustOfficialPlugins",
  "generated_at": "2026-12-16T08:00:00Z",
  "key_id": "plugin-key-1",
  "plugins": [
    {
      "id": "game-library-scanner",
      "name": "游戏库扫描",
      "trust_tier": "official",
      "publisher": "Legion Rust Official",
      "author": "Legion Rust Team",
      "repo_url": "https://github.com/OWNER/legion-rust-plugins/tree/main/plugins/official/game-library-scanner",
      "summary": "扫描 Steam、Epic、EA app、Ubisoft Connect 与自选游戏库目录，供游戏自动调度确认导入。",
      "kind": "game_discovery",
      "latest_version": "1.0.0",
      "releases": [
        {
          "version": "1.0.0",
          "min_host_version": 2,
          "max_host_version": 2,
          "min_app_version": "0.2.0",
          "platforms": ["steam", "epic", "ea", "ubisoft", "custom_dir"],
          "declared_permissions": ["game_discovery_read"],
          "archive_asset": "game-library-scanner-1.0.0.zip",
          "archive_url": "https://github.com/OWNER/legion-rust-plugins/releases/download/game-library-scanner-v1.0.0/game-library-scanner-1.0.0.zip",
          "archive_size": 45678,
          "archive_sha256": "REPLACE_WITH_ACTUAL_SHA256",
          "package_manifest_url": "https://github.com/OWNER/legion-rust-plugins/releases/download/game-library-scanner-v1.0.0/package.json",
          "package_sig_url": "https://github.com/OWNER/legion-rust-plugins/releases/download/game-library-scanner-v1.0.0/package.sig",
          "changelog_url": "https://github.com/OWNER/legion-rust-plugins/releases/tag/game-library-scanner-v1.0.0"
        }
      ]
    }
  ]
}
```

`package.json` 示例（由 `plugin-key-1` 签名为 `package.sig`，本地随插件持久保存）：

```json
{
  "schema_version": 1,
  "product": "LegionRust",
  "id": "game-library-scanner",
  "version": "1.0.0",
  "host_version": 2,
  "kind": "game_discovery",
  "trust_tier": "official",
  "publisher": "Legion Rust Official",
  "key_id": "plugin-key-1",
  "declared_permissions": ["game_discovery_read"],
  "entry": "plugin.lua",
  "files": [
    { "path": "manifest.toml", "sha256": "...", "size": 512 },
    { "path": "plugin.lua", "sha256": "...", "size": 4096 },
    { "path": "lib/steam.lua", "sha256": "...", "size": 8192 }
  ]
}
```

### 2.4 插件包安全硬约束（UI 解压与 Agent 加载双端执行）

- **包体积与文件限额**：单包 `.zip` ≤ 2 MiB，解压后总大小 ≤ 4 MiB，文件总数 ≤ 64，单文件 ≤ 256 KiB。
- **文件类型白名单**：包内只允许 `.toml`、`.lua`、`.json`、`.md` 文本文件；严禁 `.exe`、`.dll`、`.ps1`、`.bat`、`.cmd` 等可执行文件。
- **路径安全**：拒绝绝对路径、盘符、父目录穿越（`..`）、反斜杠歧义、重解析点/符号链接，且解压后的所有相对路径必须与 `package.json` 中 `files` 列表精确 1:1 匹配（不允许未登记的“幽灵文件”）。
- **防降级与版本兼容**：普通更新拒绝 `version <= installed_version`；检查 `min_host_version <= HOST_VERSION <= max_host_version` 与 `current_app_version >= min_app_version`。
- **权限变更重授权**：官方或社区插件更新版本时，若新版 `declared_permissions` 相比已安装版本新增了权限（或扩展了读取范围），安装后必须自动置为停用，并要求用户重新确认后才能启用。

### 2.5 社区插件治理：三层信任模型与本地侧载防篡改

在保持高权限 Agent 零提权漏洞的前提下，为社区开发者提供两条正式分发通路 + 一条本地调试通路：

| 信任层级 | 来源 | 签名与防篡改机制 | UI 标识与权限边界 |
|---|---|---|---|
| **L1 官方插件** | `plugins/official/` | `plugin-key-1` 签名（`catalog.sig` + `package.sig`），Agent 每次加载内存复验 | 「官方」徽章；支持全部公开 SDK 权限（仍需用户逐项授权） |
| **L2 社区上架插件（主推）** | 社区开发者向 `plugins/community/` 提 PR | CI 自动校验 + 维护者 Code Review 合并后由官方 CI 统一签名上架，`trust_tier = "community"` | 「社区 · 已审核」徽章 + 作者与源码链接；新版新增权限自动停用并要求重授权 |
| **L3 本地侧载（未签名）** | 用户手动导入本地 `.zip` 或插件目录 | **管理员区指纹锁定**：默认关闭；导入后停用，启用时由 Agent 将逐文件 SHA-256 写入 `%ProgramData%\LegionRust\approved_local\<sid>.json` | 「本地未签名」警示徽章；仅允许公开沙箱权限，严禁绕过 `as_user` 与硬件白名单 |

- **L2 社区 PR 准入红线（CI 自动卡点 + 人工 Review）**：
  - 仅接受可读纯文本 `.lua` + `manifest.toml` + 脱敏样本与测试；严禁混淆代码、严禁预编译 Lua 字节码（宿主 `ChunkMode::Text` 强制拒绝）、严禁二进制/可执行文件；
  - 必须在无网络受限沙箱中通过指令/内存预算与脱敏样本回归测试。
- **L3 本地侧载防静默篡改闭环（零 UAC、防普通进程投毒）**：
  1. 绝不自动扫描并执行用户目录中新出现的未签名插件；用户必须在 UI 显式开启「允许本地未签名插件」并点击「导入本地插件」，导入后存入 `%LOCALAPPDATA%\LegionRust\plugins\local\<id>\` 且默认**停用**；
  2. 用户点击「启用」时，UI 展示声明权限与该插件的全部文件 SHA-256 指纹摘要；用户确认后，高权限 Agent 在内存中读取并核对所有文件，将 `(plugin_id, version, files_sha256, approved_permissions)` 原子写入仅管理员/SYSTEM 可写的 `%ProgramData%\LegionRust\approved_local\<sid>.json`；
  3. 此后每次 Agent 启动或热重载该侧载插件，均先通过 `as_user` 将文件读入内存，再核对逐文件 SHA-256 必须与 `%ProgramData%` 中的批准记录完全一致——若第三方普通进程事后篡改了 `.lua` 文件，Agent 直接拒绝加载并报错。
- **社区开发者工具链（DX）**：
  - `LegionCLI.exe` 新增 `LegionCLI plugin-validate <dir>`（无需 Rust 工具链即可离线校验 `manifest.toml`、Lua 文本语法、指令/内存预算与脱敏样本）；
  - 本地高频调试继续保留 `LegionAgent.exe --mock --plugins <DIR>` + UI「热重载 / 运行日志」；
  - 首版**不开放**任意第三方远程插件源 URL，避免供应链与钓鱼风险。

---

## 3. 两份规划的关键接口与边界协调

### 3.1 统一目录、注册表与生命周期表

| 类别 | 路径 / 注册表键 | 读写主体 | 主程序升级 | 主程序卸载 |
|---|---|---|---|---|
| 主程序文件 | `%ProgramFiles%\LegionRust`（`LegionUI.exe` / `LegionAgent.exe` / `LegionCLI.exe` / 许可） | 安装器（管理员） | 完整覆盖 | 删除 |
| 主程序用户配置 | `%LOCALAPPDATA%\LegionRust\{automation,game_scheduler,overlay}.toml`、`firmware-profile.json` | Agent（`as_user`） | 保留 | 按用户勾选保留/清理 |
| 官方/社区已签名插件 | `%LOCALAPPDATA%\LegionRust\plugins\installed\<id>\<version>\`（含 `package.json` + `package.sig`） | UI 写入；Agent `as_user` 读入内存复验 | 保留（新版按 `host_version` 校验兼容） | 按用户勾选保留/清理 |
| 本地侧载未签名插件 | `%LOCALAPPDATA%\LegionRust\plugins\local\<id>\` | UI 导入；Agent `as_user` 读入内存并核对 `%ProgramData%` 指纹 | 保留（需核对 `host_version` 与指纹） | 按用户勾选保留/清理 |
| 用户插件授权与设置 | `%LOCALAPPDATA%\LegionRust\plugins\settings\<id>.toml`（启停、已授权来源、已批准库路径、自选目录、自动扫描开关、上次扫描摘要） | Agent（`as_user` 原子写） | 保留 | 按用户勾选保留/清理 |
| 下载临时目录 | `%LOCALAPPDATA%\LegionRust\updates\`、`%LOCALAPPDATA%\LegionRust\plugins\tmp\` | UI | 清理残留 | 清理 |
| 用户 UI 偏好与自启 | `HKCU\Software\LegionRust`、`HKCU\...\Run\LegionRust` | UI | 保留 | 必删 `Run` 键；偏好按勾选 |
| 联想自启恢复日志 | `HKLM\SOFTWARE\LegionRust\LenovoStartupPauseV1` | Agent（管理员） | 保留 | **卸载前若非空须提示用户先恢复** |
| 高权限日志 / 侧载指纹 / 后期暂存 | `%ProgramData%\LegionRust`（含 `approved_local\<sid>.json`，仅 Admin/SYSTEM 可写 ACL） | 安装器 / Agent | 保留日志与侧载指纹、清暂存 | 清理 |

> **关键协调点**：
> 1. 主程序安装包**不预装**游戏库扫描插件，用户按需在插件页从官方插件仓库下载，下载安装后默认保持**停用**状态。
> 2. 停用或卸载「游戏库扫描」插件，只撤销后续扫描，**绝不删除**用户已经确认导入到 `game_scheduler.toml` 的游戏档案，也不中断当前运行中的游戏调度会话。

### 3.2 插件 SDK 与运行模型协调（`legion-plugin-sdk` + `legion-plugin`）

- 将 `legion_plugin_sdk::HOST_VERSION` 升级为 `2`（向后兼容 `host_version = 1` 的现有事件触发插件）：
  - `Permission` 新增只读扫描权限 `GameDiscoveryRead`（不赋予任何硬件写入或状态控制权限）；
  - 插件 `manifest.toml` 新增 `kind = "event" | "game_discovery"`（缺省为 `"event"` 保持向后兼容）以及 `version`、`sources`（声明支持的平台列表）字段。
- **游戏库扫描插件的执行约束**（对齐游戏库扫描计划第 4 节）：
  - 宿主仅提供通用只读 API，全程在 `interactive_user::as_user` 降权上下文中运行：
    - `host.read_registry_value(hive, subkey, name)` / `host.enum_registry_subkeys(hive, subkey)`：仅限用户当前已授权平台对应的**精确注册表白名单前缀**（覆盖 32/64 位视图），拒绝任意注册表探测；
    - `host.read_text_file(path, max_bytes)`：限制单文件大小，校验规范化本地盘符路径，拒绝重解析点/网络路径，且必须命中已授权文件或已获用户批准的库目录；
    - `host.list_dir(path, max_depth, max_entries)`：仅限已批准的平台库路径或用户添加并启用的自选目录；
    - `host.stat_exe(path)` / `host.exe_version_info(path)`：复用 `crates/legion-hal/src/backends/game_store.rs` 中的路径规范化、防重解析点与版本信息名称提取，返回轻量结构。
  - **动态库二次授权机制**：当 Steam `libraryfolders.vdf`、Epic 清单或 Ubisoft 注册表发现新的磁盘路径且该路径尚未在用户授权列表中时，宿主拦截枚举并返回 `pending_paths` 给 UI，由 UI 展示实际路径，**仅在用户明确批准后**才将该路径写入 `<id>.toml` 并允许下次/继续枚举；拒绝某路径时记录拒绝态并继续扫描其他已授权来源。
  - **执行预算与撤销**：每个来源独立设置时间预算、文件/条目上限与候选数量上限；用户关闭某来源、移除某目录或停用插件时递增授权代际号（`generation`），正在进行的扫描任务在合并结果前发现某来源已撤销则直接丢弃该来源结果。
  - **触发时机硬约束**：下载、安装、登录、Agent 启动、热重载均**禁止自动扫描**；仅在用户点击「扫描游戏」，或用户显式开启「打开添加游戏时自动扫描」后进入该界面时触发。

### 3.3 IPC 协议协调（`legion-protocol` + `legion-ipc`）

保持 `VERSION = 1` 与 `MAX_FRAME = 64 * 1024`，统一规划两份方案的新增 IPC，避免多次破坏性修改：

1. **`Request` 能力位扩展**：
   - 新增 `#[serde(default, skip_serializing_if = "std::ops::Not::not")] pub plugin_game_discovery: bool`（与现有 `godmode_v2` / `display_controls` 等一致）。
2. **`Snapshot` 扩展**：
   - 新增 `#[serde(default, skip_serializing_if = "Option::is_none")] pub agent_version: Option<String>`（填 `env!("CARGO_PKG_VERSION")`），供 UI/CLI 做 SemVer 一致性校验；
   - `Extensions` 内扩展插件元数据（已安装插件版本、来源类型、是否为官方已验签插件、是否因 `host_version` 不兼容而禁用、上次扫描摘要：时间/范围/候选数/错误摘要）。
3. **新增 `Call` 方法**：
   - **主程序生命周期**：
     - `Call::Shutdown`（`agent.shutdown`）：优雅停机（通知 `game_runtime`、`overlay_runtime`、托盘、IPC 服务有序退出），供 UI「完全退出」及安装器调用 `LegionCLI shutdown` 使用。
   - **插件管理与授权**（均不涉及 Agent 联网）：
     - `Call::PluginInstallLocal { id, version }`（`plugins.install_local`）：UI 完成下载、验签、解压到 `%LOCALAPPDATA%\LegionRust\plugins\installed\<id>\<version>\` 后通知 Agent 复验并注册（安装后默认**保持停用**）；
     - `Call::PluginImportUnsigned { id }` / `Call::PluginApproveUnsigned { id, files_sha256 }`（`plugins.import_unsigned` / `plugins.approve_unsigned`）：支持 L3 本地侧载插件的只读导入检查（返回文件哈希摘要与声明权限，默认停用）及用户确认后的管理员区指纹锁定；
     - `Call::PluginUninstall { id }`（`plugins.uninstall`）：停用并清理已安装/侧载目录及对应指纹记录，保留已导入的游戏档案；
     - `Call::PluginGetDiscoverySettings { id }` / `Call::PluginReplaceDiscoverySettings { id, revision, settings }`：读写用户授权来源、已批准/拒绝的平台库路径、玩家自选目录列表、自动扫描开关（带 `revision` 并发冲突保护，与现有 `automation` / `game_scheduler` 一致）。
   - **游戏发现兼容扩展**：
     - 保留现有 `Call::GameSchedulerDiscoverGames`（及旧客户端兼容语义）：
       - 旧客户端请求默认返回 Windows `GameConfigStore` 候选；若旧请求声明 `include_steam` 且插件与 Steam 来源均已授权启用，则可返回兼容的 Steam 候选；
       - 新客户端（`plugin_game_discovery: true`）通过扩展结果获取合并后的候选列表（含来源标记、平台游戏 ID、名称、规范化 EXE 路径、歧义候选信息）、待确认的新增库路径 `pending_paths` 及逐来源错误摘要，并在 `MAX_FRAME` 预算内做截断保护。
     - **导入前复核**：用户点击「导入 → 应用配置」保存游戏档案前，Agent 重新校验目标 EXE 仍位于有效本机路径或仍获授权范围中，已有游戏档案优先不被覆盖。

### 3.4 UI 页面分工（不增新侧栏页面）

- **「设置与诊断」页（`settings.slint`）**：
  - 现有「后台 Agent 管理员自启」开关改造为：控制 `\LegionRust\LegionAgent` 的 `ILogonTrigger`（保留按需任务）；
  - 新增「应用更新」卡片：显示当前版本、手动检查更新、更新说明链接、下载进度/取消/重试、「安装更新（需 UAC）」按钮；检测到版本不一致时显示修复提示。
- **「插件与扩展」页（`plugins.slint`）**：
  - 在「插件与规则」页签顶部/主体增加**官方/社区插件目录卡片区**（首张即「游戏库扫描」卡片：显示「官方 / 社区 · 已审核 / 本地未签名」信任徽章、发布者/作者、当前/最新版本、支持平台标签、下载/更新/卸载/启停按钮）；
  - 提供高级折叠开关「允许导入本地未签名插件」（默认关闭）与「导入本地插件」按钮，启用未签名插件前强制展示权限清单与文件 SHA-256 摘要供确认；
  - 启用或点击配置「游戏库扫描」时展开/弹出配置面板：
    - 平台来源复选开关（Steam / Epic / EA app / Ubisoft Connect）及对应读取范围/扫描时机/本地用途的清晰授权文案；
    - 发现新库路径时的逐路径「允许 / 拒绝」确认项；
    - 「添加游戏库目录」目录选择器（调用 Win32 `IFileOpenDialog` `FOS_PICKFOLDERS`）+ 已添加目录列表（支持单独启停与移除）；
    - 「打开添加游戏时自动扫描」独立开关（默认关闭）；
    - 上次扫描时间、扫描范围、候选数量和来源错误摘要；
  - 保留原有「运行日志」页签与「生效的 BIOS 规则」区块。
- **「自动化调度 → 游戏自动调度」页（`game_scheduler.slint`）**：
  - 「扫描游戏」按钮汇总 Windows `GameConfigStore` 与已授权插件候选；当存在 `pending_paths` 或多 EXE 歧义时，在候选列表清晰提示并允许用户确认或手动指定 EXE，点击「导入 → 应用配置」后落盘。

---

## 4. 统一工作包与实施顺序（GPT 执行路线）

按以下 8 个工作包顺序推进，每个 WP 独立可测试、可提交本地 Git Commit，无循环依赖：

### `WP-R0`：共用信任与安全校验底座（`crates/legion-trust`）
- **目标**：抽离零 HTTP 依赖的公共验证 crate，供 `LegionUI`（`legion-update`）与 `LegionAgent`（`legion-plugin`）共同复用。
- **交付**：
  - 内置 `release-key-1` 与 `plugin-key-1` 公钥表（开发期支持测试公钥注入供单元测试，生产构建强制使用正式公钥）；
  - 原始字节 Ed25519 验签、流式 SHA-256 校验、严格 SemVer 比较与防降级校验；
  - HTTPS 下载 URL 域名/前缀白名单校验；
  - 安全 Zip 解压与插件包结构校验（体积/文件数上限、扩展名白名单、拒绝路径穿越与重解析点、`package.json` 逐文件哈希核对）。
- **验收**：单元测试覆盖篡改字节、错误 `key_id`、伪造签名、降级版本、非法 URL、Zip Slip 路径穿越、超限文件与幽灵文件拒绝。

### `WP-R1`：主程序运行闭环（Manifest、单实例、优雅停机、版本握手）
- **目标**：补齐主程序发布必需的进程生命周期底座。
- **交付**：
  - 为 `apps/legion-desktop`、`apps/legion-agent`、`apps/legion-cli` 添加 `build.rs` 嵌入 Windows Manifest（`asInvoker` / `requireAdministrator` / DPI / OS 兼容段）；
  - `LegionUI.exe` 单实例 Mutex（`Local\LegionRust.UI`）+ 复用 `SHOW_DASHBOARD_MESSAGE` 激活已有窗口；
  - `LegionAgent.exe` 入口期单实例 Mutex（按 `TokenLogonSid` 隔离，早于 `WindowsHardware::detect()`）；
  - `legion-protocol` 新增 `Call::Shutdown` 与 `Snapshot.agent_version`；`LegionCLI` 新增 `shutdown` 子命令；`tray.rs` 转发 `WM_QUERYENDSESSION`/`WM_ENDSESSION` 触发有序退出；UI 检测版本不匹配时拒绝控制写入并提示修复。
- **验收**：重复启动 UI 仅激活现有窗口；`LegionCLI shutdown` 可在 2 秒内优雅停止 Agent（无残留托盘图标）；版本不匹配单测与真机验证通过。

### `WP-R2`：Windows 任务计划程序按需启动与 UI 统一入口
- **目标**：打通方案 A（点击 `LegionUI.exe` 自动无感拉起高权限 `LegionAgent.exe`）。
- **交付**：
  - 改造 `crates/legion-hal/src/backends/autostart.rs`：
    - 保持任务路径 `\LegionRust\LegionAgent`，显式设置 `AllowStartOnDemand = VARIANT_TRUE`；
    - 配置自定义任务 SDDL：Administrators/SYSTEM 完全控制，目标交互用户 SID 仅具备 Read + Execute（可 `Run` / 查询，不可修改/删除）；
    - 关闭「后台 Agent 管理员自启」改为仅禁用 `ILogonTrigger`，保留按需任务；
    - 提供任务按需触发与状态查询接口供普通权限 UI 调用；
  - `LegionUI.exe` 连接管道失败且已安装任务时，在后台线程异步触发 `IRegisteredTask::Run` 并轮询等待 IPC 就绪（超时 10 秒，不阻塞窗口）；任务缺失时提示修复或经用户明确同意用 `runas` 启动受保护路径下的 `LegionAgent.exe`。
- **验收**：**真机重点验收**——普通权限 `LegionUI.exe` 无 UAC 调起 `\LegionRust\LegionAgent`；关闭登录自启后仍可按需拉起；普通用户尝试修改/删除该任务被 Windows 拒绝。

### `WP-R3`：插件宿主扫描能力与内置 Steam 迁移（对应插件计划阶段 1）
- **目标**：落地安全沙箱内的通用游戏库扫描接口，并用本地测试包验证后迁移现有内置 Steam 逻辑。
- **交付**：
  - 升级 `legion-plugin-sdk`（`HOST_VERSION = 2`、`Permission::GameDiscoveryRead`、`trust_tier` 元数据），并更新 `docs/plugin-sdk/README.md`；
  - 扩展 `crates/legion-plugin`：支持从 `%LOCALAPPDATA%\LegionRust\plugins\installed\` 以 `as_user` 读入内存后调用 `legion-trust` 复验 `package.sig` + 逐文件 SHA-256 并加载 Lua VM（新版新增权限时自动停用要求重授权）；保留 `--plugins DIR` 开发调试模式；
  - 在 `LegionCLI.exe` 新增 `LegionCLI plugin-validate <dir>` 离线自检命令（校验 `manifest.toml`、纯文本 Lua 语法、沙箱预算与脱敏样本）；
  - 实现受限只读扫描宿主 API（白名单注册表读取、授权目录枚举、文件读取预算、防重解析点、授权代际 `generation` 撤销）；
  - 实现每用户插件配置与授权持久化（`%LOCALAPPDATA%\LegionRust\plugins\settings\<id>.toml`）；
  - 在 `crates/legion-service/src/game_scheduler/detection.rs` 汇总 `GameConfigStore` 与插件候选（规范化完整路径去重、保留来源、`MAX_FRAME` 保护、向后兼容旧请求）；
  - 将 `crates/legion-hal/src/backends/game_store/steam.rs` 的规则迁移为 `game-library-scanner` 本地测试包 Lua 代码，验证跑通本机 D 盘《猎杀：对决》`bin\win_x64\HuntGame.exe` 及脱敏样本后，移除内置 Steam 读取路径（保留 `GameConfigStore`、已有档案与当前会话）。
- **验收**：启用插件 Steam 来源可扫描出 D 盘《猎杀：对决》`HuntGame.exe`；停用插件后仅返回 `GameConfigStore` 候选，已导入档案调度不受影响；篡改本地已安装 `.lua` 文件后 Agent 拒绝加载。

### `WP-R4`：主程序 Inno Setup 安装器与 GitHub Release 工作流（对应发布方案 P3–P4）
- **目标**：完成主程序可交付的安装、覆盖升级、卸载闭环与自动化构建发布。
- **交付**：
  - 补齐仓库 `LICENSE` 与 `THIRD-PARTY-NOTICES.md`，完成 MSVC CRT 静态/动态方案决策并验证；
  - 编写 `installer/legion.iss` 及配套脚本：
    - 校验管理员权限与进程 SID == 交互用户 SID（拦截异账户提权）；
    - 部署 `LegionUI.exe`、`LegionAgent.exe`、`LegionCLI.exe` 到 `%ProgramFiles%\LegionRust`，建立 `%ProgramData%\LegionRust` 严格 ACL；
    - 升级前禁用任务 → 调用 `LegionCLI.exe shutdown` 并等待旧进程退出 → 覆盖部署 → 恢复任务配置 → 启动新版 Agent 并经 `interactive_user::launch_desktop` 恢复普通权限 UI；
    - 卸载前检测 `HKLM\SOFTWARE\LegionRust\LenovoStartupPauseV1` 并提示用户先恢复联想自启项，清理 `HKCU\...\Run\LegionRust`、计划任务与按勾选清理用户数据（含 `%LOCALAPPDATA%\LegionRust\plugins\`）；
  - 建立主仓库 `scripts/{build,package,generate-manifest,release}.ps1` 与 `.github/workflows/{ci,release}.yml`（含 Tag 与 Cargo 版本校验、Draft Release 上传校验后公开）。
- **验收**：干净 Windows 安装、覆盖升级保留配置与插件、卸载彻底清理全部通过；GitHub Actions 能生成完整 Release 附件并自验通过。

### `WP-R5`：官方插件仓库建设 + UI 联网下载层（主程序更新 MVP + 插件在线下载/授权）
- **目标**：上线 `OWNER/legion-rust-plugins` 仓库并完成 `crates/legion-update`（同时承载主程序更新 MVP 与官方插件在线安装）。
- **交付**：
  - 创建并配置 `OWNER/legion-rust-plugins` 仓库骨架（含 `plugins/official/`、`plugins/community/`、`templates/`、`CONTRIBUTING.md`）、打包/索引/验签脚本、`ci.yml`（强制纯文本/无混淆/沙箱样本回归）与 `release-plugin.yml`，发布 `game-library-scanner` 首个带 Steam + 自选目录的签名版本及 `catalog` Release；
  - 新增 `crates/legion-update`（仅依赖 UI 侧，复用 `legion-trust`）：
    - 主程序更新：拉取 `releases/latest/download/update.json` + `update.sig` → 验签/白名单/版本校验 → 下载 `Legion-Setup.exe` → 校验大小与 SHA-256 → 检查游戏调度状态 → 用户确认后 `ShellExecuteW` 拉起安装包（弹 UAC）并退出 UI；
    - 插件仓库客户端：拉取 `releases/download/catalog/catalog.json` + `catalog.sig` → 验签与 `host_version` 兼容性筛选（同时支持 `official` 与 `community` 信任徽章）→ 下载插件 `.zip` + `package.json` + `package.sig` → 校验哈希与安全解压 → 通过 IPC 通知 Agent 复验注册（默认停用）；
  - 完善 `settings.slint`（主程序更新面板）与 `plugins.slint`（「游戏库扫描」卡片、信任徽章、启用授权提示、新发现库路径确认、Win32 目录选择器添加/启停/移除多个自选游戏库目录、「打开添加游戏时自动扫描」开关、上次扫描摘要与错误展示）。
- **验收**：
  - 主程序更新可检查/下载/取消/重试，篡改/错误签名/越界 URL/降级均拒绝，正常确认后完成覆盖升级；
  - 插件页只需下载一个包，下载后不自动扫描，拒绝授权/扫描中撤销授权/篡改包/新版新增权限重授权均按预期拦截，自选目录重启后按用户保留。

### `WP-R5.5`：本地未签名社区插件侧载与管理员区指纹锁定（L3）
- **目标**：在不开放提权攻击面的前提下，允许高级用户与社区开发者导入并安全运行未签名的本地插件。
- **交付**：
  - 实现 L3 侧载流程：`plugins.slint` 增加默认关闭的「允许本地未签名插件」开关与「导入本地插件」入口，展示「本地未签名」警示徽章、声明权限与文件 SHA-256 指纹摘要；
  - 实现 `Call::PluginImportUnsigned` / `Call::PluginApproveUnsigned`：导入后落盘至 `%LOCALAPPDATA%\LegionRust\plugins\local\<id>\` 且默认停用；用户确认启用时，Agent 校验文件并将逐文件 SHA-256 与批准权限原子写入 `%ProgramData%\LegionRust\approved_local\<sid>.json`（仅 Admin/SYSTEM 可写）；
  - Agent 加载侧载插件时先 `as_user` 读入内存，再逐文件核对 `%ProgramData%` 中的批准指纹；任何文件被普通进程事后篡改或新增未登记文件时立即拒绝加载并记录运行日志。
- **验收**：未开启侧载开关时无法导入；导入后默认不运行；正常确认启用后重启仍可工作；手动修改已批准侧载插件中的任意 `.lua` 字节后，Agent 拒绝加载并明确提示指纹不匹配；卸载侧载插件同步清理批准指纹记录。

### `WP-R6`：补齐多平台游戏库来源 + 后期增强（可选）
- **目标**：在同一 `game-library-scanner` 插件包中补齐全部主流平台并发布 `v1.0.0`，视需要推进免 UAC 更新与代码签名。
- **交付**：
  - 在 `legion-rust-plugins/plugins/official/game-library-scanner/` 内补齐 Epic Games Store（`%PROGRAMDATA%\Epic\EpicGamesLauncher\Data\Manifests\*.item`）、EA app（用户确认库目录 + `__Installer\installerdata.xml`）、Ubisoft Connect（`HKLM\SOFTWARE\Ubisoft\Launcher\Installs\<id>` 32/64 位视图）解析与 EXE 规则；
  - 每平台至少使用一个真机或脱敏安装样本验证，覆盖多盘、损坏清单、跨来源去重、EXE 歧义确认、越界路径、来源超时与独立启停；
  - 发布 `game-library-scanner-v1.0.0` 并更新 `catalog` Release；
  - **后期可选**：P6（Agent `%ProgramData%\LegionRust\staging` 复验与无句柄继承的免 UAC 交接升级）、P7（申请 SignPath Foundation 或商业 Authenticode 代码签名）。

---

## 5. 给 GPT 执行前的前置输入清单（由仓库所有者提供）

在正式跑通 `WP-R4` / `WP-R5` 的 CI 发布前，仓库所有者只需提前确认以下 4 项常量（其余工程代码可先用占位常量和本地测试密钥完成开发与全量单测）：

1. GitHub 组织/用户名与两个仓库名：`OWNER/Legion-Rust`、`OWNER/legion-rust-plugins`；
2. 开源许可证定稿（如 GPL-3.0，含第三方声明清单）以生成 `LICENSE` 与 `THIRD-PARTY-NOTICES.md`；
3. 两对离线生成的 Ed25519 密钥：主程序 `release-key-1` 与插件仓库 `plugin-key-1`（公钥提交到 `crates/legion-trust`，私钥分别配置到两个仓库的受保护 GitHub Environment Secret）；
4. Inno Setup 固定 `AppId` GUID 与 MSVC CRT 策略（静态 CRT 或检测 VC++ Redistributable）。
