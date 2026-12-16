# 游戏库扫描插件实施计划

## 1. 产品范围

提供一个可下载安装的「游戏库扫描」Lua 插件。首版在同一个插件内支持 Steam、Epic Games Store、EA app、Ubisoft Connect（Uplay）及玩家自选目录。用户只需下载和启用一次，平台和自选目录在插件设置中分别选择。以后可随同一个插件版本增加 GOG、Battle.net 等来源。

Agent 内置的安装库扫描只读 Windows `GameConfigStore`。启用插件后，「游戏自动调度 → 扫描游戏」会汇总 Windows 记录和插件候选。用户确认候选并点击「导入 → 应用配置」后，候选才成为游戏档案。运行中进程识别继续使用现有调度逻辑。停用或卸载插件只撤销后续扫描，已导入的档案仍可用于调度。 [游戏自动调度计划](game_auto_scheduler_plan.md)

## 2. 下载、授权和扫描流程

1. **下载插件**。在现有「插件」页提供一张「游戏库扫描」卡片，显示发布者、版本和支持的平台。用户从官方插件目录下载一个包。下载宿主校验发布签名和文件哈希，安装后保持停用。
2. **选择来源并授权**。启用前展示可选平台和自选目录、所选来源会读取的注册表项及文件、扫描时机和结果用途。用户可以先选 Steam，也可以同时选多个平台。已授权的平台清单发现新库时，先展示实际路径，获准后才枚举该库或读取其中的清单。拒绝某个路径时继续处理其他来源。
3. **管理自己的游戏库**。插件设置提供「添加游戏库目录」。每次通过目录选择器添加一个路径，支持多个盘上的游戏库。显示已添加路径，允许单独停用或移除。路径与来源授权按 Windows 用户保存在本机插件配置中。玩家自建游戏库与平台安装库可同时扫描。
4. **扫描与导入**。默认点「扫描游戏」才运行。用户可另行开启「打开添加游戏时自动扫描」，只处理已授权来源。结果显示游戏名、来源和目标 EXE，供用户确认后导入。下载、安装、登录、Agent 启动和热重载都不触发扫描。
5. **更新与撤销**。包只声明可能需要的权限。Agent 逐次检查用户实际授权。新版扩展读取范围时重新确认。关闭某个来源或移除目录只停止对应范围，关闭整个插件则停止全部插件扫描。丢弃正在扫描的已撤销范围结果。

启用提示示例「游戏库扫描将读取你选中的平台安装记录，并检查授权的游戏库目录内的 EXE。仅在你点击『扫描游戏』时运行，结果仅在本机显示。」开启自动扫描时，提示改为用户选择的触发时机。

## 3. 插件内的扫描来源

