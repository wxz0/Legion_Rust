# 构建、打包与签名发布

本文档说明 Legion Rust 的本地发版构建、Inno Setup 安装包制作、Ed25519 签名校验以及 GitHub Actions 自动发布流程。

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
2. **安装包验证**：执行 `./scripts/build.ps1` 与 `./scripts/package.ps1` 验证安装包可正常构建。

> 官方插件仓库的独立打包与验签流程见 [legion-rust-plugins](https://github.com/wxz0/legion-rust-plugins)。主仓库仅维护宿主、SDK 和插件安装校验逻辑。
