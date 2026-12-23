use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use keel_core::assets::{inspect_assets, install_mihomo_and_geodata, install_zashboard_ui};
use keel_core::compiler::compile_mihomo_config;
use keel_core::config::{KeelConfig, KeelPaths, default_template_toml};
use keel_core::doctor::{probe_http, run_doctor};
use keel_core::ledger::Ledger;
use keel_core::mihomo::{MihomoClient, validate_mihomo_config};
use keel_core::snapshot::sync_all_sources;
use keel_core::wininet;
use serde::Serialize;
use serde_json::Value;
use std::fs;
use std::process::Command;
use std::time::Duration;

const WINDOWS_SERVICE_NAME: &str = "KeelService";
const FIREWALL_RULE_NAME: &str = "Keel Proxy Core (mihomo)";

#[derive(Parser)]
#[command(
    name = "keel",
    version,
    about = "Resilient Rust proxy supervisor, zero-trust subscription compiler, and network watchdog"
)]
struct Cli {
    /// Target isolated shadow mode (ports 17899/19097/17898, TUN disabled, WinINET untouched)
    #[arg(long, global = true)]
    shadow: bool,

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
    /// Switch a selector group to a target node and flush only that group's proxied connections
    Switch { group: String, node: String },
    /// Audit host network hygiene, firewall, WinINET, NIC power saving, DNS, and live probes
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
    /// Manage standalone proxy core binary and geodata assets
    Core {
        #[command(subcommand)]
        action: CoreAction,
    },
    /// Manage optional Zashboard static Web UI
    Ui {
        #[command(subcommand)]
        action: UiAction,
    },
    /// Manage Windows WinINET system proxy (HKCU)
    Proxy {
        #[command(subcommand)]
        action: ProxyAction,
    },
    /// Manage KeelService Windows Service and core firewall rule (Administrator required for mutations)
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
}

#[derive(Subcommand)]
enum CoreAction {
    /// Inspect standalone core and geodata status under %LOCALAPPDATA%\Keel\core
    Status,
    /// Download official mihomo binary and MetaCubeX geodata into %LOCALAPPDATA%\Keel\core
    Install {
        /// Optional proxy port to route downloads through (e.g. 7897)
        #[arg(long)]
        proxy_port: Option<u16>,
    },
}

#[derive(Subcommand)]
enum UiAction {
    /// Download official Zashboard static Web UI into %LOCALAPPDATA%\Keel\core\ui
    Install {
        /// Optional proxy port to route downloads through (e.g. 7897)
        #[arg(long)]
        proxy_port: Option<u16>,
    },
}

#[derive(Subcommand)]
enum ProxyAction {
    /// Show current WinINET system proxy state
    Status,
    /// Enable WinINET system proxy pointing to Keel mixed_port
    On,
    /// Disable WinINET system proxy cleanly
    Off,
}

#[derive(Subcommand)]
enum ServiceAction {
    /// Query Windows Service state
    Status,
    /// Register KeelService with network dependencies and add core firewall rule (Administrator required)
    Install {
        /// Explicit path to keeld.exe (defaults to sibling keeld.exe next to keel.exe)
        #[arg(long)]
        keeld_path: Option<String>,
    },
    /// Remove KeelService and core firewall rule (Administrator required)
    Uninstall,
    /// Start KeelService (Administrator required)
    Start,
    /// Stop KeelService (Administrator required)
    Stop,
}

#[derive(Serialize)]
struct StatusReport {
    keel_home: String,
    shadow_mode: bool,
    zashboard_url: Option<String>,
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
        Commands::Sync { offline } => cmd_sync(&paths, cli.shadow, offline).await,
        Commands::Status { json } => cmd_status(&paths, cli.shadow, json).await,
        Commands::Switch { group, node } => cmd_switch(&paths, cli.shadow, &group, &node).await,
        Commands::Doctor { json } => cmd_doctor(&paths, cli.shadow, json).await,
        Commands::Test => cmd_test(&paths, cli.shadow).await,
        Commands::Events { limit, json } => cmd_events(&paths, limit, json),
        Commands::Core { action } => cmd_core(&paths, action).await,
        Commands::Ui { action } => cmd_ui(&paths, action).await,
        Commands::Proxy { action } => cmd_proxy(&paths, action),
        Commands::Service { action } => cmd_service(&paths, action),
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

async fn cmd_sync(paths: &KeelPaths, shadow: bool, offline: bool) -> Result<()> {
    let raw_cfg = load_config_or_hint(paths)?;
    let cfg = if shadow {
        raw_cfg.with_shadow_mode()
    } else {
        raw_cfg
    };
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
        bail!("sync produced 0 valid proxy nodes; aborting without modifying runtime config");
    }