| 来源 | 读取范围 | 识别规则 |
| --- | --- | --- |
| Steam | Steam 安装位置的注册表项、`steamapps/libraryfolders.vdf`、已授权库中的 `appmanifest_*.acf` 及游戏安装目录。 | 解析 App ID、`StateFlags`、`installdir`，覆盖多盘及新旧库文件格式。用 App ID 匹配已知实际游戏 EXE。`594650` 对应《猎杀：对决》的 `bin\win_x64\HuntGame.exe`。其他游戏仅在能唯一确认时自动选中。 [Playnite Steam 本地读取器](https://github.com/JosefNemec/PlayniteExtensions/blob/master/source/Libraries/SteamLibrary/Services/SteamLocalService.cs) |
| Epic Games Store | `%PROGRAMDATA%\Epic\EpicGamesLauncher\Data\Manifests\*.item` 和已授权的游戏目录。 | 从 `AppName`、`DisplayName`、`InstallLocation` 等字段识别已安装游戏，跳过未完成安装、DLC 和工具。`LaunchExecutable` 只作匹配线索。该字段指向启动器或中转进程时，按游戏规则匹配或提示用户确认。 [Legendary 清单读取器](https://github.com/legendary-gl/legendary/blob/master/legendary/lfs/egl.py) · [清单字段](https://github.com/legendary-gl/legendary/blob/master/legendary/models/egl.py) |
| EA app | 从用户确认的 EA 游戏安装库读取，优先检查各游戏的 `__Installer\installerdata.xml`。目录选择器可提示常见路径 `C:\Program Files\EA Games`，并支持其他盘。 | 从本地安装元数据提取游戏身份及 EXE 线索。用实际 EA app 安装样本验证布局和字段。记录缺失或 EXE 无法唯一确认时，提供手动选择。 [EA 安装帮助](https://help.ea.com/en/articles/orders-and-rewards/ea-app-game-download-installation-loading-not-working/) · [OpenBox 本地导入](https://openboxgl.github.io/integrations/import-sources/) |
| Ubisoft Connect（Uplay） | `HKLM\SOFTWARE\Ubisoft\Launcher\Installs\<id>` 的 `InstallDir`，覆盖 32 位及 64 位注册表视图，以及已授权的游戏目录。 | 按安装 ID 识别，结合目录和已验证的游戏规则匹配实际 EXE。无法确认时提示用户选择。 [Playnite Ubisoft 本地读取器](https://github.com/JosefNemec/PlayniteExtensions/blob/master/source/Libraries/UplayLibrary/UplayLibrary.cs) |
| 玩家自选目录 | 用户通过插件目录选择器添加并启用的本机路径。 | 在授权目录内按深度和条目限额查找 EXE，跳过安装、卸载和更新程序。存在多个可能的游戏 EXE 时，由用户确认。 |

表中的平台路径和字段用于实现与取样。每个平台交付前用真机或脱敏样本验证。格式变更或平台未安装时，给出对应来源的说明，继续返回其他来源的结果。

## 4. 实现边界与仓库接入

- **一个包与一个插件 ID**。包内的 Lua 代码分别维护平台定位、清单解析、安装状态和 EXE 匹配规则。自选目录由同一个插件读取本机配置。来源级启用状态属于插件设置。玩家不需要下载额外包来启用某个平台。
- **受限的宿主读取**。复用 `crates/legion-plugin` 的 Lua 执行预算。扫描入口只提供由 Rust 实现的通用只读操作，按当前交互用户权限执行。每次检查授权的注册表项、文件类型及规范化目录，拒绝越界路径、网络路径和重解析点。Lua `io`、`os`、网络、文件写入、进程启动和硬件控制保持关闭。
- **扫描任务与候选**。限制文件大小、枚举深度、条目数、耗时和结果数量。每个来源单独返回结果与错误。候选包含来源、平台游戏 ID（如有）、名称及 EXE。宿主按规范化的 EXE 完整路径合并重复结果并保留来源。导入前重新验证 EXE 位于仍获授权的本机范围中，已有档案优先。
- **Agent 和界面**。在 `crates/legion-service/src/game_scheduler/detection.rs` 汇总内置与插件候选，通过 `game_scheduler.discover_games` 返回并遵守 `MAX_FRAME`。旧请求默认返回 Windows 候选。现有 `include_steam` 请求在插件和 Steam 来源均已授权启用时可以接收兼容结果。新客户端通过能力声明接收其他插件候选和来源状态。复用 `crates/legion-ui/ui/pages/plugins.slint` 和现有游戏调度扫描入口。插件页可查看上次扫描时间、范围、候选数和错误摘要。
- **迁移内置 Steam**。把 `crates/legion-hal/src/backends/game_store/steam.rs` 的平台规则移到包内 Lua。待插件跑通现有扫描样本后移除内置 Steam 读取路径，保留 Windows 扫描、已有档案和当前会话。

## 5. 实施顺序与验收

| 阶段 | 交付 | 验收 |
| --- | --- | --- |
| 1. 扫描接口与 Steam 迁移 | 通用只读接口、来源授权、候选合并和本地测试包。 | 启用插件的 Steam 来源后，扫描得到本机 D 盘《猎杀：对决》的 `HuntGame.exe`。停用插件后只查 `GameConfigStore`，此前导入的档案照常调度。旧客户端请求可用。 |
| 2. 下载、授权与自选目录 | 接入插件页下载、验签、启停、授权提示和多个目录配置。 | 只需下载一个包。目录可添加和移除，重启后按用户保留。验证下载后不扫描、自动扫描需单独开启、拒绝授权、扫描中撤销授权和包校验失败。 |
| 3. 补齐平台来源 | 在同一插件包内补齐 Epic、EA app 和 Ubisoft Connect，发布首版。 | 每个平台至少校验一个实际安装样本。覆盖多盘、损坏清单、跨来源重复、EXE 歧义、越界目录、来源超时和独立启停。 |

每阶段通过工作区格式检查、严格 Clippy 和测试后保存本地 Git 提交。真机验收使用隔离构建目录和新版 Agent、UI。
