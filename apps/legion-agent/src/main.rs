#[cfg(windows)]
mod windows {
    use std::sync::Arc;

    use legion_common::Snapshot;
    use legion_device::WindowsHardware;
    use legion_hal::{Hardware, MockHardware};
    use legion_ipc::{Endpoint, Handler};
    use legion_protocol::{ApiError, Call};
    use legion_service::LegionService;
    use tokio::sync::watch;

    struct Agent<H>(Arc<LegionService<H>>);

    impl<H: Hardware> Handler for Agent<H> {
        fn subscribe(&self) -> watch::Receiver<Snapshot> {
            self.0.subscribe()
        }

        async fn dispatch(&self, call: Call) -> Result<Snapshot, ApiError> {
            let result = match call {
                Call::GetState | Call::Subscribe => return Ok(self.0.snapshot()),
                Call::SetPerformance { mode } => self.0.set_performance(mode).await,
                Call::SetBatteryConservation { enabled } => {
                    self.0.set_battery_conservation(enabled).await
                }
                Call::Apply(action) => self.0.apply_advanced(action).await,
            };
            result.map_err(|error| {
                tracing::warn!(%error, "hardware command rejected");
                ApiError::from(&error)
            })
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
        match args.as_slice() {
            [] => serve(false, WindowsHardware::detect().await?).await,
            [flag] if flag == "--mock" => serve(true, MockHardware::default()).await,
            [flag] if flag == "--probe" => {
                let hardware = WindowsHardware::detect().await?;
                println!("{}", serde_json::to_string_pretty(&hardware.snapshot())?);
                Ok(())
            }
            _ => Err("usage: LegionAgent [--mock | --probe]".into()),
        }
    }

    async fn serve(mock: bool, hardware: impl Hardware) -> Result<(), Box<dyn std::error::Error>> {
        tracing::info!(mock, "starting legion agent");
        let service = Arc::new(LegionService::new(hardware));
        tokio::select! {
            result = legion_ipc::serve(Endpoint::current(mock)?, Agent(service.clone())) => result?,
            () = service.monitor(mock) => {},
            () = service.listen() => {},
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
