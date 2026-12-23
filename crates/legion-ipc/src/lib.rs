//! Windows Named Pipe transport, explicit DACL security descriptors, and framed IPC.

#![cfg(windows)]

mod frame;
mod pipe;

use std::{future::Future, io, sync::Arc, time::Duration};

use legion_common::Snapshot;
use legion_protocol::{
    ApiError, Call, Event, Message, Outcome, Request, Response, Update, VERSION,
};
use tokio::{
    io::{AsyncReadExt, BufStream},
    net::windows::named_pipe::{NamedPipeClient, NamedPipeServer},
    sync::{Semaphore, watch},
    time::{sleep, timeout},
};

const IO_TIMEOUT: Duration = Duration::from_secs(4);
const CONNECTION_LIMIT: u32 = 16;

pub use pipe::Endpoint;

#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Api(#[from] ApiError),
    #[error("agent did not respond in time")]
    Timeout,
    #[error("unexpected IPC response")]
    UnexpectedResponse,
}

pub trait Handler: Send + Sync + 'static {
    fn subscribe(
        &self,
        poll_gpu: bool,
        gpu_processes: bool,
    ) -> (watch::Receiver<Snapshot>, impl Send);
    fn dispatch(&self, call: Call) -> impl Future<Output = Result<Snapshot, ApiError>> + Send;
    fn on_shutdown_acknowledged(&self) {}
    fn dispatch_game(
        &self,
        _call: Call,
        _include_steam: bool,
    ) -> impl Future<Output = Result<Outcome, ApiError>> + Send {
        std::future::ready(Err(ApiError::Unsupported))
    }
    fn dispatch_discovery(
        &self,
        include_steam: bool,
        _extended: bool,
    ) -> impl Future<Output = Result<Outcome, ApiError>> + Send {
        self.dispatch_game(Call::GameSchedulerDiscoverGames, include_steam)
    }
    fn dispatch_plugin_registry(
        &self,
        _call: Call,
    ) -> impl Future<Output = Result<Outcome, ApiError>> + Send {
        std::future::ready(Err(ApiError::Unsupported))
    }
    fn dispatch_overlay(
        &self,
        _call: Call,
    ) -> impl Future<Output = Result<Outcome, ApiError>> + Send {
        std::future::ready(Err(ApiError::Unsupported))
    }
}

pub struct Server {
    listener: pipe::Listener,
    pending: NamedPipeServer,
}

impl Server {
    pub fn bind(endpoint: Endpoint) -> io::Result<Self> {
        let listener = endpoint.listener()?;
        let pending = listener.create(true)?;
        Ok(Self { listener, pending })
    }

    pub async fn run(mut self, handler: impl Handler) -> io::Result<()> {
        let limit = Arc::new(Semaphore::new((CONNECTION_LIMIT - 1) as usize));
        let handler = Arc::new(handler);
        loop {
            let permit = limit
                .clone()
                .acquire_owned()
                .await
                .expect("semaphore is open");
            self.pending.connect().await?;
            let next = self.listener.create(false)?;
            let active = std::mem::replace(&mut self.pending, next);
            let handler = handler.clone();
            tokio::spawn(async move {
                let _permit = permit;
                if let Err(error) = serve_connection(active, &*handler).await {
                    tracing::debug!(%error, "pipe connection closed");
                }
            });
        }
    }
}

