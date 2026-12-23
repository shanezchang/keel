use crate::supervisor::CoreSupervisor;
use chrono::{DateTime, Utc};
use keel_core::config::{KeelConfig, KeelPaths};
use keel_core::ledger::Ledger;
use keel_core::mihomo::MihomoClient;
use serde::Serialize;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, RwLock};
use tracing::{error, info, warn};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchdogPhase {
    Starting,
    Healthy,
    Degraded,
    Failover,
    IspDown,
    Restarting,
}

#[derive(Debug, Clone, Serialize)]
pub struct WatchdogSnapshot {
    pub phase: WatchdogPhase,
    pub shadow_mode: bool,
    pub started_at: DateTime<Utc>,
    pub last_probe_at: Option<DateTime<Utc>>,
    pub last_probe_ms: Option<u64>,
    pub consecutive_failures: u32,
    pub switches_count: u64,
    pub restarts_count: u64,
    pub active_selection: Option<String>,
    pub core_pid: Option<u32>,
    pub core_memory_mb: Option<u64>,
}

impl Default for WatchdogSnapshot {
    fn default() -> Self {
        Self {
            phase: WatchdogPhase::Starting,
            shadow_mode: false,
            started_at: Utc::now(),
            last_probe_at: None,
            last_probe_ms: None,
            consecutive_failures: 0,
            switches_count: 0,
            restarts_count: 0,
            active_selection: None,
            core_pid: None,
            core_memory_mb: None,
        }
    }
}

pub async fn run_watchdog_loop(
    cfg: KeelConfig,
    paths: KeelPaths,
    secret: String,
    supervisor: Arc<Mutex<CoreSupervisor>>,
    state: Arc<RwLock<WatchdogSnapshot>>,
) {
    let mihomo = match MihomoClient::new(&cfg.core.controller_addr, &secret) {
        Ok(c) => c,
        Err(e) => {
            error!("watchdog failed to initialize mihomo client: {e}");
            return;
        }
    };

    let interval = Duration::from_secs(cfg.watchdog.interval_secs.max(5));
    let retry_delay = Duration::from_secs(cfg.watchdog.retry_delay_secs.max(1));
    let timeout = Duration::from_millis(cfg.watchdog.probe_timeout_ms.max(1000));
    let proxy_url = format!("http://127.0.0.1:{}", cfg.core.mixed_port);
    let mut mem_breach_streak: u32 = 0;

    // Brief warm-up window after core spawn.
    tokio::time::sleep(Duration::from_secs(2)).await;

    loop {
        // 1. Ensure child process is alive and sample RSS memory.
        {
            let mut sup = supervisor.lock().await;
            if !sup.is_alive() {
                warn!("proxy core process exited unexpectedly; restarting");
                match sup.restart() {
                    Ok(pid) => {
                        let mut s = state.write().await;
                        s.phase = WatchdogPhase::Restarting;
                        s.restarts_count += 1;
                        s.core_pid = Some(pid);
                        mem_breach_streak = 0;
                        record_ledger(
                            &paths,
                            "restart",
                            "warn",
                            &format!("proxy core exited unexpectedly; respawned PID {pid}"),
                        );
                    }
                    Err(e) => {
                        error!("failed to restart proxy core: {e}");
                    }
                }
                tokio::time::sleep(Duration::from_secs(3)).await;
                continue;
            }

            let mem_mb = sup.memory_mb();
            {
                let mut s = state.write().await;
                s.core_pid = sup.pid();
                s.core_memory_mb = mem_mb;
            }

            // Memory ceiling guard: restart core cleanly after 3 consecutive readings above limit.
            if let Some(mb) = mem_mb
                && cfg.watchdog.max_memory_mb > 0
                && mb > cfg.watchdog.max_memory_mb
            {
                mem_breach_streak += 1;
                if mem_breach_streak >= 3 {
                    warn!(
                        mem_mb = mb,
                        limit_mb = cfg.watchdog.max_memory_mb,
                        "proxy core exceeded memory ceiling; restarting gracefully"
                    );
                    if let Ok(pid) = sup.restart() {
                        let mut s = state.write().await;
                        s.phase = WatchdogPhase::Restarting;
                        s.restarts_count += 1;
                        s.core_pid = Some(pid);
                        mem_breach_streak = 0;
                        record_ledger(
                            &paths,
                            "memory_restart",
                            "warn",
                            &format!(
                                "core RSS {mb}MB exceeded {}MB ceiling; restarted (PID {pid})",
                                cfg.watchdog.max_memory_mb
                            ),
                        );
                    }
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    continue;
                }
            } else {
                mem_breach_streak = 0;
            }
        }

        if !cfg.watchdog.enabled {
            tokio::time::sleep(interval).await;
            continue;
        }

        // 2. Run proxied probe.
        match probe_proxy(&proxy_url, &cfg.watchdog.proxy_probe_urls, timeout).await {
            Ok(ms) => {
                let selection = current_selection(&mihomo, &cfg.watchdog.primary_group).await;
                let mut s = state.write().await;
                let recovered =
                    s.phase != WatchdogPhase::Healthy && s.phase != WatchdogPhase::Starting;
                s.phase = WatchdogPhase::Healthy;
                s.last_probe_at = Some(Utc::now());
                s.last_probe_ms = Some(ms);
                s.consecutive_failures = 0;
                if selection.is_some() {
                    s.active_selection = selection.clone();
                }
                if recovered {
                    info!(ms, selection = ?selection, "network connectivity recovered");
                    record_ledger(
                        &paths,
                        "probe",
                        "info",
                        &format!("connectivity recovered ({ms}ms)"),
                    );
                }
            }
            Err(first_err) => {
                warn!("initial proxy probe failed: {first_err}; retrying shortly");
                {
                    let mut s = state.write().await;
                    s.phase = WatchdogPhase::Degraded;
                    s.last_probe_at = Some(Utc::now());
                    s.consecutive_failures += 1;
                }

                tokio::time::sleep(retry_delay).await;

                if let Ok(ms) =
                    probe_proxy(&proxy_url, &cfg.watchdog.proxy_probe_urls, timeout).await
                {
                    let mut s = state.write().await;
                    s.phase = WatchdogPhase::Healthy;
                    s.last_probe_at = Some(Utc::now());
                    s.last_probe_ms = Some(ms);
                    s.consecutive_failures = 0;
                    tokio::time::sleep(interval).await;
                    continue;
                }

                let failures = {
                    let mut s = state.write().await;
                    s.consecutive_failures += 1;
                    s.consecutive_failures
                };

                if failures >= cfg.watchdog.fail_threshold {
                    if !probe_direct(&cfg.watchdog.direct_probe_url, timeout).await {
                        let mut s = state.write().await;
                        if s.phase != WatchdogPhase::IspDown {
                            warn!("direct ISP probe failed; pausing failover until link returns");
                            record_ledger(
                                &paths,
                                "isp_down",
                                "error",
                                "direct connectivity failed; skipping proxy failover",
                            );
                        }
                        s.phase = WatchdogPhase::IspDown;
                        tokio::time::sleep(interval).await;
                        continue;
                    }

                    state.write().await.phase = WatchdogPhase::Failover;
                    match attempt_failover(&mihomo, &cfg, timeout).await {
                        Some((target, ms)) => {
                            let mut s = state.write().await;
                            s.phase = WatchdogPhase::Healthy;
                            s.consecutive_failures = 0;
                            s.switches_count += 1;
                            s.active_selection = Some(target.clone());
                            s.last_probe_ms = Some(ms);
                            info!(target = %target, ms, "watchdog failover succeeded");
                            record_ledger(
                                &paths,
                                "failover",
                                "warn",
                                &format!(
                                    "switched `{}` to `{target}` ({ms}ms) and flushed stale connections",
                                    cfg.watchdog.primary_group
                                ),
                            );
                        }
                        None => {
                            warn!("no healthy candidate responded; escalating to core restart");
                            let mut sup = supervisor.lock().await;
                            if let Ok(pid) = sup.restart() {
                                let mut s = state.write().await;
                                s.phase = WatchdogPhase::Restarting;
                                s.restarts_count += 1;
                                s.consecutive_failures = 0;
                                s.core_pid = Some(pid);
                                record_ledger(
                                    &paths,
                                    "restart",
                                    "error",
                                    &format!(
                                        "all failover candidates failed; restarted core (PID {pid})"
                                    ),
                                );
                            }
                        }
                    }
                }
            }
        }

        tokio::time::sleep(interval).await;
    }
}

