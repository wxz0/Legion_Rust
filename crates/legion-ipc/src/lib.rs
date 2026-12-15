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
    fn subscribe(&self, poll_gpu: bool) -> (watch::Receiver<Snapshot>, impl Send);
    fn dispatch(&self, call: Call) -> impl Future<Output = Result<Snapshot, ApiError>> + Send;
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
    let request: Request = receive(&mut pipe).await?;
    let mut subscription = None;
    let result = if request.version != VERSION {
        Err(ApiError::IncompatibleVersion)
    } else if matches!(request.call, Call::Subscribe | Call::SubscribePassive) {
        let (mut stream, interest) = handler.subscribe(matches!(request.call, Call::Subscribe));
        let initial = stream.borrow_and_update().clone();
        subscription = Some((stream, interest));
        Ok(initial)
    } else {
        handler.dispatch(request.call).await
    };
    let outcome = match result {
        Ok(snapshot) => Outcome::Result(Box::new(snapshot)),
        Err(error) => Outcome::Error(error),
    };
    let response = Message::Response(Response {
        version: VERSION,
        id: request.id,
        outcome,
    });
    send(&mut pipe, &response).await?;
    if let Some((mut stream, _interest)) = subscription {
        let mut unexpected = [0];
        loop {
            tokio::select! {
                _ = pipe.read(&mut unexpected) => break,
                changed = stream.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let state = stream.borrow_and_update().clone();
                    let message = Message::Event(Event { version: VERSION, update: Update::StateChanged(Box::new(state)) });
                    send(&mut pipe, &message).await?;
                }
            }
        }
    }
    Ok(())
}

pub async fn request(endpoint: &Endpoint, id: u64, call: Call) -> Result<Snapshot, IpcError> {
    if matches!(call, Call::Subscribe | Call::SubscribePassive) {
        return Err(IpcError::UnexpectedResponse);
    }
    let (_, snapshot) = connect(endpoint, id, call).await?;
    Ok(snapshot)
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
    let call = if poll_gpu {
        Call::Subscribe
    } else {
        Call::SubscribePassive
    };
    let (pipe, snapshot) = connect(endpoint, id, call).await?;
    Ok((snapshot, Subscription { pipe }))
}

async fn connect(
    endpoint: &Endpoint,
    id: u64,
    call: Call,
) -> Result<(BufStream<NamedPipeClient>, Snapshot), IpcError> {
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
    send(
        &mut pipe,
        &Request {
            version: VERSION,
            id,
            call,
        },
    )
    .await?;
    match receive(&mut pipe).await? {
        Message::Response(Response {
            version: VERSION,
            id: reply,
            outcome,
        }) if reply == id => match outcome {
            Outcome::Result(state) => Ok((pipe, *state)),
            Outcome::Error(error) => Err(error.into()),
        },
        _ => Err(IpcError::UnexpectedResponse),
    }
}

async fn receive<T: serde::de::DeserializeOwned>(
    pipe: &mut (impl tokio::io::AsyncRead + Unpin),
) -> Result<T, IpcError> {
    Ok(timeout(IO_TIMEOUT, frame::read(pipe))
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

    struct TestHandler(watch::Sender<Snapshot>);

    impl Handler for TestHandler {
        fn subscribe(&self, _poll_gpu: bool) -> (watch::Receiver<Snapshot>, impl Send) {
            (self.0.subscribe(), ())
        }

        async fn dispatch(&self, call: Call) -> Result<Snapshot, ApiError> {
            if let Call::SetPerformance { mode } = call {
                self.0
                    .send_modify(|state| state.performance_mode = Some(mode));
            }
            Ok(self.0.borrow().clone())
        }
    }

    #[tokio::test]
    async fn named_pipe_delivers_snapshot_events_and_reconnects() {
        let endpoint = pipe::test_endpoint().unwrap();
        let initial = Snapshot {
            mock: true,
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
        let server = tokio::spawn(
            Server::bind(endpoint.clone())
                .unwrap()
                .run(TestHandler(state)),
        );
        let (snapshot, mut stream) = subscribe(&endpoint, 1).await.unwrap();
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
        server.abort();
    }
}
