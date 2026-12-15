#[cfg(windows)]
mod windows {
    use legion_common::Snapshot;
    use legion_hal::MockHardware;
    use legion_ipc::{Endpoint, Handler};
    use legion_protocol::{ApiError, Call};
    use legion_service::LegionService;
    use tokio::sync::watch;

    struct Agent(LegionService<MockHardware>);

    impl Handler for Agent {
        fn subscribe(&self) -> watch::Receiver<Snapshot> {
            self.0.subscribe()
        }

        async fn dispatch(&self, call: Call) -> Result<Snapshot, ApiError> {
            match call {
                Call::GetState | Call::Subscribe => Ok(self.subscribe().borrow().clone()),
                Call::SetPerformance { mode } => {
                    self.0.set_performance(mode).await.map_err(|error| {
                        tracing::warn!(%error, "could not set performance mode");
                        ApiError::from(&error)
                    })
                }
            }
        }
    }

    pub async fn run() -> Result<(), Box<dyn std::error::Error>> {
        tracing_subscriber::fmt()
            .with_writer(std::io::stderr)
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| "info".into()),
            )
            .init();
        let args = std::env::args().skip(1).collect::<Vec<_>>();
        if args.as_slice() != ["--mock"] {
            return Err("usage: LegionAgent --mock".into());
        }
        tracing::info!("starting mock agent");
        let agent = Agent(LegionService::new(MockHardware::default()));
        tokio::select! {
            result = legion_ipc::serve(Endpoint::current(true)?, agent) => result?,
            result = tokio::signal::ctrl_c() => result?,
        }
        Ok(())
    }
}

#[cfg(windows)]
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    windows::run().await
}

#[cfg(not(windows))]
fn main() {
    eprintln!("LegionAgent requires Windows.");
    std::process::exit(1);
}
