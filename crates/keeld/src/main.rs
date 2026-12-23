mod control;
mod supervisor;
mod watchdog;

use anyhow::{Context, Result, bail};
use keel_core::config::{KeelConfig, KeelPaths};
use keel_core::ledger::Ledger;
use std::sync::Arc;
use supervisor::CoreSupervisor;
use tokio::sync::{Mutex, RwLock};
use tracing::{error, info};
use watchdog::WatchdogSnapshot;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let paths = KeelPaths::resolve()?;
    paths.ensure_dirs()?;

    let cfg_path = paths.config_file();
    if !cfg_path.exists() {
        bail!(
            "config not found at {}; run `keel init` first",
            cfg_path.display()
        );
    }
    let cfg = KeelConfig::load(&cfg_path)?;

    let runtime_path = paths.runtime_file();
    if !runtime_path.exists() {
        bail!(
            "runtime config not found at {}; run `keel sync` first",
            runtime_path.display()
        );
    }

    let core_binary = cfg
        .resolve_core_binary()
        .context("mihomo binary not found; set `core.binary_path` in keel.toml")?;
    let secret = paths.ensure_control_secret()?;

    let mut sup = CoreSupervisor::new(core_binary, paths.core_dir(), runtime_path);
    let pid = sup.start()?;

    if let Ok(ledger) = Ledger::open(&paths.db_file()) {
        let _ = ledger.record(
            "start",
            "info",
            &format!("keeld started supervising proxy core (PID {pid})"),
            None,
        );
    }

    let state = Arc::new(RwLock::new(WatchdogSnapshot {
        core_pid: Some(pid),
        ..WatchdogSnapshot::default()
    }));
    let supervisor = Arc::new(Mutex::new(sup));

    let wd_handle = tokio::spawn(watchdog::run_watchdog_loop(
        cfg.clone(),
        paths.clone(),
        secret.clone(),
        Arc::clone(&supervisor),
        Arc::clone(&state),
    ));

    let api_handle = tokio::spawn({
        let cfg = cfg.clone();
        let paths = paths.clone();
        let secret = secret.clone();
        let state = Arc::clone(&state);
        async move {
            if let Err(e) = control::run_control_server(cfg, paths, secret, state).await {
                error!("control API terminated: {e}");
            }
        }
    });

    info!("keeld running; press Ctrl+C to shut down cleanly");
    tokio::signal::ctrl_c().await?;
    info!("received shutdown signal; stopping proxy core");

    wd_handle.abort();
    api_handle.abort();
    supervisor.lock().await.stop();
    Ok(())
}
