use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

use legion_app::{ApiError, Client, IpcError};
use legion_common::{
    Snapshot,
    overlay::{
        OverlayAnchor, OverlayConfig, OverlayDisplayMode, OverlayFontSize, OverlayLayout,
        OverlayStatus,
    },
};
use slint::ComponentHandle;

use crate::{
    AppWindow, Device, OverlayDraft, OverlayLive, OverlayMetric, OverlayOption, bindings::ViewState,
};

const DEBOUNCE: Duration = Duration::from_millis(200);
#[cfg(all(test, debug_assertions))]
mod tests;
const ANCHORS: [OverlayAnchor; 5] = [
    OverlayAnchor::TopLeft,
    OverlayAnchor::TopRight,
    OverlayAnchor::BottomLeft,
    OverlayAnchor::BottomRight,
    OverlayAnchor::Custom,
];
const FONTS: [OverlayFontSize; 3] = [
    OverlayFontSize::Small,
    OverlayFontSize::Medium,
    OverlayFontSize::Large,
];
const REFRESH: [u32; 3] = [500, 1000, 2000];
const HOTKEYS: &[u8; 36] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Versioned {
    revision: u32,
    config: OverlayConfig,
}

pub(crate) enum Request {
    Read,
    Save {
        base: Versioned,
        draft: OverlayConfig,
    },
    Enabled(bool),
    Drag(bool),
}

pub(crate) struct Response {
    snapshot: Box<Snapshot>,
    config: Option<Versioned>,
}

pub(crate) fn status(snapshot: &Snapshot) -> Option<OverlayStatus> {
    snapshot.extensions.as_ref()?.overlay
}

async fn read(client: &Client) -> Result<Response, IpcError> {
    for _ in 0..2 {
        let before = status(&client.snapshot().await?)
            .ok_or(IpcError::Api(ApiError::Unsupported))?
            .config_revision;
        let config = client.overlay_config().await?;
        let snapshot = Box::new(client.snapshot().await?);
        if status(&snapshot).is_some_and(|live| live.config_revision == before) {
            return Ok(Response {
                snapshot,
                config: Some(Versioned {
                    revision: before,
                    config,
                }),
            });
        }
    }
    Err(IpcError::Api(ApiError::OverlayChanged))
}

pub(crate) async fn run(client: &Client, request: Request) -> Result<Response, IpcError> {
    let snapshot = match request {
        Request::Read => return read(client).await,
        Request::Save { base, draft } => {
            // Agent restart resets its revision counter, so also compare the saved content.
            if read(client).await?.config.as_ref() != Some(&base) {
                return Err(IpcError::Api(ApiError::OverlayChanged));
            }
            client.replace_overlay_config(base.revision, draft).await?
        }
        Request::Enabled(enabled) => client.set_overlay_enabled(enabled).await?,
        Request::Drag(unlocked) => client.set_overlay_drag_mode(unlocked).await?,
    };
    Ok(Response {
        snapshot: Box::new(snapshot),
        config: None,
    })
}

enum Pending {
    Read { discard: Option<OverlayConfig> },
    Save(OverlayConfig),
    Enabled,
    Drag,
}

#[derive(Default)]
pub(crate) struct Editor {
    live: Option<OverlayStatus>,
    base: Option<Versioned>,
    draft: OverlayConfig,
    pending: Option<Pending>,
    changed_at: Option<Instant>,
    error: String,
    reread: bool,
}

impl Editor {
    pub(crate) fn observe(&mut self, device: &Device, live: Option<OverlayStatus>) {
        if self.live.is_none() && live.is_some() {
            self.reread = true;
        }
        self.live = live;
        self.render(device);
    }

    fn dirty(&self) -> bool {
        self.base
            .as_ref()
            .is_some_and(|base| base.config != self.draft)
    }

