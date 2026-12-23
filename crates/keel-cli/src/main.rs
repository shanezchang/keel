use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use keel_core::compiler::compile_mihomo_config;
use keel_core::config::{KeelConfig, KeelPaths, default_template_toml};
use keel_core::doctor::{probe_http, run_doctor};
use keel_core::ledger::Ledger;
use keel_core::mihomo::{MihomoClient, validate_mihomo_config};
use keel_core::snapshot::sync_all_sources;
use serde::Serialize;
use serde_json::Value;
use std::fs;
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "keel",
    version,
    about = "Resilient Rust proxy supervisor, zero-trust subscription compiler, and network watchdog"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Create local keel.toml template under %LOCALAPPDATA%\Keel
    Init {
        #[arg(long)]
        force: bool,
    },
    /// Fetch sources, compile sovereign runtime.yaml, validate with core, and hot-reload
    Sync {
        #[arg(long)]
        offline: bool,
    },
    /// Show live daemon, core, and active group status
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Switch a selector group to a target node and flush stale connections
    Switch { group: String, node: String },
    /// Audit host network hygiene, WinINET, NIC power saving, DNS, and live probes
    Doctor {
        #[arg(long)]
        json: bool,
    },
    /// Run live direct and proxied latency probes
    Test,
    /// Show recent sync, probe, failover, and restart events from SQLite ledger
    Events {
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Serialize)]
struct StatusReport {
    keel_home: String,
    daemon_reachable: bool,
    daemon: Option<Value>,
    core_reachable: bool,
    core_version: Option<String>,
    active_connections: Option<usize>,
    groups: Vec<(String, String)>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let paths = KeelPaths::resolve()?;

    match cli.command {
        Commands::Init { force } => cmd_init(&paths, force),
        Commands::Sync { offline } => cmd_sync(&paths, offline).await,
        Commands::Status { json } => cmd_status(&paths, json).await,
        Commands::Switch { group, node } => cmd_switch(&paths, &group, &node).await,
        Commands::Doctor { json } => cmd_doctor(&paths, json).await,
        Commands::Test => cmd_test(&paths).await,
        Commands::Events { limit, json } => cmd_events(&paths, limit, json),
    }
}

fn cmd_init(paths: &KeelPaths, force: bool) -> Result<()> {
    paths.ensure_dirs()?;
    let cfg_path = paths.config_file();
    if cfg_path.exists() && !force {
        println!(
            "Config already exists at {} (pass --force to overwrite).",
            cfg_path.display()
        );
    } else {
        fs::write(&cfg_path, default_template_toml())
            .with_context(|| format!("failed to write {}", cfg_path.display()))?;
        println!("Created config template at {}", cfg_path.display());
    }
    let _ = paths.ensure_control_secret()?;
    println!("State directory ready at {}", paths.home.display());
    Ok(())
}

async fn cmd_sync(paths: &KeelPaths, offline: bool) -> Result<()> {
    let cfg = load_config_or_hint(paths)?;
    let secret = paths.ensure_control_secret()?;

    let (nodes, outcomes) = sync_all_sources(&cfg, paths, offline).await?;
    for o in &outcomes {
        let note = o
            .message
            .as_deref()
            .map(|m| format!(" ({m})"))
            .unwrap_or_default();
        println!(
            "  [{}] {}: {} nodes{}",
            o.status, o.source, o.node_count, note
        );
    }

    if nodes.is_empty() {
        bail!("sync produced 0 valid proxy nodes; aborting without modifying runtime.yaml");
    }

    let (yaml, summary) = compile_mihomo_config(&cfg, &nodes, &secret, &paths.core_dir())?;
    let candidate = paths.candidate_file();
    fs::write(&candidate, &yaml)?;

    if let Some(bin) = cfg.resolve_core_binary() {
        validate_mihomo_config(&bin, &paths.core_dir(), &candidate)?;
        println!("Core validation passed via {}", bin.display());
    } else {
        println!("WARN: mihomo binary not found; skipped `mihomo -t` validation");
    }

    let runtime = paths.runtime_file();
    fs::rename(&candidate, &runtime)?;
    println!(
        "Compiled {} -> {} nodes (primary={}, backup={}, fallback={}, residential={}), {} groups",
        runtime.display(),
        summary.total_nodes,
        summary.primary_nodes,
        summary.backup_nodes,
        summary.fallback_nodes,
        summary.residential_nodes,
        summary.groups.len()
    );

    if let Ok(ledger) = Ledger::open(&paths.db_file()) {
        let _ = ledger.record(
            "sync",
            "info",
            &format!(
                "compiled {} nodes across {} groups",
                summary.total_nodes,
                summary.groups.len()
            ),
            serde_json::to_string(&outcomes).ok().as_deref(),
        );
    }

    if let Ok(client) = MihomoClient::new(&cfg.core.controller_addr, &secret) {
        match client.reload_config(&runtime).await {
            Ok(()) => println!("Hot-reloaded running core via {}", cfg.core.controller_addr),
            Err(_) => println!("No running core reloaded (start `keeld` to apply automatically)"),
        }
    }

    Ok(())
}

