use std::{sync::Arc, time::Duration};

use legion_agent::overlay::{OverlayEvent, OverlayFrame, OverlayHost, exclusive_fullscreen_active};
use legion_common::{
    Snapshot,
    overlay::{OverlayAnchor, OverlayConfig, OverlayDisplayMode, OverlayStatus},
};
use legion_hal::{
    Hardware,
    backends::fps_etw::{FpsMonitor, FpsReading},
};
use legion_protocol::{ApiError, Call, Outcome};
use legion_service::{LegionService, SamplingInterest, overlay_config::OverlayFiles};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::{Instant, Interval, MissedTickBehavior, interval},
};

#[derive(Clone)]
pub(super) struct Handle(mpsc::Sender<Message>);

struct Message {
    call: Option<Call>,
    reply: oneshot::Sender<Result<Outcome, ApiError>>,
}

impl Handle {
    pub async fn request(&self, call: Call) -> Result<Outcome, ApiError> {
        self.send(Some(call)).await
    }

    pub async fn toggle(&self) -> Result<(), ApiError> {
        self.send(None).await.map(|_| ())
    }

    async fn send(&self, call: Option<Call>) -> Result<Outcome, ApiError> {
        let (reply, result) = oneshot::channel();
        self.0
            .send(Message { call, reply })
            .await
            .map_err(|_| ApiError::Backend)?;
        result.await.map_err(|_| ApiError::Backend)?
    }
}

struct Sampling {
    state: watch::Receiver<Snapshot>,
    _interest: SamplingInterest,
    gpu: bool,
}

const FSE_NOTICE_TTL: Duration = Duration::from_secs(60);

pub(super) struct Runtime<H> {
    service: Arc<LegionService<H>>,
    files: OverlayFiles,
    config: OverlayConfig,
    revision: u32,
    mock: bool,
    drag_unlocked: bool,
    sampling: Option<Sampling>,
    etw: Option<FpsMonitor>,
    etw_attempted: bool,
    render_failed: bool,
    exclusive_fullscreen_at: Option<Instant>,
    exclusive_fullscreen_published: bool,
    frames: Interval,
    started: Instant,
    host: Option<OverlayHost>,
    input: mpsc::UnboundedReceiver<OverlayEvent>,
    requests: mpsc::Receiver<Message>,
    game: watch::Receiver<bool>,
    tray_enabled: watch::Sender<bool>,
}

