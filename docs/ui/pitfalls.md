# Legion Rust 桌面 UI 踩坑与防回归记录

本文档记录 `crates/legion-ui`（Slint 1.19 + winit 0.30 + Windows 桌面端）在开发和迭代过程中实际遇到并修复过的典型 UI 问题，说明触发链路、根因、推荐写法与对应回归测试，供后续开发与排查参考。

---

## 案例 1：切页重进或点击插件开关导致界面闪烁、上下跳动与动画打断

### 现象
1. **游戏调度页（已于 `95c29f7` 修复）**：切出再切回「游戏自动调度」页时，页面会短暂闪现加载态与 `busy` 置灰。
2. **插件与扩展页（本地插件 / 已安装插件开关）**：点击「允许本地未签名插件」或启用/停用插件时，下方卡片整体向下跳动一下再弹回，周围按钮/开关短暂变灰，且开关滑动动画被打断直接跳变；切出再切回插件页也会再次闪动。

### 根因链路
该问题通常由 **4 个因素叠加** 引发：

1. **条件渲染状态文本短时插行/撤行**：
   - Slint 侧使用 `if Device.local-status != "": Detail { ... }`（或 `Device.registry-status`）。
   - 点击毫秒级本地 IPC 开关时，后台任务开始瞬间写入 `"正在保存侧载设置…"` 插入一整行文本把下方内容往下顶，完成后又立刻清空为 `""` 弹回原位。
2. **不必要的全局/跨卡片 `busy` 闪灰 + 100ms 轮询延迟**：
   - `Controls::start` 对所有操作一律把 `local-busy` / `registry-busy` 设为 `true`，且结果仅在 100ms `Timer` 周期内被 `poll()` 消费，导致界面固定闪暗 ~100ms 再恢复。
   - 「已安装插件」的开关又额外绑定了 `!Device.local-busy`，造成操作本地插件时上方卡片跟着一起闪灰。
3. **无条件整表替换 `VecModel`（包含嵌套的插件卡片与控件模型）**：
   - 后台返回完整列表后，前端每次都执行 `device.set_local_items(ModelRc::new(VecModel::from(items)))`，或 `sync_plugin_ui` 每次都重建 `slot_*_sections` 与 `active_plugin_view.controls`。
   - 在 Slint 中，替换整个 `ModelRc` 实例会销毁并重建 `for item in ...` 下的所有子组件，打断 `ToggleSwitch` 的 `130ms` 平滑过渡动画并丢失焦点/hover 态。
   - 启用带扩展页的插件时，`Output::Local` 返回会替换一次模型，紧接着 Agent 推送新 `Snapshot` 触发 `refresh_action_links()` 又整表替换第二次。
4. **全局 `Device.busy` 0ms 立即置灰 + 100ms 轮询延迟**：
   - `window.rs` 中 `submitter()` 曾对所有命令（包括首页/电池页/插件页的毫秒级开关）在点击瞬间立刻设 `Device.busy = true`，而 `apply_commands()` 返回 `CommandFinished` 后未主动唤醒主循环，需等待下一次 100ms `Timer`，导致整页所有控件集体闪灰 ~100ms。
5. **切回页面无条件重读**：
   - `Controls::poll` 每次检测到 `in_library && !was_in_library` 都会无条件重新发起 `Job::Settings` 和 `Job::Local(Status)`，没有判断当前连接是否已经加载过。

### 正确做法
- **列表与嵌套控件原地差分更新**：使用 [`bindings::sync_model`](../../crates/legion-ui/src/bindings.rs) 及 `sync_sections_model` / `sync_section_in_place` 复用已有 `VecModel`（含插件卡片内层的 `controls` 和下拉框 `options`），内容未变时不写，仅变更行调用 `set_row_data`，末尾按需 `push` / `remove`。
- **防并发门闩与延迟视觉 `busy` 分离**：在 [`window.rs`](../../crates/legion-ui/src/window.rs) 中通过 `CommandGate` 立刻阻止并发重复提交，仅当命令耗时超过 `180ms` 仍未完成时才置 `Device.busy = true`；同时在 `send_event` 后立即调用 `slint::invoke_from_event_loop` 唤醒主线程消费事件，消除 100ms 轮询延迟。
- **区分瞬时操作与耗时操作**：在 [`release_controls.rs`](../../crates/legion-ui/src/release_controls.rs) 中区分 `Feedback::Quiet` 与 `Feedback::Busy`：
  - 开关、启用/停用、卸载、扫描来源勾选等快速本地 IPC 走 `Feedback::Quiet`（不插临时进度文案、不闪 `busy`，失败时才显示错误）；
  - 下载、目录拉取、扫描、导入、真实模式下的系统授权确认弹窗等耗时/交互操作走 `Feedback::Busy`。
  - 「允许本地未签名插件」等可安全回滚的受控开关采用即时乐观更新，后台返回错误时自动回滚状态。