async fn serve_connection(pipe: NamedPipeServer, handler: &impl Handler) -> Result<(), IpcError> {
    let mut pipe = BufStream::new(pipe);
    let request: Request = receive(&mut pipe, IO_TIMEOUT).await?;
    let id = request.id;
    let game_call = request.call.is_game_scheduler();
    let overlay_call = request.call.is_overlay();
    let plugin_call = request.call.is_plugin_registry();
    let shutdown = matches!(request.call, Call::Shutdown);
    let mut subscription = None;
    let godmode_v2 = request.godmode_v2;
    let power_settings = request.power_settings;
    let display_controls = request.display_controls;
    let peripheral_locks = request.peripheral_locks;
    let overclock_controls = request.overclock_controls;
    let result =
        if request.version == VERSION && matches!(request.call, Call::GameSchedulerDiscoverGames) {
            handler
                .dispatch_discovery(request.include_steam, request.plugin_game_discovery)
                .await
        } else if request.version == VERSION && plugin_call && request.plugin_game_discovery {
            handler.dispatch_plugin_registry(request.call).await
        } else if request.version == VERSION && game_call {
            handler
                .dispatch_game(request.call, request.include_steam)
                .await
        } else if request.version == VERSION && overlay_call {
            handler.dispatch_overlay(request.call).await
        } else if request.version == VERSION
            && matches!(request.call, Call::Subscribe | Call::SubscribePassive)
        {
            let poll_gpu = matches!(request.call, Call::Subscribe);
            let gpu_processes = poll_gpu && !request.gpu_metrics_only;
            let (mut stream, interest) = handler.subscribe(poll_gpu, gpu_processes);
            let initial = stream.borrow_and_update().clone();
            subscription = Some((stream, interest));
            Ok(Outcome::Result(Box::new(initial)))
        } else {
            dispatch_snapshot(handler, request)
                .await
                .map(|snapshot| Outcome::Result(Box::new(snapshot)))
        };
    let accepted_shutdown = shutdown && result.is_ok();
    let outcome = match result {
        Ok(Outcome::Result(snapshot)) => Outcome::Result(Box::new(legion_protocol::adapt_state(
            *snapshot,
            godmode_v2,
            power_settings,
            display_controls,
            peripheral_locks,
            overclock_controls,
        ))),
        Ok(outcome) => outcome,
        Err(error) => Outcome::Error(error),
    };
    let mut response = Message::Response(Response {
        version: VERSION,
        id,
        outcome,
    });
    if (game_call || overlay_call || plugin_call)
        && serde_json::to_vec(&response)
            .map_err(io::Error::other)?
            .len()
            > legion_protocol::MAX_FRAME
    {
        response = Message::Response(Response {
            version: VERSION,
            id,
            outcome: Outcome::Error(ApiError::InvalidValue),
        });
    }
    send(&mut pipe, &response).await?;
    if accepted_shutdown {
        handler.on_shutdown_acknowledged();
    }
    if let Some((mut stream, _interest)) = subscription {
        let mut unexpected = [0];
        loop {
            tokio::select! {
                _ = pipe.read(&mut unexpected) => break,
                changed = stream.changed() => {
                    if changed.is_err() { break; }
                    let snapshot = stream.borrow_and_update().clone();
                    let snapshot = legion_protocol::adapt_state(snapshot, godmode_v2, power_settings, display_controls, peripheral_locks, overclock_controls);
                    let event = Message::Event(Event { version: VERSION, update: Update::StateChanged(Box::new(snapshot)) });
                    send(&mut pipe, &event).await?;
                }
            }
        }
    }
    Ok(())
}

async fn dispatch_snapshot(handler: &impl Handler, request: Request) -> Result<Snapshot, ApiError> {
    if request.version != VERSION {
        return Err(ApiError::IncompatibleVersion);
    }
    if matches!(request.call, Call::Shutdown) && !request.lifecycle {
        return Err(ApiError::Unsupported);
    }
    if !request.overclock_controls
        && (matches!(request.call, Call::RefreshGpuOc)
            || matches!(&request.call,Call::Apply(command) if command.is_gpu_oc() || command.is_cpu_oc()))
    {
        return Err(ApiError::Unsupported);
    }
    if (!request.godmode_v2
        || !request.power_settings
        || !request.display_controls
        || !request.peripheral_locks)
        && matches!(request.call, Call::ReplaceAutomation { .. })
    {
        // A legacy editor receives a filtered view; it must not erase unsupported rules.
        let state = handler.dispatch(Call::GetState).await?;
        if state.extensions.as_ref().is_some_and(|ext| {
            ext.automation.iter().any(|rule| {
                !legion_protocol::supports_rule_with_overclock(
                    rule,
                    request.godmode_v2,
                    request.power_settings,
                    request.display_controls,
                    request.peripheral_locks,
                    request.overclock_controls,
                )
            })
        }) {
            return Err(ApiError::IncompatibleVersion);
        }
    }
    handler.dispatch(request.call).await
}