async fn attempt_failover(
    mihomo: &MihomoClient,
    cfg: &KeelConfig,
    timeout: Duration,
) -> Option<(String, u64)> {
    let proxies = mihomo.proxies().await.ok()?;
    let group_info = proxies.get(&cfg.watchdog.primary_group)?;
    let current = group_info.now.as_deref().unwrap_or("");
    let test_url = cfg
        .watchdog
        .proxy_probe_urls
        .first()
        .map(String::as_str)
        .unwrap_or("http://www.gstatic.com/generate_204");

    let mut best: Option<(String, u64)> = None;
    for candidate in &group_info.all {
        if candidate == current || candidate == "DIRECT" || candidate == "REJECT" {
            continue;
        }
        if let Ok(delay) = mihomo
            .test_proxy_delay(candidate, test_url, timeout.as_millis() as u64)
            .await
            && best.as_ref().is_none_or(|(_, best_ms)| delay < *best_ms)
        {
            best = Some((candidate.clone(), delay));
        }
    }

    let (chosen, ms) = best?;
    mihomo
        .select_proxy(&cfg.watchdog.primary_group, &chosen)
        .await
        .ok()?;
    let _ = mihomo.close_all_connections().await;
    Some((chosen, ms))
}

async fn current_selection(mihomo: &MihomoClient, group: &str) -> Option<String> {
    let proxies = mihomo.proxies().await.ok()?;
    proxies.get(group).and_then(|g| g.now.clone())
}

async fn probe_proxy(proxy_url: &str, urls: &[String], timeout: Duration) -> Result<u64, String> {
    let proxy = reqwest::Proxy::all(proxy_url).map_err(|e| e.to_string())?;
    let client = reqwest::Client::builder()
        .proxy(proxy)
        .timeout(timeout)
        .build()
        .map_err(|e| e.to_string())?;

    let mut last_err = "no probe URLs configured".to_string();
    for url in urls {
        let started = Instant::now();
        match client.get(url).send().await {
            Ok(resp) if resp.status().is_success() || resp.status().is_redirection() => {
                return Ok(started.elapsed().as_millis() as u64);
            }
            Ok(resp) => {
                last_err = format!("{url} returned HTTP {}", resp.status());
            }
            Err(e) => {
                last_err = format!("{url}: {e}");
            }
        }
    }
    Err(last_err)
}

async fn probe_direct(url: &str, timeout: Duration) -> bool {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(timeout)
        .build()
    else {
        return false;
    };
    match client.get(url).send().await {
        Ok(resp) => resp.status().is_success() || resp.status().is_redirection(),
        Err(_) => false,
    }
}

fn record_ledger(paths: &KeelPaths, kind: &str, severity: &str, summary: &str) {
    if let Ok(ledger) = Ledger::open(&paths.db_file()) {
        let _ = ledger.record(kind, severity, summary, None);
    }
}