- **切页按已加载状态跳过重读**：游戏调度页按 `revision` 与 `stale` 跳过重读；插件页在 `Controls` 中维护 `loaded_local` / `loaded_settings`（断线时重置），已加载后切回页面不再重复拉取，用户可按需点击「重新读取」手动刷新。
- **后台完成后即时唤醒主循环**：工作线程发送结果后调用 `slint::invoke_from_event_loop` 立即触发 `drain()`，消除 100ms 定时器带来的中间态停留。

### 回归测试
- `crates/legion-ui/src/game_scheduler_editor/tests.rs`：`editor_fetches_on_demand_and_conflict_preserves_draft_until_reload`
- `crates/legion-ui/src/release_controls.rs`：
  - `apply_local_plugins_reuses_vec_model_instances_in_place`
  - `reentering_plugins_page_after_initial_load_does_not_refetch_or_flicker`
  - `local_allow_rollback_restores_switch_on_backend_error`

---

## 案例 2：Slint 点击回调内同步调用 Win32 `MessageBoxW` 导致界面卡死

### 现象
点击「卸载插件」按钮后，整个 `LegionUI` 窗口无响应卡死，有时甚至看不到系统确认弹窗。

### 根因
在 Slint `TouchArea::clicked`（指针事件分发栈）内部直接同步调用 `MessageBoxW` 会开启嵌套 Win32 模态消息循环，与 `winit 0.30` 的事件分发机制冲突造成事件循环重入死锁/卡死。

### 正确做法
1. **首选 Slint 行内二次确认**：如 `PluginsPage` 中的 `confirm-uninstall-id` / `confirm-local-remove-id`，点击「卸载」后原地切换为「确认卸载 / 取消」，完全不离开 Slint 渲染与事件循环。
2. **确需系统弹窗时延迟弹出**：统一通过 [`release_controls::confirm_deferred`](../../crates/legion-ui/src/release_controls.rs) 使用 `slint::Timer::single_shot(Duration::ZERO, ...)` 将 `MessageBoxW` 推迟到当前点击事件结束后的下一个事件循环，并附带 `MB_APPLMODAL | MB_SETFOREGROUND`。

### 回归测试
- `crates/legion-ui/src/tests.rs`：`discovery_plugin_slot_lives_in_game_scheduler_and_hides_when_disabled`

---

## 案例 3：`ToggleRow` 在无头 UI 测试中点击未生效

### 现象
使用 `i_slint_backend_testing::ElementHandle::find_by_accessible_label(&window, "某开关")` 并模拟点击时，开关回调函数未被触发。

### 根因
`ToggleRow` 内部同时包含标题 `Text` 和右侧 `ToggleSwitch`，二者的可访问标签均为同一标题文本，直接 `.next()` 会优先命中不可点击的 `Text` 元素。

### 正确做法
查找开关元素时显式过滤角色：
```rust
ElementHandle::find_by_accessible_label(&window, "电池养护开关")
    .find(|el| el.accessible_role() == Some(AccessibleRole::Switch))
    .unwrap()
    .mock_single_click(PointerEventButton::Left);
```

### 回归测试
- `crates/legion-ui/src/tests.rs`：`plugin_ui_sidebar_and_page_slots_appear_dispatch_and_fallback_when_disabled`、`peripheral_locks_keep_keyboard_page_visible_and_wait_for_device_readback`

---

## 案例 4：页面路由与独显按需采样边界

### 风险
新增侧边栏页面（如动态插件扩展页 `Page::PluginView`）或调整 `window::page_demand` 映射时，如果落入错误分支请求了 `Demand::Dashboard`，会在非首页/非显卡页误唤醒休眠独显（违反项目核心功耗红线）。

### 正确做法
- 仅 `Page::Dashboard` 和 `Page::Gpu` 返回 `Demand::Dashboard`。
- `Page::Battery` / `Page::Keyboard` 保持 `Demand::Passive`；`Page::PluginView` / `Page::Plugins` 保持 `Demand::State`。
- 当活跃插件被停用或连接断开导致当前 `Page::PluginView` 失效时，自动回退到 `Page::Dashboard` 并清空活动插件视图状态。
