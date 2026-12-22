# Build, Packaging, Signing & Release (Maintainer Guide)

[简体中文](../../maintainers/release-and-signing.md) | **English**

This document is for repository maintainers and covers static-CRT release builds, Inno Setup installer packaging, separated Ed25519 signing/verification, and multi-source release distribution across GitHub Releases, Gitee, and Cloudflare R2.

> [!NOTE]
> **Contributors submitting pull requests do NOT need signing keys or mirror credentials.** For local development and PR checks, see the [Contributing Guide](../CONTRIBUTING.md) and [Testing Guide](../dev/testing.md).

---

## 1. Standard Build Directories

- **Development / Debug**: reuse `target/debug/`.
- **Release verification**: reuse `target/release/`.
- **Release scripts**: `scripts/build.ps1`, `scripts/package.ps1`, and `scripts/release.ps1` use `target/x86_64-pc-windows-msvc/release/` and `target/dist/`.
- Before compiling, ensure no `LegionAgent.exe`, `LegionUI.exe`, or `LegionCLI.exe` process is locking output binaries.

---

## 2. Local Packaging Steps

1. **Build static-CRT Release binaries**:
   ```powershell
   ./scripts/build.ps1
   ```
   Compiles with `--locked --release --target x86_64-pc-windows-msvc` and `-C target-feature=+crt-static` into `target/x86_64-pc-windows-msvc/release/`.
2. **Collect third-party notices and build the Inno Setup installer**:
   ```powershell
   ./scripts/package.ps1
   # For public releases (requires final root LICENSE):
   ./scripts/package.ps1 -PublicRelease
   ```
   Runs `scripts/collect-notices.ps1` and compiles `installer/legion.iss` with Inno Setup 6 (`ISCC.exe`) into `target/dist/Legion-Setup.exe`.
3. **Generate update manifest, Ed25519 signature, and checksums**:
   ```powershell
   ./scripts/release.ps1 -Tag v0.1.7 -Repository <owner>/<repo>
   # Add -Publish to create a draft Release, re-download & verify SHA-256, then publish:
   ./scripts/release.ps1 -Tag v0.1.7 -Repository <owner>/<repo> -Publish
   ```

---

## 3. Dual Ed25519 Key Separation & Release Gates

Legion Rust enforces two strictly distinct Ed25519 key pairs:

| Variable / Secret | Format | Purpose |
| --- | --- | --- |
| `LEGION_RELEASE_PUBLIC_KEY` | 64-char hex (32-byte raw pubkey) | Embedded in binaries to verify `update.json` / `update.sig` |
| `LEGION_PLUGIN_PUBLIC_KEY` | 64-char hex (32-byte raw pubkey) | Embedded in binaries to verify official plugin catalog and packages (must differ from release key) |
| `LEGION_RELEASE_SIGNING_KEY` | PEM private key (protected `release` env only) | Signs `update.json` in CI release workflow (**never committed to git**) |

`scripts/release.ps1` and `.github/workflows/release.yml` enforce:
1. Git tag must match `legion-desktop`'s Cargo version (`vX.Y.Z`, stable 3-part semver).
2. Both Ed25519 public keys are valid and distinct, and the signing key derives the exact `LEGION_RELEASE_PUBLIC_KEY` bytes.
3. OpenSSL signs `update.json` into a 64-byte `update.sig`, verifies it immediately, and generates `SHA256SUMS.txt`.
4. With `-Publish`, assets upload to a Draft Release first and are re-downloaded and SHA-256 verified before toggling public (`--draft=false --latest`).

---

## 4. CI Quality Gates

`.github/workflows/ci.yml` runs two jobs on `windows-2025` for every push and PR:
1. **Rust & script checks**: `scripts/test-release-mirrors.ps1`, `cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo test --locked --workspace`, plus host plugin discovery regression against the official scanner fixture from [wxz0/legion-rust-plugins](https://github.com/wxz0/legion-rust-plugins).
2. **Installer verification**: runs `./scripts/build.ps1` and `./scripts/package.ps1` using verification public keys only (no private signing key).

---

## 5. Multi-Source Distribution (GitHub, Gitee & Cloudflare R2)

- Pushing a release tag publishes to GitHub Releases first, then mirrors in parallel to Gitee and Cloudflare R2 via `scripts/sync-published-release.ps1` with SHA-256 download/upload verification and retries.
- Clients choose their preferred update source based on Windows locale (`-CN` tries Gitee → R2 → GitHub; other locales try GitHub → R2 → Gitee). Override during debugging via `LEGION_UPDATE_SOURCE=github|gitee|r2`. All mirrors share the exact same Ed25519 signatures and SHA-256 checks.
- For full Actions variable/secret names and manual backfill parameters (`Mirror published releases to Gitee and R2`), see the complete Chinese maintainer reference in [docs/maintainers/release-and-signing.md](../../maintainers/release-and-signing.md).
