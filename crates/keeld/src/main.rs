mod control;
mod service;
mod supervisor;
mod watchdog;

use anyhow::{Context, Result, bail};
use clap::Parser;
use keel_core::config::{KeelConfig, KeelPaths};
use keel_core::ledger::Ledger;
use keel_core::wininet;
use std::net::UdpSocket;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use supervisor::CoreSupervisor;
use tokio::sync::{Mutex, RwLock, oneshot};
use tracing::{error, info, warn};
use watchdog::WatchdogSnapshot;

#[derive(Parser)]
#[command(
    name = "keeld",
    version,
    about = "Keel background proxy supervisor daemon"
)]
struct Args {
    /// Run in isolated shadow mode (ports 17899/19097/17898, TUN disabled, WinINET untouched)
    #[arg(long)]
    shadow: bool,

    /// Run under the Windows Service Control Manager (SCM)
    #[arg(long)]
    service: bool,

    /// Explicit Keel state directory (overrides KEEL_HOME / %LOCALAPPDATA%\Keel)
    #[arg(long)]
    home: Option<PathBuf>,
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let args = Args::parse();

    if args.service {
        return service::run_as_windows_service(args.home);
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    rt.block_on(async move {
        let (tx, rx) = oneshot::channel::<()>();
        tokio::spawn(async move {
            let _ = tokio::signal::ctrl_c().await;
            let _ = tx.send(());
        });
        run_daemon(args.shadow, false, args.home, rx).await
    })
}

pub async fn run_daemon(
    shadow: bool,
    is_windows_service: bool,
    home_override: Option<PathBuf>,
    shutdown_rx: oneshot::Receiver<()>,
) -> Result<()> {
    let paths = match home_override {
        Some(dir) => KeelPaths::from_root(dir),
        None => KeelPaths::resolve()?,
    };
    paths.ensure_dirs()?;

    let cfg_path = paths.config_file();
    if !cfg_path.exists() {
        bail!(
            "config not found at {}; run `keel init` first",
            cfg_path.display()
        );
    }

    let raw_cfg = KeelConfig::load(&cfg_path)?;
    let cfg = if shadow {
        raw_cfg.with_shadow_mode()
    } else {
        raw_cfg
    };

    let runtime_path = if shadow {
        paths.shadow_runtime_file()
    } else {
        paths.runtime_file()
    };
    if !runtime_path.exists() {
        bail!(
            "runtime config not found at {}; run `keel sync{}` first",
            runtime_path.display(),
            if shadow { " --shadow" } else { "" }
        );
    }

    // Wait briefly for host IPv4 routing table during early Windows boot.
    if is_windows_service {
        wait_for_network_ready(Duration::from_secs(30)).await;
    }

    let core_binary = cfg
        .resolve_core_binary(&paths)
        .context("mihomo binary not found; run `keel core install` or set `core.binary_path`")?;
    let secret = paths.ensure_control_secret()?;

    let mut sup = CoreSupervisor::new(
        core_binary,
        paths.core_dir(),
        runtime_path.clone(),
        paths.core_log_file(),
    );
    let pid = sup.start()?;

    let managed_wininet = !shadow && !is_windows_service && cfg.core.manage_wininet;
    if managed_wininet {
        if let Err(e) = wininet::enable_proxy(cfg.core.mixed_port) {
            warn!("failed to enable WinINET proxy: {e}");
        } else {
            info!(port = cfg.core.mixed_port, "enabled WinINET system proxy");
        }
    }

    if let Ok(ledger) = Ledger::open(&paths.db_file()) {
        let mode_label = if shadow {
            "shadow"
        } else if is_windows_service {
            "service"
        } else {
            "live"
        };
        let _ = ledger.record(
            "start",
            "info",
            &format!("keeld ({mode_label}) started supervising proxy core (PID {pid})"),
            None,
        );
    }

    let state = Arc::new(RwLock::new(WatchdogSnapshot {
        shadow_mode: shadow,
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

    let sync_handle = tokio::spawn(watchdog::run_auto_sync_loop(
        cfg.clone(),
        paths.clone(),
        runtime_path.clone(),
        secret.clone(),
        shadow,
    ));

    let api_handle = tokio::spawn({
        let cfg = cfg.clone();
        let paths = paths.clone();
        let runtime_path = runtime_path.clone();
        let secret = secret.clone();
        let state = Arc::clone(&state);
        async move {
            if let Err(e) =
                control::run_control_server(cfg, paths, runtime_path, secret, state).await
            {
                error!("control API terminated: {e}");
            }
        }
    });

    info!(
        shadow,
        mixed_port = cfg.core.mixed_port,
        control_api = %cfg.watchdog.control_addr,
        "keeld running"
    );

    let _ = shutdown_rx.await;
    info!("received shutdown signal; stopping proxy core");

    wd_handle.abort();
    sync_handle.abort();
    api_handle.abort();
    supervisor.lock().await.stop();

    if managed_wininet {
        if let Err(e) = wininet::disable_proxy() {
            warn!("failed to disable WinINET proxy on shutdown: {e}");
        } else {
            info!("disabled WinINET system proxy cleanly");
        }
    }

    Ok(())
}

async fn wait_for_network_ready(max_wait: Duration) {
    let deadline = Instant::now() + max_wait;
    while Instant::now() < deadline {
        if has_routable_ipv4() {
            return;
        }
        warn!("waiting for physical IPv4 route before starting proxy core...");
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    warn!("proceeding with core startup after network readiness wait elapsed");
}

fn has_routable_ipv4() -> bool {
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else {
        return false;
    };
    if sock.connect("223.5.5.5:53").is_err() {
        return false;
    }
    matches!(sock.local_addr(), Ok(addr) if !addr.ip().is_loopback() && !addr.ip().is_unspecified())
}