    fn render(&self, device: &Device) {
        let live = self.live.unwrap_or_default();
        device.set_overlay_live(OverlayLive {
            supported: self.live.is_some(),
            enabled: live.enabled,
            visible: live.visible,
            drag_unlocked: live.drag_unlocked,
            exclusive_fullscreen: live.exclusive_fullscreen,
        });
        device.set_overlay_loaded(self.base.is_some());
        device.set_overlay_busy(self.pending.is_some());
        device.set_overlay_dirty(self.dirty());
        device.set_overlay_error(self.error.as_str().into());
        if self.base.is_some() {
            let form = fields(&self.draft);
            if device.get_overlay_draft() != form {
                device.set_overlay_draft(form);
            }
        }
    }

    fn edit(&mut self, device: &Device, update: impl FnOnce(&mut OverlayConfig)) {
        if self.base.is_some() && self.live.is_some() && device.get_connected() {
            update(&mut self.draft);
            self.changed_at = Some(Instant::now());
            self.render(device);
        }
    }

    fn submit(
        &mut self,
        device: &Device,
        send: &impl Fn(Request) -> bool,
        req: Request,
        pending: Pending,
    ) -> bool {
        if self.pending.is_some() || self.live.is_none() || !device.get_connected() || !send(req) {
            return false;
        }
        if matches!(pending, Pending::Read { .. } | Pending::Save(_)) {
            self.error.clear();
        }
        self.pending = Some(pending);
        self.render(device);
        true
    }

    fn refresh(&mut self, device: &Device, active: bool, send: &impl Fn(Request) -> bool) {
        if self.pending.is_some() || !self.error.is_empty() {
            return;
        }
        let Some(live) = self.live else { return };
        if self.dirty() {
            if self
                .changed_at
                .is_some_and(|when| when.elapsed() >= DEBOUNCE)
                && let Some(base) = self.base.clone()
            {
                let draft = self.draft.clone();
                self.submit(
                    device,
                    send,
                    Request::Save {
                        base,
                        draft: draft.clone(),
                    },
                    Pending::Save(draft),
                );
            }
        } else if active
            && (self.reread
                || self
                    .base
                    .as_ref()
                    .is_none_or(|base| base.revision != live.config_revision))
        {
            self.submit(device, send, Request::Read, Pending::Read { discard: None });
        }
    }

    pub(crate) fn finish(
        &mut self,
        device: &Device,
        result: Result<Response, IpcError>,
    ) -> Option<Box<Snapshot>> {
        let pending = self.pending.take()?;
        let response = match result {
            Ok(response) => response,
            Err(error) => {
                self.error = match error {
                    IpcError::Api(ApiError::OverlayChanged) => {
                        "Agent 上的悬浮监控设置已更改。你可以重新读取设置，或保留本次修改并重试。"
                            .into()
                    }
                    _ => format!("悬浮监控操作失败。{}", crate::window::command_error(error)),
                };
                self.render(device);
                return None;
            }
        };
        let live = status(&response.snapshot);
        match pending {
            Pending::Read { discard } => {
                if let Some(versioned) = response.config {
                    let compare = discard
                        .as_ref()
                        .or_else(|| self.base.as_ref().map(|base| &base.config));
                    self.draft = compare.map_or_else(
                        || versioned.config.clone(),
                        |old| rebase(old, &self.draft, versioned.config.clone()),
                    );
                    self.base = Some(versioned);
                    self.reread = false;
                    if self.dirty() {
                        self.changed_at = Some(Instant::now());
                    }
                }
            }
            Pending::Save(config) => {
                if let Some(live) = live {
                    self.base = Some(Versioned {
                        revision: live.config_revision,
                        config,
                    });
                }
            }
            Pending::Enabled => {
                // Adopt the switch revision when this write is the sole change.
                if let (Some(base), Some(live)) = (&mut self.base, live) {
                    let changed = u32::from(base.config.enabled != live.enabled);
                    if live.config_revision == base.revision.wrapping_add(changed) {
                        base.config.enabled = live.enabled;
                        base.revision = live.config_revision;
                        self.draft.enabled = live.enabled;
                    }
                }
            }
            Pending::Drag => {}
        }
        self.observe(device, live);
        Some(response.snapshot)
    }
}