pub async fn request(endpoint: &Endpoint, id: u64, call: Call) -> Result<Snapshot, IpcError> {
    if matches!(call, Call::Subscribe | Call::SubscribePassive) {
        return Err(IpcError::UnexpectedResponse);
    }
    match request_outcome(endpoint, id, call).await? {
        Outcome::Result(snapshot) => Ok(*snapshot),
        _ => Err(IpcError::UnexpectedResponse),
    }
}

pub async fn request_outcome(
    endpoint: &Endpoint,
    id: u64,
    call: Call,
) -> Result<Outcome, IpcError> {
    let (_, outcome) = connect(endpoint, id, call, false, false).await?;
    Ok(outcome)
}

pub async fn discovery_report(endpoint: &Endpoint, id: u64) -> Result<Outcome, IpcError> {
    let (_, outcome) = connect(endpoint, id, Call::GameSchedulerDiscoverGames, true, false).await?;
    Ok(outcome)
}

pub struct Subscription {
    pipe: BufStream<NamedPipeClient>,
}

impl Subscription {
    pub async fn next(&mut self) -> Result<Snapshot, IpcError> {
        match frame::read(&mut self.pipe).await? {
            Message::Event(Event {
                version: VERSION,
                update: Update::StateChanged(snapshot),
            }) => Ok(*snapshot),
            _ => Err(IpcError::UnexpectedResponse),
        }
    }
}

pub async fn subscribe(endpoint: &Endpoint, id: u64) -> Result<(Snapshot, Subscription), IpcError> {
    subscribe_with_gpu(endpoint, id, true).await
}

pub async fn subscribe_with_gpu(
    endpoint: &Endpoint,
    id: u64,
    poll_gpu: bool,
) -> Result<(Snapshot, Subscription), IpcError> {
    subscribe_with_options(endpoint, id, poll_gpu, poll_gpu).await
}

pub async fn subscribe_with_options(
    endpoint: &Endpoint,
    id: u64,
    poll_gpu: bool,
    gpu_processes: bool,
) -> Result<(Snapshot, Subscription), IpcError> {
    let call = if poll_gpu {
        Call::Subscribe
    } else {
        Call::SubscribePassive
    };
    let (pipe, outcome) = connect(endpoint, id, call, false, poll_gpu && !gpu_processes).await?;
    match outcome {
        Outcome::Result(snapshot) => Ok((*snapshot, Subscription { pipe })),
        _ => Err(IpcError::UnexpectedResponse),
    }
}

async fn connect(
    endpoint: &Endpoint,
    id: u64,
    call: Call,
    discovery: bool,
    gpu_metrics_only: bool,
) -> Result<(BufStream<NamedPipeClient>, Outcome), IpcError> {
    let pipe = timeout(IO_TIMEOUT, async {
        loop {
            match endpoint.open() {
                Ok(pipe) => return Ok(pipe),
                Err(error) if pipe::can_retry(&error) => sleep(Duration::from_millis(80)).await,
                Err(error) => return Err(error),
            }
        }
    })
    .await
    .map_err(|_| IpcError::Timeout)??;
    let mut pipe = BufStream::new(pipe);
    // Only Windows management requests may wait for multiple system transitions.
    let response_timeout = if matches!(call, Call::PluginApproveUnsigned { .. }) {
        Duration::from_secs(150)
    } else if matches!(
        call,
        Call::ManageConflictSuite { .. } | Call::ManageLenovoStartup { .. }
    ) {
        Duration::from_secs(35)
    } else if call.is_game_scheduler() || call.is_plugin_registry() {
        Duration::from_secs(15)
    } else {
        IO_TIMEOUT
    };
    send(
        &mut pipe,
        &Request {
            version: VERSION,
            id,
            godmode_v2: true,
            power_settings: true,
            display_controls: true,
            peripheral_locks: true,
            overclock_controls: true,
            include_steam: matches!(call, Call::GameSchedulerDiscoverGames),
            lifecycle: true,
            plugin_game_discovery: discovery || call.is_plugin_registry(),
            gpu_metrics_only,
            call,
        },
    )
    .await?;
    match receive(&mut pipe, response_timeout).await? {
        Message::Response(Response {
            version: VERSION,
            id: reply,
            outcome,
        }) if reply == id => match outcome {
            Outcome::Error(error) => Err(error.into()),
            outcome => Ok((pipe, outcome)),
        },
        _ => Err(IpcError::UnexpectedResponse),
    }
}