impl<H: Hardware> Runtime<H> {
    pub async fn initialize(
        service: Arc<LegionService<H>>,
        files: OverlayFiles,
        mock: bool,
    ) -> (Self, Handle, watch::Receiver<bool>) {
        let loader = files.clone();
        let config = tokio::task::spawn_blocking(move || loader.load()).await
            .map_err(std::io::Error::other).and_then(|result| result)
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "overlay configuration not loaded; keeping the saved file until an explicit save");
                OverlayConfig::default()
            });
        let (events, input) = mpsc::unbounded_channel();
        let host = OverlayHost::start(events)
            .inspect_err(|error| tracing::warn!(%error, "overlay window unavailable"))
            .ok();
        let (tray_enabled, tray) = watch::channel(config.enabled);
        let (handle, requests) = mpsc::channel(8);
        let game = service.game_activity();
        let runtime = Self {
            service,
            files,
            frames: refresh_interval(&config),
            config,
            revision: 0,
            mock,
            drag_unlocked: false,
            sampling: None,
            etw: None,
            etw_attempted: false,
            render_failed: false,
            exclusive_fullscreen_at: None,
            exclusive_fullscreen_published: false,
            started: Instant::now(),
            host,
            input,
            requests,
            game,
            tray_enabled,
        };
        runtime.register_hotkey();
        runtime.publish();
        (runtime, Handle(handle), tray)
    }

    pub async fn run(mut self, mut stop: oneshot::Receiver<()>) {
        self.reconcile().await;
        let mut foreground = interval(Duration::from_millis(200));
        foreground.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                _ = &mut stop => break,
                result = self.game.changed() => {
                    if result.is_err() { break; }
                    self.render_failed = false;
                    self.reconcile().await;
                }
                request = self.requests.recv() => {
                    let Some(request) = request else { break; };
                    let result = self.apply(request.call).await;
                    let _ = request.reply.send(result);
                }
                Some(event) = self.input.recv(), if self.host.is_some() => self.window_event(event).await,
                _ = foreground.tick(), if self.sampling.is_some() => {
                    if let Some(etw) = &mut self.etw {
                        etw.update_foreground();
                        if !etw.is_running() {
                            self.stop_etw().await;
                            self.publish();
                        }
                    }
                    if !self.mock {
                        if exclusive_fullscreen_active() {
                            self.exclusive_fullscreen_at = Some(Instant::now());
                        }
                        let fse = self.exclusive_fullscreen();
                        if fse != self.exclusive_fullscreen_published {
                            self.exclusive_fullscreen_published = fse;
                            self.publish();
                        }
                        if !self.drag_unlocked
                            && let Some(host) = &self.host
                        {
                            host.raise();
                        }
                    }
                }
                _ = self.frames.tick(), if self.sampling.is_some() => self.paint(),
            }
        }
        self.hide().await;
        self.publish();
    }

    async fn apply(&mut self, call: Option<Call>) -> Result<Outcome, ApiError> {
        match call {
            Some(Call::OverlayGetConfig) => {
                return Ok(Outcome::OverlayConfig(Box::new(self.config.clone())));
            }
            Some(Call::OverlayReplaceConfig { revision, config }) => {
                self.replace(revision, *config).await?
            }
            Some(Call::OverlaySetEnabled { enabled }) => self.set_enabled(enabled).await?,
            Some(Call::OverlaySetDragMode { unlocked }) => {
                if unlocked
                    && (self.config.anchor != OverlayAnchor::Custom
                        || self.sampling.is_none()
                        || self.host.is_none())
                {
                    return Err(ApiError::InvalidValue);
                }
                self.drag_unlocked = unlocked;
                self.paint();
                self.publish();
            }
            None => self.set_enabled(!self.config.enabled).await?,
            _ => return Err(ApiError::Unsupported),
        }
        Ok(Outcome::Result(Box::new(self.service.snapshot())))
    }

    async fn set_enabled(&mut self, enabled: bool) -> Result<(), ApiError> {
        let config = OverlayConfig {
            enabled,
            ..self.config.clone()
        };
        self.replace(self.revision, config).await
    }

    async fn replace(&mut self, revision: u32, config: OverlayConfig) -> Result<(), ApiError> {
        if revision != self.revision {
            return Err(ApiError::OverlayChanged);
        }
        config.validate().map_err(|_| ApiError::InvalidValue)?;
        if config == self.config {
            return Ok(());
        }
        let saved = config.clone();
        let files = self.files.clone();
        tokio::task::spawn_blocking(move || files.save(&saved))
            .await
            .map_err(std::io::Error::other)
            .and_then(|result| result)
            .map_err(|error| {
                tracing::warn!(%error, "could not save overlay configuration");
                ApiError::Backend
            })?;
        let rebind = config.hotkey_enabled != self.config.hotkey_enabled
            || config.hotkey_key != self.config.hotkey_key;
        if config.refresh_interval_ms != self.config.refresh_interval_ms {
            self.frames = refresh_interval(&config);
        }
        self.config = config;
        self.revision = self.revision.wrapping_add(1);
        self.drag_unlocked = false;
        self.render_failed = false;
        self.tray_enabled.send_replace(self.config.enabled);
        if rebind {
            self.register_hotkey();
        }
        self.reconcile().await;
        Ok(())
    }

    fn register_hotkey(&self) {
        if !self.mock
            && let Some(host) = &self.host
        {
            host.set_hotkey(self.config.hotkey_enabled.then_some(self.config.hotkey_key));
        }
    }

    async fn window_event(&mut self, event: OverlayEvent) {
        match event {
            OverlayEvent::Toggle => {
                if let Err(error) = self.set_enabled(!self.config.enabled).await {
                    tracing::warn!(%error, "overlay hotkey change rejected");
                }
            }
            OverlayEvent::Position { x, y } if self.drag_unlocked => {
                self.drag_unlocked = false;
                let config = OverlayConfig {
                    custom_x: x,
                    custom_y: y,
                    ..self.config.clone()
                };
                if let Err(error) = self.replace(self.revision, config).await {
                    tracing::warn!(%error, "overlay position change rejected");
                }
                self.paint();
                self.publish();
            }
            OverlayEvent::Lock => {
                self.drag_unlocked = false;
                self.paint();
                self.publish();
            }
            OverlayEvent::RenderFailed if self.mock => {
                self.host.take();
                self.drag_unlocked = false;
                self.publish();
            }
            OverlayEvent::RenderFailed => {
                self.render_failed = true;
                self.hide().await;
                self.publish();
            }
            _ => {}
        }
    }

    async fn reconcile(&mut self) {
        let game_active = *self.game.borrow_and_update();
        if !game_active {
            self.exclusive_fullscreen_at = None;
            self.exclusive_fullscreen_published = false;
        }
        if !should_show(&self.config, game_active)
            || self.render_failed
            || (!self.mock && self.host.is_none())
        {
            self.hide().await;
            self.publish();
            return;
        }
        let gpu = self.config.metrics.needs_gpu_poll();
        if self
            .sampling
            .as_ref()
            .is_none_or(|sampling| sampling.gpu != gpu)
        {
            self.sampling.take();
            let (state, interest) = self.service.subscribe(gpu);
            self.sampling = Some(Sampling {
                state,
                _interest: interest,
                gpu,
            });
        }
        if !self.config.metrics.needs_fps() {
            self.stop_etw().await;
            self.etw_attempted = false;
        } else if !self.mock && !self.etw_attempted {
            self.etw_attempted = true;
            self.etw = tokio::task::spawn_blocking(FpsMonitor::start)
                .await
                .map_err(std::io::Error::other)
                .and_then(|result| result)
                .inspect_err(|error| tracing::debug!(%error, "FPS trace unavailable"))
                .ok();
        }
        self.paint();
        self.frames.reset();
        self.publish();
    }

    async fn stop_etw(&mut self) {
        if let Some(etw) = self.etw.take() {
            let _ = tokio::task::spawn_blocking(move || drop(etw)).await;
        }
    }

    async fn hide(&mut self) {
        if self.sampling.take().is_some()
            && let Some(host) = &self.host
        {
            host.update(None);
        }
        self.drag_unlocked = false;
        self.etw_attempted = false;
        self.exclusive_fullscreen_at = None;
        self.exclusive_fullscreen_published = false;
        self.stop_etw().await;
    }

    fn paint(&mut self) {
        let (Some(host), Some(sampling)) = (&self.host, &self.sampling) else {
            return;
        };
        let fps = if self.mock && self.config.metrics.needs_fps() {
            let movement = ((self.started.elapsed().as_millis() / 400) % 12) as u32;
            FpsReading {
                fps: Some(136 + movement),
                one_percent_low: Some(108 + movement / 2),
            }
        } else {
            self.etw
                .as_ref()
                .map_or_else(FpsReading::default, FpsMonitor::snapshot)
        };
        host.update(Some(OverlayFrame {
            config: self.config.clone(),
            telemetry: sampling.state.borrow().telemetry,
            fps,
            drag_unlocked: self.drag_unlocked,
        }));
    }

    fn exclusive_fullscreen(&self) -> bool {
        self.sampling.is_some()
            && self
                .exclusive_fullscreen_at
                .is_some_and(|when| when.elapsed() < FSE_NOTICE_TTL)
    }

    fn status(&self) -> OverlayStatus {
        OverlayStatus {
            enabled: self.config.enabled,
            visible: self.sampling.is_some(),
            drag_unlocked: self.drag_unlocked,
            fps_active: self.etw.as_ref().is_some_and(FpsMonitor::is_running)
                || (self.mock && self.sampling.is_some() && self.config.metrics.needs_fps()),
            exclusive_fullscreen: self.exclusive_fullscreen(),
            config_revision: self.revision,
        }
    }

    fn publish(&self) {
        self.service.update_overlay_status(self.status());
    }
}

fn should_show(config: &OverlayConfig, game_active: bool) -> bool {
    config.enabled
        && config.metrics.any_enabled()
        && (config.display_mode == OverlayDisplayMode::Always || game_active)
}

fn refresh_interval(config: &OverlayConfig) -> Interval {
    let mut ticks = interval(Duration::from_millis(u64::from(config.refresh_interval_ms)));
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    ticks
}

#[cfg(test)]
mod tests;
