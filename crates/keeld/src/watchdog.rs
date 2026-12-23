use crate::supervisor::CoreSupervisor;
use chrono::{DateTime, Utc};
use keel_core::compiler::compile_mihomo_config;
use keel_core::config::{KeelConfig, KeelPaths};
use keel_core::ledger::Ledger;
use keel_core::mihomo::{MihomoClient, validate_mihomo_config};
use keel_core::snapshot::sync_all_sources;
use serde::Serialize;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, RwLock};
use tokio::task::JoinSet;
use tracing::{error, info, warn};

const CRASH_BACKOFF_SECS: &[u64] = &[3, 6, 15, 30, 60];
const PREFERRED_FAILOVER_GROUPS: &[&str] = &[
    "Auto-Failover",
    "Auto-Fastest",
    "Fallback-VPS",
    "Backup-Auto",
    "Primary-Auto",
    "US",
    "SG",
    "JP",
    "HK",
    "TW",
    "EU",
];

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
    let mut crash_streak: usize = 0;
    let mut last_spawn_at = Instant::now();
    let mut was_isp_down = false;

    tokio::time::sleep(Duration::from_secs(2)).await;

    loop {
        // 1. Ensure child process is alive with crash-loop exponential backoff.
        {
            let mut sup = supervisor.lock().await;
            if !sup.is_alive() {
                if last_spawn_at.elapsed() >= Duration::from_secs(60) {
                    crash_streak = 0;
                }
                let delay = CRASH_BACKOFF_SECS[crash_streak.min(CRASH_BACKOFF_SECS.len() - 1)];
                crash_streak += 1;
                warn!(
                    crash_streak,
                    backoff_secs = delay,
                    "proxy core exited unexpectedly; waiting before respawn"
                );
                drop(sup);
                tokio::time::sleep(Duration::from_secs(delay)).await;

                let mut sup = supervisor.lock().await;
                match sup.restart() {
                    Ok(pid) => {
                        last_spawn_at = Instant::now();
                        mem_breach_streak = 0;
                        let mut s = state.write().await;
                        s.phase = WatchdogPhase::Restarting;
                        s.restarts_count += 1;
                        s.core_pid = Some(pid);
                        record_ledger(
                            &paths,
                            "restart",
                            "warn",
                            &format!(
                                "proxy core exited; respawned PID {pid} (crash_streak={crash_streak})"
                            ),
                        );
                    }
                    Err(e) => {
                        error!("failed to restart proxy core: {e}");
                    }
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }

            if last_spawn_at.elapsed() >= Duration::from_secs(60) {
                crash_streak = 0;
            }

            let mem_mb = sup.memory_mb();
            {
                let mut s = state.write().await;
                s.core_pid = sup.pid();
                s.core_memory_mb = mem_mb;
            }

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
                        last_spawn_at = Instant::now();
                        mem_breach_streak = 0;
                        let mut s = state.write().await;
                        s.phase = WatchdogPhase::Restarting;
                        s.restarts_count += 1;
                        s.core_pid = Some(pid);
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
                was_isp_down = false;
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
                    was_isp_down = false;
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
                        was_isp_down = true;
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

                    // If ISP just recovered from an outage and proxy is still wedged,
                    // restart core cleanly so Windows TUN routes rebuild immediately.
                    if was_isp_down {
                        was_isp_down = false;
                        warn!(
                            "ISP recovered from outage but proxy remains wedged; restarting core to rebuild routes"
                        );
                        let mut sup = supervisor.lock().await;
                        if let Ok(pid) = sup.restart() {
                            last_spawn_at = Instant::now();
                            let mut s = state.write().await;
                            s.phase = WatchdogPhase::Restarting;
                            s.restarts_count += 1;
                            s.consecutive_failures = 0;
                            s.core_pid = Some(pid);
                            record_ledger(
                                &paths,
                                "isp_recovery_restart",
                                "warn",
                                &format!(
                                    "restarted core (PID {pid}) after ISP recovery to refresh TUN routes"
                                ),
                            );
                        }
                        tokio::time::sleep(Duration::from_secs(3)).await;
                        continue;
                    }

                    state.write().await.phase = WatchdogPhase::Failover;
                    match attempt_failover(&mihomo, &cfg, &proxy_url, timeout).await {
                        Some((target, ms, closed)) => {
                            let mut s = state.write().await;
                            s.phase = WatchdogPhase::Healthy;
                            s.consecutive_failures = 0;
                            s.switches_count += 1;
                            s.active_selection = Some(target.clone());
                            s.last_probe_ms = Some(ms);
                            info!(target = %target, ms, closed, "watchdog failover succeeded");
                            record_ledger(
                                &paths,
                                "failover",
                                "warn",
                                &format!(
                                    "switched `{}` to `{target}` ({ms}ms); closed {closed} proxied connections (DIRECT untouched)",
                                    cfg.watchdog.primary_group
                                ),
                            );
                        }
                        None => {
                            warn!("no healthy candidate responded; escalating to core restart");
                            let mut sup = supervisor.lock().await;
                            if let Ok(pid) = sup.restart() {
                                last_spawn_at = Instant::now();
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

pub async fn run_auto_sync_loop(
    cfg: KeelConfig,
    paths: KeelPaths,
    runtime_path: PathBuf,
    secret: String,
    shadow: bool,
) {
    if cfg.watchdog.auto_sync_interval_hours == 0 {
        return;
    }
    let period = Duration::from_secs(cfg.watchdog.auto_sync_interval_hours.saturating_mul(3600));
    loop {
        tokio::time::sleep(period).await;
        info!("starting scheduled background subscription sync");
        let latest_cfg = match KeelConfig::load(&paths.config_file()) {
            Ok(c) => {
                if shadow {
                    c.with_shadow_mode()
                } else {
                    c
                }
            }
            Err(e) => {
                warn!("auto-sync skipped: failed to reload keel.toml: {e}");
                continue;
            }
        };

        let Ok((nodes, _)) = sync_all_sources(&latest_cfg, &paths, false).await else {
            warn!("auto-sync failed while fetching sources; keeping existing runtime");
            continue;
        };
        if nodes.is_empty() {
            warn!("auto-sync yielded 0 nodes; keeping existing runtime");
            continue;
        }

        let Ok((yaml, summary)) =
            compile_mihomo_config(&latest_cfg, &nodes, &secret, &paths.core_dir())
        else {
            warn!("auto-sync failed to compile config");
            continue;
        };

        let candidate = paths.candidate_file();
        if fs::write(&candidate, &yaml).is_err() {
            continue;
        }
        if let Some(bin) = latest_cfg.resolve_core_binary(&paths)
            && let Err(e) = validate_mihomo_config(&bin, &paths.core_dir(), &candidate)
        {
            warn!("auto-sync candidate failed `mihomo -t`: {e}");
            let _ = fs::remove_file(&candidate);
            continue;
        }

        let prev = if !shadow && runtime_path.exists() {
            let p = fs::read_to_string(&runtime_path).ok();
            let _ = fs::copy(&runtime_path, paths.last_good_runtime_file());
            p
        } else {
            None
        };

        if fs::rename(&candidate, &runtime_path).is_err() {
            continue;
        }

        if let Ok(client) = MihomoClient::new(&latest_cfg.core.controller_addr, &secret) {
            match client.reload_config_payload(&yaml).await {
                Ok(()) => {
                    info!(
                        nodes = summary.total_nodes,
                        "scheduled auto-sync reloaded running core"
                    );
                    record_ledger(
                        &paths,
                        "auto_sync",
                        "info",
                        &format!(
                            "auto-synced {} nodes across {} groups",
                            summary.total_nodes,
                            summary.groups.len()
                        ),
                    );
                }
                Err(e) => {
                    warn!("auto-sync hot reload failed: {e}; restoring last-good");
                    if let Some(old_yaml) = prev {
                        let _ = fs::write(&runtime_path, &old_yaml);
                        let _ = client.reload_config_payload(&old_yaml).await;
                    }
                }
            }
        }
    }
}

async fn attempt_failover(
    mihomo: &MihomoClient,
    cfg: &KeelConfig,
    proxy_url: &str,
    timeout: Duration,
) -> Option<(String, u64, usize)> {
    let proxies = mihomo.proxies().await.ok()?;
    let group_info = proxies.get(&cfg.watchdog.primary_group)?;
    let current = group_info.now.as_deref().unwrap_or("");
    let test_url = cfg
        .watchdog
        .proxy_probe_urls
        .first()
        .map(String::as_str)
        .unwrap_or("https://www.gstatic.com/generate_204");
    let timeout_ms = timeout.as_millis() as u64;

    // Step 1: If currently on an auto group (e.g. Auto-Failover), force Mihomo to
    // refresh that group's internal latencies first before leaving Auto-Failover.
    if matches!(current, "Auto-Failover" | "Auto-Fastest" | "Primary-Auto")
        && mihomo
            .test_group_delay(current, test_url, timeout_ms)
            .await
            .is_ok()
    {
        let closed = mihomo
            .close_proxied_connections(Some(&cfg.watchdog.primary_group))
            .await
            .unwrap_or(0);
        tokio::time::sleep(Duration::from_millis(400)).await;
        if let Ok(ms) = probe_proxy(proxy_url, &cfg.watchdog.proxy_probe_urls, timeout).await {
            return Some((current.to_string(), ms, closed));
        }
    }

    // Step 2: Concurrently probe preferred alternate groups first (fast wall-clock ceiling).
    let mut candidates: Vec<String> = PREFERRED_FAILOVER_GROUPS
        .iter()
        .filter(|g| **g != current && group_info.all.iter().any(|a| a == *g))
        .map(|g| (*g).to_string())
        .collect();

    if candidates.is_empty() {
        candidates = group_info
            .all
            .iter()
            .filter(|c| c.as_str() != current && c.as_str() != "DIRECT" && c.as_str() != "REJECT")
            .take(12)
            .cloned()
            .collect();
    }

    let mut join_set = JoinSet::new();
    for cand in candidates {
        let client = mihomo.clone();
        let url = test_url.to_string();
        join_set.spawn(async move {
            let delay = client
                .test_proxy_delay(&cand, &url, timeout_ms)
                .await
                .ok()?;
            Some((cand, delay))
        });
    }

    let mut best: Option<(String, u64)> = None;
    while let Some(res) = join_set.join_next().await {
        if let Ok(Some((cand, delay))) = res
            && best.as_ref().is_none_or(|(_, best_ms)| delay < *best_ms)
        {
            best = Some((cand, delay));
        }
    }

    let (chosen, ms) = best?;
    mihomo
        .select_proxy(&cfg.watchdog.primary_group, &chosen)
        .await
        .ok()?;
    let closed = mihomo
        .close_proxied_connections(Some(&cfg.watchdog.primary_group))
        .await
        .unwrap_or(0);
    Some((chosen, ms, closed))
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