    let (yaml, summary) = compile_mihomo_config(&cfg, &nodes, &secret, &paths.core_dir())?;
    let candidate = paths.candidate_file();
    fs::write(&candidate, &yaml)?;

    if let Some(bin) = cfg.resolve_core_binary(paths) {
        validate_mihomo_config(&bin, &paths.core_dir(), &candidate)?;
        println!("Core validation passed via {}", bin.display());
    } else {
        println!("WARN: mihomo binary not found; skipped `mihomo -t` validation");
    }

    let runtime = if shadow {
        paths.shadow_runtime_file()
    } else {
        paths.runtime_file()
    };

    let previous_yaml = if !shadow && runtime.exists() {
        let prev = fs::read_to_string(&runtime).ok();
        let _ = fs::copy(&runtime, paths.last_good_runtime_file());
        prev
    } else {
        None
    };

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
                "compiled {} nodes across {} groups{}",
                summary.total_nodes,
                summary.groups.len(),
                if shadow { " (shadow)" } else { "" }
            ),
            serde_json::to_string(&outcomes).ok().as_deref(),
        );
    }

    if let Ok(client) = MihomoClient::new(&cfg.core.controller_addr, &secret) {
        if client.version().await.is_ok() {
            match client.reload_config_payload(&yaml).await {
                Ok(()) => println!("Hot-reloaded running core via {}", cfg.core.controller_addr),
                Err(err) => {
                    println!("WARN: hot-reload failed: {err}");
                    if let Some(prev) = previous_yaml {
                        let _ = fs::write(&runtime, &prev);
                        let _ = client.reload_config_payload(&prev).await;
                        println!("Rolled back runtime.yaml to previous last-good snapshot.");
                    }
                }
            }
        } else {
            println!(
                "No running core reloaded (start `keeld{}` to apply)",
                if shadow { " --shadow" } else { "" }
            );
        }
    }

    Ok(())
}