async fn cmd_status(paths: &KeelPaths, as_json: bool) -> Result<()> {
    let cfg = load_config_or_default(paths);
    let secret = paths.ensure_control_secret().unwrap_or_default();

    let daemon = fetch_daemon_status(&cfg.watchdog.control_addr, &secret).await;
    let client = MihomoClient::new(&cfg.core.controller_addr, &secret)?;

    let core_version = client.version().await.ok().map(|v| v.version);
    let active_connections = client.connections_count().await.ok();
    let mut groups = Vec::new();
    if let Ok(proxies) = client.proxies().await {
        for key in ["Select", "Auto-Failover", "AI-Dev", "Residential"] {
            if let Some(info) = proxies.get(key)
                && let Some(now) = &info.now
            {
                groups.push((key.to_string(), now.clone()));
            }
        }
    }

    let report = StatusReport {
        keel_home: paths.home.display().to_string(),
        daemon_reachable: daemon.is_some(),
        daemon,
        core_reachable: core_version.is_some(),
        core_version,
        active_connections,
        groups,
    };

    if as_json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }

    println!("Keel Home : {}", report.keel_home);
    println!(
        "Daemon    : {}",
        if report.daemon_reachable {
            "running"
        } else {
            "not running"
        }
    );
    if let Some(d) = &report.daemon {
        println!(
            "Watchdog  : phase={} pid={} last_probe_ms={} switches={} restarts={}",
            d["phase"].as_str().unwrap_or("?"),
            d["core_pid"]
                .as_u64()
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".to_string()),
            d["last_probe_ms"]
                .as_u64()
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".to_string()),
            d["switches_count"].as_u64().unwrap_or(0),
            d["restarts_count"].as_u64().unwrap_or(0),
        );
    }
    println!(
        "Core      : {}",
        report.core_version.as_deref().unwrap_or("unreachable")
    );
    if let Some(c) = report.active_connections {
        println!("Conns     : {c}");
    }
    for (g, now) in &report.groups {
        println!("Group     : {g} -> {now}");
    }
    Ok(())
}

async fn cmd_switch(paths: &KeelPaths, group: &str, node: &str) -> Result<()> {
    let cfg = load_config_or_hint(paths)?;
    let secret = paths.ensure_control_secret()?;
    let client = MihomoClient::new(&cfg.core.controller_addr, &secret)?;

    client.select_proxy(group, node).await?;
    let _ = client.close_all_connections().await;
    println!("Switched `{group}` -> `{node}` and closed stale connections.");

    if let Ok(ledger) = Ledger::open(&paths.db_file()) {
        let _ = ledger.record(
            "switch",
            "info",
            &format!("manual switch `{group}` -> `{node}`"),
            None,
        );
    }
    Ok(())
}

async fn cmd_doctor(paths: &KeelPaths, as_json: bool) -> Result<()> {
    let cfg = load_config_or_default(paths);
    let report = run_doctor(&cfg, paths).await?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    for item in &report.checks {
        println!(
            "[{:<4}] {:<14} {}",
            item.status.to_ascii_uppercase(),
            item.name,
            item.detail
        );
    }
    Ok(())
}

async fn cmd_test(paths: &KeelPaths) -> Result<()> {
    let cfg = load_config_or_default(paths);
    let proxy = format!("http://127.0.0.1:{}", cfg.core.mixed_port);
    let checks = [
        probe_http("direct", &cfg.watchdog.direct_probe_url, None).await,
        probe_http(
            "google",
            "http://www.gstatic.com/generate_204",
            Some(&proxy),
        )
        .await,
        probe_http(
            "cloudflare",
            "https://cp.cloudflare.com/generate_204",
            Some(&proxy),
        )
        .await,
        probe_http("github", "https://api.github.com/zen", Some(&proxy)).await,
    ];
    for c in checks {
        println!(
            "[{:<4}] {:<10} {}",
            c.status.to_ascii_uppercase(),
            c.name,
            c.detail
        );
    }
    Ok(())
}

fn cmd_events(paths: &KeelPaths, limit: usize, as_json: bool) -> Result<()> {
    let ledger = Ledger::open(&paths.db_file())?;
    let events = ledger.recent(limit)?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&events)?);
        return Ok(());
    }
    if events.is_empty() {
        println!("No events recorded yet.");
        return Ok(());
    }
    for ev in events {
        println!(
            "{} [{:<5}] {:<8} {}",
            ev.ts,
            ev.severity.to_ascii_uppercase(),
            ev.kind,
            ev.summary
        );
    }
    Ok(())
}

async fn fetch_daemon_status(control_addr: &str, secret: &str) -> Option<Value> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(2))
        .build()
        .ok()?;
    let url = format!("http://{control_addr}/status");
    let resp = client.get(&url).bearer_auth(secret).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json().await.ok()
}

fn load_config_or_hint(paths: &KeelPaths) -> Result<KeelConfig> {
    let cfg_path = paths.config_file();
    if !cfg_path.exists() {
        bail!(
            "config not found at {}; run `keel init` first",
            cfg_path.display()
        );
    }
    KeelConfig::load(&cfg_path)
}

fn load_config_or_default(paths: &KeelPaths) -> KeelConfig {
    let cfg_path = paths.config_file();
    if cfg_path.exists() {
        KeelConfig::load(&cfg_path).unwrap_or_default()
    } else {
        KeelConfig::default()
    }
}