pub(crate) fn refresh(
    state: &mut ViewState,
    device: &Device,
    active: bool,
    send: impl Fn(Request) -> bool,
) {
    state.overlay_editor.refresh(device, active, &send);
}

pub(crate) fn bind(
    window: &AppWindow,
    state: &Rc<RefCell<ViewState>>,
    send: impl Fn(Request) -> bool + 'static,
) {
    let device = window.global::<Device>();
    let send = Rc::new(send);
    macro_rules! handler {
        ($method:ident, |$editor:ident, $device:ident, $send:ident $(, $arg:ident)*| $body:expr) => {{
            let view = window.as_weak();
            let state = state.clone();
            let sender = send.clone();
            device.$method(move |$($arg),*| {
                let Some(window) = view.upgrade() else { return };
                let $device = &window.global::<Device>();
                let $editor = &mut state.borrow_mut().overlay_editor;
                let $send = &*sender;
                $body;
            });
        }};
    }
    handler!(on_overlay_option, |editor, device, _send, option, value| {
        editor.edit(device, |draft| option_edit(draft, option, value))
    });
    handler!(on_overlay_metric, |editor, device, _send, metric, value| {
        editor.edit(device, |draft| metric_edit(draft, metric, value))
    });
    handler!(on_overlay_set_enabled, |editor, device, send, value| {
        if !editor.submit(device, send, Request::Enabled(value), Pending::Enabled) {
            editor.action_unavailable(device);
        }
    });
    handler!(on_overlay_set_drag, |editor, device, send, value| {
        if !editor.submit(device, send, Request::Drag(value), Pending::Drag) {
            editor.action_unavailable(device);
        }
    });
    handler!(on_overlay_reload, |editor, device, send, keep| {
        let discard = (!keep).then(|| editor.draft.clone());
        if !editor.submit(device, send, Request::Read, Pending::Read { discard }) {
            editor.action_unavailable(device);
        }
    });
}

impl Editor {
    fn action_unavailable(&mut self, device: &Device) {
        if self.error.is_empty() {
            self.error = "Agent 正在处理其他操作，请稍后重试。".into();
            self.render(device);
        }
    }
}

fn choice<T: Copy>(values: &[T], index: i32) -> Option<T> {
    values.get(usize::try_from(index).ok()?).copied()
}

fn index<T: PartialEq>(values: &[T], value: T) -> i32 {
    values
        .iter()
        .position(|item| *item == value)
        .map_or(0, |index| index as i32)
}

fn option_edit(draft: &mut OverlayConfig, option: OverlayOption, value: i32) {
    match option {
        OverlayOption::GameOnly => {
            draft.display_mode = if value == 1 {
                OverlayDisplayMode::OnlyInGame
            } else {
                OverlayDisplayMode::Always
            }
        }
        OverlayOption::Vertical => {
            draft.layout = if value == 1 {
                OverlayLayout::Vertical
            } else {
                OverlayLayout::Horizontal
            }
        }
        OverlayOption::Font => draft.font_size = choice(&FONTS, value).unwrap_or(draft.font_size),
        OverlayOption::Anchor => draft.anchor = choice(&ANCHORS, value).unwrap_or(draft.anchor),
        OverlayOption::X => draft.custom_x = value,
        OverlayOption::Y => draft.custom_y = value,
        OverlayOption::Opacity => draft.opacity_percent = value.clamp(40, 95) as u8,
        OverlayOption::Refresh => {
            draft.refresh_interval_ms = choice(&REFRESH, value).unwrap_or(draft.refresh_interval_ms)
        }
        OverlayOption::Hotkey => draft.hotkey_enabled = value == 1,
        OverlayOption::KeyIndex => {
            draft.hotkey_key = choice(HOTKEYS, value).map_or(draft.hotkey_key, char::from)
        }
    }
}