async fn cmd_status(paths: &KeelPaths, shadow: bool, as_json: bool) -> Result<()> {
    let raw_cfg = load_config_or_default(paths);
    let cfg = if shadow {
        raw_cfg.with_shadow_mode()
    } else {
        raw_cfg
    };
    let secret = paths.ensure_control_secret().unwrap_or_default();

    let daemon = fetch_daemon_status(&cfg.watchdog.control_addr, &secret).await;
    let client = MihomoClient::new(&cfg.core.controller_addr, &secret)?;

    let core_version = client.version().await.ok().map(|v| v.version);
    let active_connections = client.connections_count().await.ok();
    let mut groups = Vec::new();
    if let Ok(proxies) = client.proxies().await {
        for key in [
            "Select",
            "Auto-Failover",
            "AI-Dev",
            "AI-Auto",
            "Residential",
        ] {
            if let Some(info) = proxies.get(key)
                && let Some(now) = &info.now
            {
                groups.push((key.to_string(), now.clone()));
            }
        }
    }

    let zashboard_url = if paths.ui_dir().join("index.html").exists() {
        Some(format!("http://{}/ui/", cfg.core.controller_addr))
    } else {
        None
    };

    let report = StatusReport {
        keel_home: paths.home.display().to_string(),
        shadow_mode: shadow,
        zashboard_url,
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

    println!(
        "Keel Home : {}{}",
        report.keel_home,
        if shadow { " [shadow]" } else { "" }
    );
    if let Some(ui) = &report.zashboard_url {
        println!("Zashboard : {ui}");
    }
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
            "Watchdog  : phase={} pid={} mem_mb={} last_probe_ms={} switches={} restarts={}",
            d["phase"].as_str().unwrap_or("?"),
            d["core_pid"]
                .as_u64()
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".to_string()),
            d["core_memory_mb"]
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

async fn cmd_switch(paths: &KeelPaths, shadow: bool, group: &str, node: &str) -> Result<()> {
    let raw_cfg = load_config_or_hint(paths)?;
    let cfg = if shadow {
        raw_cfg.with_shadow_mode()
    } else {
        raw_cfg
    };
    let secret = paths.ensure_control_secret()?;
    let client = MihomoClient::new(&cfg.core.controller_addr, &secret)?;

    client.select_proxy(group, node).await?;
    let closed = client
        .close_proxied_connections(Some(group))
        .await
        .unwrap_or(0);
    println!(
        "Switched `{group}` -> `{node}` and closed {closed} proxied connections (DIRECT untouched)."
    );

    if let Ok(ledger) = Ledger::open(&paths.db_file()) {
        let _ = ledger.record(
            "switch",
            "info",
            &format!("manual switch `{group}` -> `{node}` (closed {closed} proxied conns)"),
            None,
        );
    }
    Ok(())
}

async fn cmd_doctor(paths: &KeelPaths, shadow: bool, as_json: bool) -> Result<()> {
    let raw_cfg = load_config_or_default(paths);
    let cfg = if shadow {
        raw_cfg.with_shadow_mode()
    } else {
        raw_cfg
    };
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

async fn cmd_test(paths: &KeelPaths, shadow: bool) -> Result<()> {
    let raw_cfg = load_config_or_default(paths);
    let cfg = if shadow {
        raw_cfg.with_shadow_mode()
    } else {
        raw_cfg
    };
    let proxy = format!("http://127.0.0.1:{}", cfg.core.mixed_port);
    let checks = [
        probe_http("direct", &cfg.watchdog.direct_probe_url, None).await,
        probe_http(
            "google",
            "https://www.gstatic.com/generate_204",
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
            "{} [{:<5}] {:<20} {}",
            ev.ts,
            ev.severity.to_ascii_uppercase(),
            ev.kind,
            ev.summary
        );
    }
    Ok(())
}

async fn cmd_core(paths: &KeelPaths, action: CoreAction) -> Result<()> {
    match action {
        CoreAction::Status => {
            let st = inspect_assets(paths);
            println!(
                "Core binary : {} ({})",
                if st.standalone_core_present {
                    "installed"
                } else {
                    "missing"
                },
                st.standalone_core_path
            );
            println!(
                "Geo assets  : Country.mmdb={} geoip.dat={} geosite.dat={}",
                st.country_mmdb_present, st.geoip_dat_present, st.geosite_dat_present
            );
            println!(
                "Zashboard   : {}",
                if st.zashboard_present {
                    "installed"
                } else {
                    "not installed"
                }
            );
            Ok(())
        }
        CoreAction::Install { proxy_port } => {
            let port = proxy_port.or_else(|| {
                wininet::get_status()
                    .ok()
                    .filter(|s| s.enabled)
                    .and_then(|s| s.server.rsplit_once(':')?.1.parse::<u16>().ok())
            });
            println!("Downloading official mihomo release and MetaCubeX geodata...");
            let tag = install_mihomo_and_geodata(paths, port).await?;
            println!(
                "Installed standalone mihomo {tag} and geodata into {}",
                paths.core_dir().display()
            );
            Ok(())
        }
    }
}

async fn cmd_ui(paths: &KeelPaths, action: UiAction) -> Result<()> {
    match action {
        UiAction::Install { proxy_port } => {
            let port = proxy_port.or_else(|| {
                wininet::get_status()
                    .ok()
                    .filter(|s| s.enabled)
                    .and_then(|s| s.server.rsplit_once(':')?.1.parse::<u16>().ok())
            });
            println!("Downloading official Zashboard release...");
            let tag = install_zashboard_ui(paths, port).await?;
            println!(
                "Installed Zashboard {tag} into {}. Run `keel sync` to expose it at /ui.",
                paths.ui_dir().display()
            );
            Ok(())
        }
    }
}

fn cmd_proxy(paths: &KeelPaths, action: ProxyAction) -> Result<()> {
    match action {
        ProxyAction::Status => {
            let st = wininet::get_status()?;
            println!("WinINET Enabled : {}", st.enabled);
            println!("WinINET Server  : {}", st.server);
            println!("WinINET Bypass  : {}", st.bypass);
            Ok(())
        }
        ProxyAction::On => {
            let cfg = load_config_or_default(paths);
            wininet::enable_proxy(cfg.core.mixed_port)?;
            println!(
                "Enabled WinINET system proxy -> 127.0.0.1:{}",
                cfg.core.mixed_port
            );
            Ok(())
        }
        ProxyAction::Off => {
            wininet::disable_proxy()?;
            println!("Disabled WinINET system proxy.");
            Ok(())
        }
    }
}

fn cmd_service(paths: &KeelPaths, action: ServiceAction) -> Result<()> {
    if !cfg!(windows) {
        bail!("Windows Service commands are only supported on Windows");
    }
    match action {
        ServiceAction::Status => {
            let out = Command::new("sc.exe")
                .args(["query", WINDOWS_SERVICE_NAME])
                .output()
                .context("failed to invoke sc.exe")?;
            print!("{}", String::from_utf8_lossy(&out.stdout));
            if !out.status.success() {
                eprint!("{}", String::from_utf8_lossy(&out.stderr));
            }
            Ok(())
        }
        ServiceAction::Install { keeld_path } => {
            let bin = match keeld_path {
                Some(p) => std::path::PathBuf::from(p),
                None => std::env::current_exe()?
                    .parent()
                    .context("cannot resolve executable directory")?
                    .join("keeld.exe"),
            };
            if !bin.exists() {
                bail!("keeld binary not found at {}", bin.display());
            }
            let home_env = paths.home.display().to_string();
            let bin_path_arg = format!("\"{}\" --service --home \"{home_env}\"", bin.display());
            let out = Command::new("sc.exe")
                .args([
                    "create",
                    WINDOWS_SERVICE_NAME,
                    "binPath=",
                    &bin_path_arg,
                    "start=",
                    "auto",
                    "depend=",
                    "NlaSvc/Dhcp/Netman",
                    "DisplayName=",
                    "Keel Proxy Supervisor",
                ])
                .output()
                .context("failed to invoke sc.exe create")?;
            if !out.status.success() {
                bail!(
                    "sc.exe create failed (run from an elevated terminal): {}",
                    String::from_utf8_lossy(&out.stdout).trim()
                );
            }
            let _ = Command::new("sc.exe")
                .args([
                    "failure",
                    WINDOWS_SERVICE_NAME,
                    "reset=",
                    "86400",
                    "actions=",
                    "restart/5000/restart/10000/restart/30000",
                ])
                .output();

            // Add Windows Defender Firewall Inbound Allow rule required by mixed/system TUN stacks.
            let cfg = load_config_or_default(paths);
            if let Some(core_bin) = cfg.resolve_core_binary(paths) {
                ensure_firewall_rule(&core_bin)?;
                println!(
                    "Added Windows Firewall Inbound Allow rule `{FIREWALL_RULE_NAME}` for {}",
                    core_bin.display()
                );
            }

            println!(
                "Registered {WINDOWS_SERVICE_NAME} (depend=NlaSvc/Dhcp/Netman) -> {bin_path_arg}"
            );
            Ok(())
        }
        ServiceAction::Uninstall => {
            let _ = remove_firewall_rule();
            run_sc(&["delete", WINDOWS_SERVICE_NAME])?;
            println!("Removed {WINDOWS_SERVICE_NAME} and firewall rule `{FIREWALL_RULE_NAME}`.");
            Ok(())
        }
        ServiceAction::Start => run_sc(&["start", WINDOWS_SERVICE_NAME]),
        ServiceAction::Stop => run_sc(&["stop", WINDOWS_SERVICE_NAME]),
    }
}

fn ensure_firewall_rule(core_bin: &std::path::Path) -> Result<()> {
    let _ = remove_firewall_rule();
    let prog_arg = format!("program={}", core_bin.display());
    let name_arg = format!("name={FIREWALL_RULE_NAME}");
    let out = Command::new("netsh")
        .args([
            "advfirewall",
            "firewall",
            "add",
            "rule",
            &name_arg,
            "dir=in",
            "action=allow",
            &prog_arg,
            "profile=any",
            "enable=yes",
        ])
        .output()
        .context("failed to invoke netsh advfirewall")?;
    if !out.status.success() {
        bail!(
            "failed to add firewall rule (run from an elevated terminal): {}",
            String::from_utf8_lossy(&out.stdout).trim()
        );
    }
    Ok(())
}

fn remove_firewall_rule() -> Result<()> {
    let name_arg = format!("name={FIREWALL_RULE_NAME}");
    let _ = Command::new("netsh")
        .args(["advfirewall", "firewall", "delete", "rule", &name_arg])
        .output();
    Ok(())
}

fn run_sc(args: &[&str]) -> Result<()> {
    let out = Command::new("sc.exe")
        .args(args)
        .output()
        .context("failed to invoke sc.exe")?;
    print!("{}", String::from_utf8_lossy(&out.stdout));
    if !out.status.success() {
        bail!(
            "sc.exe {} failed (run from an elevated terminal): {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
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
