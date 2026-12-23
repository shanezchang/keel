#[cfg(windows)]
mod win_svc {
    use anyhow::Result;
    use std::ffi::OsString;
    use std::path::PathBuf;
    use std::sync::{OnceLock, mpsc};
    use std::time::Duration;
    use windows_service::service::{
        ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
        ServiceType,
    };
    use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
    use windows_service::{define_windows_service, service_dispatcher};

    pub const SERVICE_NAME: &str = "KeelService";
    static SERVICE_HOME: OnceLock<Option<PathBuf>> = OnceLock::new();

    define_windows_service!(ffi_service_main, service_main);

    pub fn run_as_windows_service(home: Option<PathBuf>) -> Result<()> {
        let _ = SERVICE_HOME.set(home);
        service_dispatcher::start(SERVICE_NAME, ffi_service_main)?;
        Ok(())
    }

    fn service_main(_args: Vec<OsString>) {
        let _ = run_service_inner();
    }

    fn run_service_inner() -> Result<()> {
        let (stop_tx, stop_rx) = mpsc::channel::<()>();

        let status_handle = service_control_handler::register(
            SERVICE_NAME,
            move |control_event| match control_event {
                ServiceControl::Stop | ServiceControl::Shutdown => {
                    let _ = stop_tx.send(());
                    ServiceControlHandlerResult::NoError
                }
                ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
                _ => ServiceControlHandlerResult::NotImplemented,
            },
        )?;

        status_handle.set_service_status(ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: ServiceState::Running,
            controls_accepted: ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
            exit_code: ServiceExitCode::Win32(0),
            checkpoint: 0,
            wait_hint: Duration::default(),
            process_id: None,
        })?;

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;

        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        std::thread::spawn(move || {
            let _ = stop_rx.recv();
            let _ = shutdown_tx.send(());
        });

        let home = SERVICE_HOME.get().cloned().flatten();
        let run_result = rt.block_on(crate::run_daemon(false, true, home, shutdown_rx));

        let exit_code = if run_result.is_ok() {
            ServiceExitCode::Win32(0)
        } else {
            ServiceExitCode::ServiceSpecific(1)
        };

        status_handle.set_service_status(ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: ServiceState::Stopped,
            controls_accepted: ServiceControlAccept::empty(),
            exit_code,
            checkpoint: 0,
            wait_hint: Duration::default(),
            process_id: None,
        })?;

        run_result
    }
}

#[cfg(windows)]
pub use win_svc::run_as_windows_service;

#[cfg(not(windows))]
pub fn run_as_windows_service(_home: Option<std::path::PathBuf>) -> anyhow::Result<()> {
    anyhow::bail!("--service mode is only supported on Windows")
}