fn metric_edit(draft: &mut OverlayConfig, metric: OverlayMetric, value: bool) {
    let field = match metric {
        OverlayMetric::Clock => &mut draft.metrics.clock,
        OverlayMetric::Fps => &mut draft.metrics.fps,
        OverlayMetric::OnePercentLow => &mut draft.metrics.one_percent_low,
        OverlayMetric::CpuMhz => &mut draft.metrics.cpu_mhz,
        OverlayMetric::CpuPercent => &mut draft.metrics.cpu_percent,
        OverlayMetric::CpuCelsius => &mut draft.metrics.cpu_celsius,
        OverlayMetric::CpuFan => &mut draft.metrics.cpu_fan_rpm,
        OverlayMetric::GpuMhz => &mut draft.metrics.gpu_mhz,
        OverlayMetric::GpuPercent => &mut draft.metrics.gpu_percent,
        OverlayMetric::GpuCelsius => &mut draft.metrics.gpu_celsius,
        OverlayMetric::GpuPower => &mut draft.metrics.gpu_power,
        OverlayMetric::GpuFan => &mut draft.metrics.gpu_fan_rpm,
        OverlayMetric::GpuVram => &mut draft.metrics.gpu_vram_percent,
        OverlayMetric::MemoryMhz => &mut draft.metrics.memory_mhz,
        OverlayMetric::MemoryPercent => &mut draft.metrics.memory_percent,
    };
    *field = value;
}

fn fields(draft: &OverlayConfig) -> OverlayDraft {
    OverlayDraft {
        game_only: draft.display_mode == OverlayDisplayMode::OnlyInGame,
        vertical: draft.layout == OverlayLayout::Vertical,
        font: index(&FONTS, draft.font_size),
        anchor: index(&ANCHORS, draft.anchor),
        x: draft.custom_x,
        y: draft.custom_y,
        opacity: i32::from(draft.opacity_percent),
        refresh: index(&REFRESH, draft.refresh_interval_ms),
        hotkey: draft.hotkey_enabled,
        key_index: index(HOTKEYS, draft.hotkey_key as u8),
        clock: draft.metrics.clock,
        fps: draft.metrics.fps,
        one_percent_low: draft.metrics.one_percent_low,
        cpu_mhz: draft.metrics.cpu_mhz,
        cpu_percent: draft.metrics.cpu_percent,
        cpu_celsius: draft.metrics.cpu_celsius,
        cpu_fan: draft.metrics.cpu_fan_rpm,
        gpu_mhz: draft.metrics.gpu_mhz,
        gpu_percent: draft.metrics.gpu_percent,
        gpu_celsius: draft.metrics.gpu_celsius,
        gpu_power: draft.metrics.gpu_power,
        gpu_fan: draft.metrics.gpu_fan_rpm,
        gpu_vram: draft.metrics.gpu_vram_percent,
        memory_mhz: draft.metrics.memory_mhz,
        memory_percent: draft.metrics.memory_percent,
    }
}

// Preserve only the fields the user changed when retrying against a newer saved config.
fn rebase(old: &OverlayConfig, draft: &OverlayConfig, mut updated: OverlayConfig) -> OverlayConfig {
    macro_rules! preserve {
        ($($($field:ident).+),+ $(,)?) => {
            $(if old.$($field).+ != draft.$($field).+ {
                updated.$($field).+ = draft.$($field).+;
            })+
        };
    }
    preserve!(
        display_mode,
        layout,
        font_size,
        anchor,
        custom_x,
        custom_y,
        opacity_percent,
        refresh_interval_ms,
        hotkey_enabled,
        hotkey_key,
        metrics.clock,
        metrics.fps,
        metrics.one_percent_low,
        metrics.cpu_mhz,
        metrics.cpu_percent,
        metrics.cpu_celsius,
        metrics.cpu_fan_rpm,
        metrics.gpu_mhz,
        metrics.gpu_percent,
        metrics.gpu_celsius,
        metrics.gpu_power,
        metrics.gpu_fan_rpm,
        metrics.gpu_vram_percent,
        metrics.memory_mhz,
        metrics.memory_percent,
    );
    updated
}
