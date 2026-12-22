# 构建、打包与签名发布

**简体中文** | [English](../en/maintainers/release-and-signing.md)

本文档面向仓库维护者，说明 Legion Rust 的本地发版构建、Inno Setup 安装包制作、Ed25519 双密钥签名校验以及 GitHub / Gitee / Cloudflare R2 多源自动发布流程。

> [!NOTE]
> **普通代码贡献者无需配置签名私钥或镜像凭据**：日常开发、提交 PR 与本地调试请直接查阅 [贡献指南](../../CONTRIBUTING.md) 与 [测试与回归验证指南](../dev/testing.md)。

## 1. 构建目录与环境约定

- **开发/调试构建**：复用默认 `target/debug/`。
- **Release 验证**：复用默认 `target/release/`。
- **发版脚本专用目录**：执行 `scripts/build.ps1`、`scripts/package.ps1`、`scripts/release.ps1` 时使用 `target/x86_64-pc-windows-msvc/release/` 与 `target/dist/`。
- 编译前请先确认 `LegionAgent.exe`、`LegionUI.exe`、`LegionCLI.exe` 未在运行，避免 Windows 文件锁导致覆盖失败。

## 2. 本地打包步骤

### 步骤 1：编译静态 CRT Release 二进制
```powershell
./scripts/build.ps1
```
- 使用 `--locked --release --target x86_64-pc-windows-msvc` 并开启 `-C target-feature=+crt-static`，减少目标机器对 VC++ 运行库的依赖。
- 产物位于 `target/x86_64-pc-windows-msvc/release/`（`LegionAgent.exe`、`LegionUI.exe`、`LegionCLI.exe`）。

### 步骤 2：收集第三方许可并生成安装包
```powershell
./scripts/package.ps1
# 公开正式版请附加 -PublicRelease（强制要求仓库根存在最终 LICENSE）：
./scripts/package.ps1 -PublicRelease
```
- 自动调用 `scripts/collect-notices.ps1` 生成第三方许可声明目录。
- 调用 Inno Setup 6（`ISCC.exe`）编译 `installer/legion.iss`，输出 `target/dist/Legion-Setup.exe`。

### 步骤 3：生成更新清单、Ed25519 签名与校验和
```powershell
./scripts/release.ps1 -Tag v0.1.1 -Repository <owner>/<repo>
# 附加 -Publish 可自动创建草稿 Release、回下载核对 SHA256 后再公开：
./scripts/release.ps1 -Tag v0.1.1 -Repository <owner>/<repo> -Publish
```

## 3. 双密钥分离与安全校验机制

Legion Rust 强制区分**应用发布签名**与**官方插件签名**两套独立 Ed25519 密钥对：

| 变量 / Secret | 类型 | 用途 |
| --- | --- | --- |
| `LEGION_RELEASE_PUBLIC_KEY` | 64 位十六进制（32 字节原始公钥） | 嵌入二进制，用于验签 `update.json` / `update.sig` |
| `LEGION_PLUGIN_PUBLIC_KEY` | 64 位十六进制（32 字节原始公钥） | 嵌入二进制，用于验签官方插件目录与插件包（必须与 Release 公钥不同） |
| `LEGION_RELEASE_SIGNING_KEY` | PEM 私钥（仅存于受保护 `release` 环境） | 在发布流水线中对 `update.json` 签名，**严禁提交到仓库** |

`scripts/release.ps1` 与 `.github/workflows/release.yml` 会强制执行以下门禁：
1. Git Tag 必须与 `legion-desktop` 的 Cargo 版本精确匹配（如 `v0.1.1`），且为纯三段稳定版本号。
2. 两个 Ed25519 公钥均合法且互不相同；签名私钥推导出的公钥必须与 `LEGION_RELEASE_PUBLIC_KEY` 字节完全一致。
3. 使用 OpenSSL 对 `update.json` 生成 64 字节 `update.sig` 并立即验签，随后生成 `SHA256SUMS.txt`。
4. 开启 `-Publish` 时先以 Draft 创建 GitHub Release，完整回下载所有附件逐一比对 SHA-256 哈希一致后，才切换为公开发布（`--draft=false --latest`）。

## 4. CI 质量门禁

`.github/workflows/ci.yml` 在每次 Push 和 PR 上运行两个任务（`windows-2025`）：
1. **Rust 质量检查**：`cargo fmt --all -- --check`、`cargo clippy --locked --workspace --all-targets -- -D warnings`、`cargo test --locked --workspace`。
2. **安装包验证**：执行 `./scripts/build.ps1` 与 `./scripts/package.ps1` 验证安装包可正常构建。推送至 `main` 后，Windows CI 会在 Artifacts 中保留 7 天的 `Legion-Windows-x64-test-*` 测试包。构建只使用仓库变量中的两把验签公钥，不读取签名私钥。测试包不会覆盖已发布的同版本安装包。

