## 变更说明 / Summary

<!-- 请简述本次 PR 解决的问题或新增的功能，并关联对应 Issue（如 Closes #123） -->
<!-- Briefly describe what this PR changes and link any related issue (e.g., Closes #123) -->

## 变更类型 / Type of Change

- [ ] Bug 修复 / Bug fix
- [ ] 新功能 / New feature
- [ ] 新机型适配或 BIOS Quirks / Hardware support or BIOS quirk
- [ ] 重构或性能优化 / Refactor or performance improvement
- [ ] 文档更新 / Documentation update
- [ ] 构建、CI 或脚本 / Build, CI, or scripts

## 验证方式 / Verification

<!-- 请勾选并补充实际测试环境（如仅 Mock，或真机型号 + BIOS 版本） -->
<!-- Check applicable items and note your test environment (Mock only, or real model + BIOS) -->

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --locked --workspace --all-targets -- -D warnings`
- [ ] `cargo test --locked --workspace`
- [ ] 在 `--mock` 模式下手动验证 / Verified in `--mock` mode
- [ ] 若涉及游戏调度或桌面编辑器同步，已运行 `.\apps\legion-agent\tests\mock_scheduler.ps1 -DesktopEditor`
- [ ] 若涉及真机验证，请填写机型与 BIOS / Real hardware tested (Model & BIOS): `N/A`

## 架构与安全红线自检 / Safety & Architecture Checklist

- [ ] **独显按需采样 / On-demand dGPU polling**：未在非「性能总览 / 显卡与显示」页面或后台/休眠状态下引入 NVAPI / dGPU 轮询
- [ ] **硬件写入安全 / Hardware write safety**：所有真机写入路径均经过驱动健康、供电条件、冲突服务与固件范围校验，且未绕过手动优先原则
- [ ] **UI 稳定性 / UI stability**（如修改 `crates/legion-ui`）：遵循 [crates/legion-ui/AGENTS.md](https://github.com/wxz0/Legion_Rust/blob/main/crates/legion-ui/AGENTS.md)（列表原地差分更新、点击回调不直接调用同步 `MessageBoxW`）
- [ ] **依赖与许可 / Dependencies & License**：未擅自更改锁定的 `slint` / `slint-build` 版本；如增删依赖，已确认兼容 `GPL-3.0-only` 并核对 [THIRD-PARTY-NOTICES.md](https://github.com/wxz0/Legion_Rust/blob/main/THIRD-PARTY-NOTICES.md)
- [ ] **文档同步 / Documentation**：如变更 CLI、架构、Quirks 或插件接口，已同步更新对应文档
