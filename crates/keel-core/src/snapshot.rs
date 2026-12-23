use crate::config::{KeelConfig, KeelPaths, SourceConfig, SourceKind};
use crate::parser::{ProxyNode, deduplicate_nodes, extract_nodes};
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceSnapshot {
    pub source: String,
    pub fetched_at: DateTime<Utc>,
    pub nodes: Vec<ProxyNode>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SourceSyncOutcome {
    pub source: String,
    pub status: String,
    pub node_count: usize,
    pub used_snapshot: bool,
    pub message: Option<String>,
}

pub async fn sync_all_sources(
    cfg: &KeelConfig,
    paths: &KeelPaths,
    offline: bool,
) -> Result<(Vec<ProxyNode>, Vec<SourceSyncOutcome>)> {
    paths.ensure_dirs()?;

    let mut all_nodes = Vec::new();
    let mut outcomes = Vec::new();

    for source in cfg.sources.iter().filter(|s| s.enabled) {
        let outcome = sync_one_source(cfg, paths, source, offline).await;
        match outcome {
            Ok((mut nodes, report)) => {
                all_nodes.append(&mut nodes);
                outcomes.push(report);
            }
            Err(err) => {
                outcomes.push(SourceSyncOutcome {
                    source: source.name.clone(),
                    status: "error".to_string(),
                    node_count: 0,
                    used_snapshot: false,
                    message: Some(err.to_string()),
                });
            }
        }
    }

    Ok((deduplicate_nodes(all_nodes), outcomes))
}

async fn sync_one_source(
    cfg: &KeelConfig,
    paths: &KeelPaths,
    source: &SourceConfig,
    offline: bool,
) -> Result<(Vec<ProxyNode>, SourceSyncOutcome)> {
    if source.kind == SourceKind::LocalYaml {
        let path = source
            .path
            .as_deref()
            .with_context(|| format!("local source {} is missing `path`", source.name))?;
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read local source file {path}"))?;
        let nodes = extract_nodes(&raw, source)?;
        save_snapshot(paths, &source.name, &nodes)?;
        let count = nodes.len();
        return Ok((
            nodes,
            SourceSyncOutcome {
                source: source.name.clone(),
                status: "ok".to_string(),
                node_count: count,
                used_snapshot: false,
                message: None,
            },
        ));
    }

    if offline {
        let snap = load_snapshot(paths, &source.name)?;
        let count = snap.nodes.len();
        return Ok((
            snap.nodes,
            SourceSyncOutcome {
                source: source.name.clone(),
                status: "snapshot".to_string(),
                node_count: count,
                used_snapshot: true,
                message: Some(format!(
                    "offline reuse from {}",
                    snap.fetched_at.to_rfc3339()
                )),
            },
        ));
    }

    let url = source
        .url
        .as_deref()
        .with_context(|| format!("remote source {} is missing `url`", source.name))?;

    match fetch_remote_payload(url, cfg.core.mixed_port).await {
        Ok(payload) => match extract_nodes(&payload, source) {
            Ok(nodes) if !nodes.is_empty() => {
                save_snapshot(paths, &source.name, &nodes)?;
                let count = nodes.len();
                Ok((
                    nodes,
                    SourceSyncOutcome {
                        source: source.name.clone(),
                        status: "ok".to_string(),
                        node_count: count,
                        used_snapshot: false,
                        message: None,
                    },
                ))
            }
            Ok(_) => {
                fallback_to_snapshot(paths, &source.name, "remote payload yielded 0 valid nodes")
            }
            Err(parse_err) => {
                fallback_to_snapshot(paths, &source.name, &format!("parse error: {parse_err}"))
            }
        },
        Err(fetch_err) => {
            fallback_to_snapshot(paths, &source.name, &format!("fetch error: {fetch_err}"))
        }
    }
}

fn fallback_to_snapshot(
    paths: &KeelPaths,
    source_name: &str,
    reason: &str,
) -> Result<(Vec<ProxyNode>, SourceSyncOutcome)> {
    match load_snapshot(paths, source_name) {
        Ok(snap) => {
            let count = snap.nodes.len();
            Ok((
                snap.nodes,
                SourceSyncOutcome {
                    source: source_name.to_string(),
                    status: "degraded_snapshot".to_string(),
                    node_count: count,
                    used_snapshot: true,
                    message: Some(format!(
                        "{reason}; preserved last-known-good snapshot ({})",
                        snap.fetched_at.to_rfc3339()
                    )),
                },
            ))
        }
        Err(_) => bail!("{reason}; no snapshot available"),
    }
}

async fn fetch_remote_payload(url: &str, mixed_port: u16) -> Result<String> {
    let direct_client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(12))
        .user_agent("clash.meta/keel")
        .build()?;

    let proxy_url = format!("http://127.0.0.1:{mixed_port}");
    let proxied_client = reqwest::Client::builder()
        .proxy(reqwest::Proxy::all(&proxy_url)?)
        .timeout(Duration::from_secs(18))
        .user_agent("clash.meta/keel")
        .build()?;

    // Try direct first (2 attempts), then fall back to local proxy (2 attempts).
    let mut last_err = String::new();
    for (label, client) in [("direct", &direct_client), ("proxy", &proxied_client)] {
        for attempt in 1..=2u8 {
            match client.get(url).send().await {
                Ok(resp) if resp.status().is_success() => match resp.text().await {
                    Ok(body) if !body.trim().is_empty() => return Ok(body),
                    Ok(_) => last_err = format!("{label} attempt {attempt}: empty body"),
                    Err(e) => last_err = format!("{label} attempt {attempt}: {e}"),
                },
                Ok(resp) => {
                    last_err = format!("{label} attempt {attempt}: HTTP {}", resp.status());
                }
                Err(e) => {
                    last_err = format!("{label} attempt {attempt}: {e}");
                }
            }
            if attempt == 1 {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    }

    bail!("subscription fetch failed ({last_err})")
}

pub fn save_snapshot(paths: &KeelPaths, source_name: &str, nodes: &[ProxyNode]) -> Result<()> {
    let target = snapshot_path(paths, source_name);
    let tmp = target.with_extension("json.tmp");
    let snap = SourceSnapshot {
        source: source_name.to_string(),
        fetched_at: Utc::now(),
        nodes: nodes.to_vec(),
    };
    let json = serde_json::to_string_pretty(&snap)?;
    fs::write(&tmp, json)?;
    fs::rename(&tmp, &target)?;
    Ok(())
}

pub fn load_snapshot(paths: &KeelPaths, source_name: &str) -> Result<SourceSnapshot> {
    let target = snapshot_path(paths, source_name);
    let data = fs::read_to_string(&target)
        .with_context(|| format!("snapshot not found at {}", target.display()))?;
    let snap: SourceSnapshot = serde_json::from_str(&data)?;
    Ok(snap)
}

fn snapshot_path(paths: &KeelPaths, source_name: &str) -> PathBuf {
    let safe: String = source_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    paths.snapshots_dir().join(format!("{safe}.json"))
}