> 官方插件仓库的独立打包与验签流程见 [legion-rust-plugins](https://github.com/wxz0/legion-rust-plugins)。主仓库仅维护宿主、SDK 和插件安装校验逻辑。

## 5. GitHub、Gitee 与 Cloudflare R2 发布

推送主程序 `vX.Y.Z` 或插件 `<id>-vX.Y.Z` 标签后，工作流先签名并发布 GitHub Release，成功后并行启动 Gitee 与 R2 两项任务。缺少某一端的凭据或该端超时只会影响对应任务。两端都用 `scripts/sync-published-release.ps1` 下载正式附件，对照 GitHub 的 SHA-256 校验后再上传并回读校验。下载或镜像失败时，脚本最多尝试三次。

客户端按照 Windows 区域设置选择首选更新源。区域名以 `-CN` 结尾时依次尝试 Gitee、R2、GitHub，其他区域依次尝试 GitHub、R2、Gitee。调试时可以设置 `LEGION_UPDATE_SOURCE=github`、`gitee` 或 `r2` 指定首选源。三个源共用同一套签名文件和校验规则。

### Actions 变量与 Secrets

| 变量 / Secret | 用途 |
| --- | --- |
| `GITEE_REPOSITORY` | 主程序 Gitee 仓库，默认使用 `cxzwn/Legion_Rust` |
| `GITEE_PLUGIN_REPOSITORY` | 官方插件 Gitee 仓库，默认使用 `cxzwn/legion-rust-plugins` |
| `GITEE_TOKEN` | 具备对应 Gitee 仓库 Release 写入权限的 Personal Access Token |
| `R2_BUCKET` | Cloudflare R2 存储桶，默认使用 `legion-releases` |
| `R2_PUBLIC_BASE_URL` | R2 公共下载域名，默认使用 `https://lrdownload.ccxzwnn.cv` |
| `R2_ACCOUNT_ID` | Cloudflare 账户 ID，作为 Actions Secret 配置 |
| `R2_ACCESS_KEY_ID` | R2 S3 API Access Key，作为 Actions Secret 配置 |
| `R2_SECRET_ACCESS_KEY` | R2 S3 API Secret，作为 Actions Secret 配置 |
| `LEGION_HOST_DISPATCH_TOKEN` | 可选，插件仓库即时通知主仓库的 GitHub Secret，授权范围限于主仓库，Contents 读写 |

两个仓库均需设置 `GITEE_TOKEN`。三个 R2 Secret 仅配置在主仓库，需对无指定部署环境的镜像任务可用。主程序正式发布仍需使用允许部署到 `release` 环境的版本标签。若插件仓库或其 `plugins-release` 环境未配置通知令牌，通知任务会提示改由主仓库定时同步。实际上传结果请查看主仓库的 **Mirror published releases to Gitee and R2**。

R2 的公共域名需绑定存储桶并允许公开读取。主程序对象位于 `releases/`，插件对象位于 `plugins/releases/`。固定版本缓存一年，`latest` 与 `catalog` 缓存 60 秒。插件包校验通过后才上传 `catalog.sig` 和 `catalog.json`。

先推送主仓库再推送插件仓库。主仓库 `main` 上修改镜像工作流、共用同步脚本或 R2 上传脚本时，会自动把现有正式插件包和目录同步到 R2。普通代码推送不创建正式版本。主仓库计划在每小时第 17 和 47 分钟比对 GitHub 和 R2 的目录与签名，发现缺失或不一致时补传正式插件包和目录。该检查无需跨仓库令牌，不会重签或重发版本。

### 补传已发布的附件

在主仓库 Actions 中选择 **Mirror published releases to Gitee and R2**，从 `main` 手动运行。此流程会把已发布文件补传到 Gitee 和 R2，不使用签名私钥，不改动 GitHub 标签和发行版。

| `tag` 参数 | 同步内容 |
| --- | --- |
| `all` | 最新主程序和整个插件库，两项任务独立运行 |
| `v0.1.4` 等稳定版标签 | 指定主程序版本，只有 GitHub 最新稳定版才更新 R2 的 `latest` |
| `plugins` | 所有正式插件包及目录 |
| `game-library-scanner-v1.0.0` 等插件标签 | 指定插件版本及当前目录和签名 |
| `catalog` | 官方插件目录和签名 |

同步脚本会回下载 Gitee 文件并检查 SHA-256。网络中断后可重试同一标签。已匹配的附件会跳过，正式版本的同名附件不一致时会停止。仅滚动更新的 `catalog` 允许替换内容。同步既有安装包不会改变其中的客户端代码。

主程序、插件包和目录的每个附件允许上传 1 小时，慢速传输不会因速度过低提前中止。回下载校验的操作超时也为 1 小时。建立连接仍限 20 秒，查询发行版等 API 操作仍限 45 秒。手动补传时，主程序和插件库各自的任务上限为 6 小时。