async fn receive<T: serde::de::DeserializeOwned>(
    pipe: &mut (impl tokio::io::AsyncRead + Unpin),
    limit: Duration,
) -> Result<T, IpcError> {
    Ok(timeout(limit, frame::read(pipe))
        .await
        .map_err(|_| IpcError::Timeout)??)
}

async fn send(
    pipe: &mut (impl tokio::io::AsyncWrite + Unpin),
    message: &impl serde::Serialize,
) -> Result<(), IpcError> {
    timeout(IO_TIMEOUT, frame::write(pipe, message))
        .await
        .map_err(|_| IpcError::Timeout)??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use legion_common::PerformanceMode;

    struct TestHandler(watch::Sender<Snapshot>, Arc<tokio::sync::Notify>);

    impl Handler for TestHandler {
        fn subscribe(
            &self,
            _poll_gpu: bool,
            _gpu_processes: bool,
        ) -> (watch::Receiver<Snapshot>, impl Send) {
            (self.0.subscribe(), ())
        }

        async fn dispatch(&self, call: Call) -> Result<Snapshot, ApiError> {
            if let Call::SetPerformance { mode } = call {
                self.0
                    .send_modify(|state| state.performance_mode = Some(mode));
            }
            Ok(self.0.borrow().clone())
        }

        fn on_shutdown_acknowledged(&self) {
            self.1.notify_one();
        }

        async fn dispatch_game(
            &self,
            call: Call,
            include_steam: bool,
        ) -> Result<Outcome, ApiError> {
            match call {
                Call::GameSchedulerGetConfig => Ok(Outcome::GameSchedulerConfig(Box::default())),
                Call::GameSchedulerDiscoverGames if include_steam => {
                    Ok(Outcome::DiscoveredGames(Vec::new()))
                }
                _ => Err(ApiError::Unsupported),
            }
        }
    }

    #[tokio::test]
    async fn legacy_clients_cannot_write_cpu_overclock_settings() {
        let snapshot = serde_json::from_value(serde_json::json!({"mock":true})).unwrap();
        let handler = TestHandler(
            watch::channel(snapshot).0,
            Arc::new(tokio::sync::Notify::new()),
        );
        let mut request: Request =
            serde_json::from_str(r#"{"version":1,"id":42,"method":"state.get"}"#).unwrap();
        request.call = Call::Apply(legion_common::AdvancedAction::ResetCpuOverclock);
        assert!(matches!(
            dispatch_snapshot(&handler, request).await,
            Err(ApiError::Unsupported)
        ));
    }

    #[tokio::test]
    async fn named_pipe_delivers_snapshot_events_and_reconnects() {
        let endpoint = pipe::test_endpoint().unwrap();
        let instance = endpoint.claim_agent().unwrap().unwrap();
        assert!(endpoint.claim_agent().unwrap().is_none());
        drop(instance);
        let _instance = endpoint.claim_agent().unwrap().unwrap();
        let initial = Snapshot {
            mock: true,
            agent_version: None,
            performance_mode: Some(PerformanceMode::Balanced),
            performance_modes: vec![PerformanceMode::Quiet, PerformanceMode::Balanced],
            battery_conservation: None,
            machine: None,
            conflicts: None,
            telemetry: Default::default(),
            advanced: Default::default(),
            active_plugins: Vec::new(),
            extensions: None,
        };
        let (state, _) = watch::channel(initial.clone());
        let stop = Arc::new(tokio::sync::Notify::new());
        let server = tokio::spawn(
            Server::bind(endpoint.clone())
                .unwrap()
                .run(TestHandler(state, stop.clone())),
        );
        let (snapshot, mut stream) = subscribe(&endpoint, 1).await.unwrap();
        assert!(
            matches!(request_outcome(&endpoint, 4, Call::GameSchedulerGetConfig).await.unwrap(), Outcome::GameSchedulerConfig(config) if !config.enabled)
        );
        assert!(
            matches!(request_outcome(&endpoint, 5, Call::GameSchedulerDiscoverGames).await.unwrap(), Outcome::DiscoveredGames(games) if games.is_empty())
        );
        assert!(matches!(
            request(&endpoint, 6, Call::GameSchedulerGetConfig).await,
            Err(IpcError::UnexpectedResponse)
        ));
        assert_eq!(snapshot, initial);

        let command = Call::SetPerformance {
            mode: PerformanceMode::Quiet,
        };
        let updated = request(&endpoint, 2, command).await.unwrap();
        assert_eq!(updated.performance_mode, Some(PerformanceMode::Quiet));
        assert_eq!(
            timeout(IO_TIMEOUT, stream.next()).await.unwrap().unwrap(),
            updated
        );
        drop(stream);

        let (reconnected, _) = subscribe(&endpoint, 3).await.unwrap();
        assert_eq!(reconnected, updated);
        assert_eq!(
            request(&endpoint, 7, Call::Shutdown).await.unwrap(),
            updated
        );
        timeout(IO_TIMEOUT, stop.notified()).await.unwrap();
        server.abort();
    }
}

#[cfg(test)]
mod godmode_compatibility {
    use super::*;

    #[test]
    fn legacy_request_and_state_without_new_fields_still_decode() {
        let request: Request =
            serde_json::from_str(r#"{"version":1,"id":42,"method":"state.get"}"#).unwrap();
        assert!(!request.godmode_v2);
        assert!(!request.power_settings);
        assert!(!request.peripheral_locks);
        let legacy: Snapshot = serde_json::from_value(serde_json::json!({
            "mock": true, "advanced": { "custom_power": {
                "version": "v2", "active": false, "limits": [], "firmware_fans": []
            } }
        }))
        .unwrap();
        assert_eq!(legacy.advanced.fn_lock, None);
        assert_eq!(legacy.advanced.win_key_lock, None);
        assert_eq!(legacy.advanced.touchpad_lock, None);
        assert_eq!(legacy.advanced.custom_power.unwrap().fan_table, None);
    }

    #[test]
    fn unsolicited_new_limit_ids_are_not_sent_to_old_clients() {
        let state: Snapshot = serde_json::from_value(serde_json::json!({
            "mock": true, "advanced": { "custom_power": {
                "version": "v2", "active": false, "firmware_fans": [], "fan_full_speed": false,
                "limits": [
                    { "limit":"cpu_pl1", "watts":70, "min_watts":50, "max_watts":115, "step_watts":1, "default_watts":70 },
                    { "limit":"cpu_temp_limit", "watts":100, "min_watts":85, "max_watts":100, "step_watts":1, "default_watts":100 }
                ]
            } }
        })).unwrap();
        let old = legion_protocol::adapt_state(state.clone(), false, false, false, false, false)
            .advanced
            .custom_power
            .unwrap();
        assert_eq!(old.limits.len(), 1);
        assert_eq!(old.fan_full_speed, None);
        let new = legion_protocol::adapt_state(state, true, false, false, false, true)
            .advanced
            .custom_power
            .unwrap();
        assert_eq!(new.limits.len(), 2);
        assert_eq!(new.fan_full_speed, Some(false));
    }
}
