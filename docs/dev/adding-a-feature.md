# 如何新增一个硬件控制项（跨层开发实战指南）

**简体中文** | [English](../en/dev/adding-a-feature.md)

Legion Rust 采用严格的**分层 Workspace 架构**（3 个可执行程序 + 12 个库）。本文档以「新增一个典型的硬件开关或控制项」（例如一个外设开关、电源策略或显示选项）为例，串联从底层硬件抽象到桌面 UI 与 CLI 的完整修改链路，帮助你快速定位该改哪些文件，并避开常见架构红线。

> 开始编码前，建议先速览 [软件架构概览](../architecture/overview.md) 与 [贡献指南](../../CONTRIBUTING.md)。

---

## 1. 全链路数据流一览

```mermaid
flowchart LR
    COMMON["1. legion-common<br/>状态模型 / 动作枚举 / 校验"] --> HAL["2. legion-hal<br/>Hardware trait / 真实后端 / MockHardware"]
    HAL --> DEVICE["3. legion-device<br/>动态能力探测 / Quirks 屏蔽"]
    DEVICE --> PROTO["4. legion-protocol<br/>Call / Outcome / 能力适配"]
    PROTO --> SERVICE["5. legion-service<br/>仲裁 / 安全前提 / 快照广播"]
    SERVICE --> APP["6. legion-app<br/>Client 方法 / 脱敏诊断"]
    APP --> CLI["7a. legion-cli<br/>子命令"]
    APP --> UI["7b. legion-ui<br/>Slint model & page / bindings"]
```

---

## 2. 分层改动清单（按推荐实现顺序）

### 第 1 步：`crates/legion-common`（领域模型与共享校验）
- **关键文件**：`crates/legion-common/src/lib.rs`
- **做什么**：
  1. 在 `Snapshot` 或 `AdvancedState` 中补充新状态的只读字段（建议使用 `Option<T>`，当硬件不支持或未探测到时返回 `None`，前端据此隐藏或禁用控件）；
  2. 在 `AdvancedAction` 枚举中新增对应控制动作（如仅属于某个控制分类，注意同步维护其分类辅助方法，如 `is_peripheral_lock()`、`is_display_extension()`、`is_power_setting()`）；
  3. 如有数值范围、步长或格式约束，把纯函数校验器写在 `legion-common`，供服务层、CLI 与插件层复用。
- **不变量**：`legion-common` 不依赖 Windows API 或异步运行时，保持纯数据结构与零副作用校验。

### 第 2 步：`crates/legion-hal`（硬件后端 + `MockHardware`）
- **关键文件**：`crates/legion-hal/src/lib.rs`、`crates/legion-hal/src/backends/`
- **做什么**：
  1. **先补 `MockHardware`**：在 `MockHardware`（`crates/legion-hal/src/lib.rs`）中维护该能力的内存默认值，并在 `Hardware::apply_advanced` 中处理新动作。这样在还没写真机后端前，整个 IPC、CLI 和 UI 就可以在 `--mock` 模式下完整联调；
  2. **再补真实后端**：在 `crates/legion-hal/src/backends/` 对应通道（WMI / `EnergyDrv` / HID / Win32 / NVAPI）实现读写方法，**写入后尽量回读确认**；
  3. **严禁引入自研内核驱动**，优先复用官方签名 WMI / `EnergyDrv` / HID / Win32 接口。
- **红线检查**：如涉及 NVIDIA 独显，切勿在初始化或常规 `refresh()` 中无条件加载 NVAPI，必须遵守按需采样订阅机制。

### 第 3 步：`crates/legion-device`（动态探测与 BIOS Quirks）
- **关键文件**：`crates/legion-device/src/hardware.rs`、`detection.rs`、`quirks.rs`、`features/`
- **做什么**：
  1. 在 `WindowsHardware` 中接入新能力的动态探测（探测失败时优雅降级为 `None`，不影响其他能力初始化）；
  2. 若不同代际联想机型存在多版本接口（例如 V1 / V2 WMI），在 `features/` 中按优先级回退；
  3. 若该功能可能因特定 BIOS 固件缺陷需要屏蔽，检查 `quirks.rs` 的 `disable_features` 白名单，并在 [BIOS 兼容规则](../hardware/quirks.md) 同步说明。

