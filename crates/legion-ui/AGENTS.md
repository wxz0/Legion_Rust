# Legion UI — AGENTS.md

本文件适用于 `crates/legion-ui`（Slint 桌面控制界面）。修改本目录代码时，须在遵守根目录 `AGENTS.md` 的前提下同时遵守以下 UI 专项规范。详细事故背景与正反例见 `docs/ui/pitfalls.md`。

## 1. 列表模型原地差分更新（禁止无条件整表替换）

- 更新 `for item in Device.*` 绑定的列表模型时，**优先使用 `bindings::sync_model` 原地更新已有 `VecModel`**（仅对变更行调用 `set_row_data`、末尾 `push`/`remove`），避免反复调用 `ModelRc::new(VecModel::from(...))` 整表替换。
- 对嵌套模型（如 `PluginSectionItem.controls`、`PluginControlItem.options`）同样须原地复用内层 `VecModel`（见 `bindings::sync_sections_model` / `sync_section_in_place`），不要因为单个控件值变化而重建整张卡片或下拉框模型。
- 原因：在 Slint 中替换整个 `ModelRc` 实例会销毁并重建列表下全部子组件，导致 `ToggleSwitch` 过渡动画中断、焦点与 hover 状态丢失以及肉眼可见的闪烁。

## 2. 切页防重读与轻量操作防闪烁

- **切页不盲目重读**：已加载完成的页面/配置（如游戏调度编辑器按 `revision` 判重、插件页按 `loaded_local` / `loaded_settings` 标记）在切出再切回时**不得重复触发后台拉取与 `busy` 状态切换**；仅在首次加载、断线重连、数据过期或用户主动点击刷新时重新读取。
- **防并发门闩与视觉 `busy` 分离**：
  - 全局命令提交通道在 Rust 侧立即用 `CommandGate` 拦截并发重入，但**视觉 `Device.busy` 须延迟（如 180ms）再置 `true`**，防止 5~30ms 完成的开关/模式切换导致全页面控件集体闪灰。
  - 毫秒级本地切换操作（开关、启用/停用、来源勾选等）**不要**往 `if Device.*-status != ""` 条件渲染区域写入「正在保存… / 正在读取…」等短时提示文本，否则会造成下方卡片瞬间下移再弹回；仅在出错或真正耗时/等待人工确认（下载、扫描、导入、后台授权弹窗）时展示状态文本与 `busy`。
  - 互不相关的卡片禁止共用同一个 `busy` 信号，避免操作 A 卡片导致 B 卡片控件一起变灰闪烁。
  - 受控开关在确认可安全回滚时（如 `local-allow`）可做即时乐观更新，后台失败时自动回滚并提示错误。
- **后台结果即时回主线程**：跨线程异步任务完成后，优先通过 `slint::invoke_from_event_loop` 立即消费结果更新 UI，不要依赖 100ms 定时轮询造成明显滞后与中间态闪烁。

## 3. 禁止在 Slint 点击回调中同步弹出 Win32 模态框

- **严禁**在 Slint `TouchArea::clicked` / `activated` / `toggled` 回调中直接同步调用 `MessageBoxW`（winit 0.30 事件循环重入会导致整个窗口假死）。
- 破坏性或确认类操作**优先采用 Slint 行内二次确认**（如「卸载 → 确认卸载 / 取消」）；确需系统模态确认框时，必须通过 `confirm_deferred`（`slint::Timer::single_shot(Duration::ZERO, ...)`）延迟到下一事件循环再弹出。

## 4. 独显按需采样与窗口单实例约束

- 新增或调整页面路由（包括动态插件页 `Page::PluginView`）时，必须核查 `window::page_demand`：只有「性能总览 (`Dashboard`)」与「显卡与显示 (`Gpu`)」允许请求 `Demand::Dashboard`；电池页、插件页等不得触发独显轮询。
- `LegionUI.exe` 使用命名互斥锁 `Local\LegionRust.UI` 保持单实例；联调新版界面前需确认旧实例已退出。

## 5. UI 自动化测试规范

- 在 `i_slint_backend_testing` 测试中点击 `ToggleRow` 内的开关时，`ElementHandle::find_by_accessible_label` 会同时命中标题 `Text` 与 `ToggleSwitch`，必须额外过滤 `el.accessible_role() == Some(AccessibleRole::Switch)`。
- 修复闪烁、防重读或防卡死问题后，须在 `crates/legion-ui/src/tests.rs` 或对应模块的 `#[cfg(test)]` 中补充离线回归测试（复用 `init_no_event_loop`）。