### 第 4 步：`crates/legion-protocol`（版本化 IPC 协议与兼容适配）
- **关键文件**：`crates/legion-protocol/src/lib.rs`
- **做什么**：
  1. 若复用 `Call::ApplyAdvanced(AdvancedAction)`，通常只需确认协议序列化与 `adapt_state` / `supports_rule_with_overclock` 对旧版客户端能力的过滤规则正确；
  2. 若需要独立请求语义（如专用的刷新或配置替换），在 `Call` / `Outcome` 中新增变体，并遵守帧大小限制；
  3. 为新增变体补充序列化/反序列化与 `adapt_state` 单元测试。

### 第 5 步：`crates/legion-service`（业务编排与写入安全门禁）
- **关键文件**：`crates/legion-service/src/lib.rs`、`arbitration.rs`、`automation.rs`
- **做什么**：
  1. 在 `LegionService<H>` 的命令处理路径中接入新动作，确保通过以下安全门禁：
     - **驱动健康与能力存在**；
     - **供电条件**（如功耗墙/超频/特定电源项需接通 AC）；
     - **联想冲突服务检测**（检测到 Vantage / Legion Zone / Legion Space 抢占时安全拦截）；
     - **手动控制优先**（通过 `Arbiter` 与 `ControlOrigin` 区分手动、自动化与插件来源）。
  2. 执行成功后通过 `watch::Sender<Snapshot>` 发布最新快照，确保所有订阅中的 UI / CLI 实时刷新；
  3. 如该能力适合接入通用自动化规则或游戏自动调度，按需扩展 `automation.rs` 或 `game_scheduler/`。

### 第 6 步：`crates/legion-app`（客户端封装与脱敏诊断）
- **关键文件**：`crates/legion-app/src/lib.rs`、`crates/legion-app/src/diagnose.rs`
- **做什么**：
  1. 在 `Client` 上提供清晰的异步封装方法，供 `LegionUI` 与 `LegionCLI` 共同调用；
  2. 若新功能依赖特定固件探测结果或开关状态，在 `diagnose.rs` 的脱敏诊断报告中暴露对应能力摘要（**严禁输出用户名、本机序列号或敏感路径**）。

### 第 7 步：接入客户端（CLI 与桌面 UI）

#### 7a. `apps/legion-cli`（命令行入口）
- **关键文件**：`apps/legion-cli/src/main.rs`
- 新增子命令与参数解析，保持输出为结构化 JSON，并同步更新 [LegionCLI 命令参考](../guide/cli.md)。

#### 7b. `crates/legion-ui`（Slint 桌面界面）
- **关键文件**：`crates/legion-ui/ui/model.slint`、`ui/pages/*.slint`、`src/bindings.rs`、`src/window.rs`、`src/tests.rs`
- **务必先读**：[crates/legion-ui/AGENTS.md](../../crates/legion-ui/AGENTS.md) 与 [桌面 UI 踩坑与防回归记录](../ui/pitfalls.md)。
- **核心注意点**：
  1. 在 `model.slint` 的 `Device` global 中新增属性与回调；仅在硬件支持时展示控件；
  2. 在 `bindings.rs` 将 `Snapshot` 映射到 `Device`——如涉及列表模型，**必须使用 `sync_model` 原地差分更新**，禁止每次 `ModelRc::new(VecModel::from(...))` 整表替换导致闪烁；
  3. 如需二次确认，优先使用 Slint 行内确认，严禁在点击回调里直接同步弹 Win32 `MessageBoxW`；
  4. 如新增了页面路由，务必检查 `window.rs` 中的 `page_demand`：**只有 `Page::Dashboard` 和 `Page::Gpu` 允许请求独显采样**；
  5. 在 `crates/legion-ui/src/tests.rs` 使用 `i_slint_backend_testing::init_no_event_loop()` 补充离线 UI 回归测试。

---

## 3. 提交前自检清单

完成跨层接入后，按 [测试与回归验证指南](testing.md) 执行全套检查：

1. `cargo fmt --all -- --check`
2. `cargo clippy --locked --workspace --all-targets -- -D warnings`
3. `cargo test --locked --workspace`
4. 启动 `legion-agent --mock` + `legion-desktop --mock` / `legion-cli --mock` 手动走一遍端到端流程；
5. 如涉及 CLI、Quirks、自动化或插件契约变动，同步更新 `docs/` 下对应文档。
