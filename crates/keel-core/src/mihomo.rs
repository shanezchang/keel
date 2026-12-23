use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoreVersion {
    pub version: String,
    #[serde(default)]
    pub meta: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyInfo {
    pub name: String,
    #[serde(rename = "type")]
    pub proxy_type: String,
    pub now: Option<String>,
    #[serde(default)]
    pub all: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct ProxiesResponse {
    proxies: HashMap<String, ProxyInfo>,
}

#[derive(Debug, Clone, Deserialize)]
struct DelayResponse {
    delay: u64,
}

#[derive(Debug, Clone, Deserialize)]
struct ConnectionsResponse {
    #[serde(default)]
    connections: Vec<ActiveConnection>,
}

#[derive(Debug, Clone, Deserialize)]
struct ActiveConnection {
    id: String,
    #[serde(default)]
    chains: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct MihomoClient {
    base_url: String,
    secret: String,
    http: reqwest::Client,
}

impl MihomoClient {
    pub fn new(controller_addr: &str, secret: &str) -> Result<Self> {
        let base_url = if controller_addr.starts_with("http://") {
            controller_addr.trim_end_matches('/').to_string()
        } else {
            format!("http://{}", controller_addr.trim_end_matches('/'))
        };
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(6))
            .build()?;
        Ok(Self {
            base_url,
            secret: secret.to_string(),
            http,
        })
    }

    fn auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if self.secret.is_empty() {
            req
        } else {
            req.bearer_auth(&self.secret)
        }
    }

    pub async fn version(&self) -> Result<CoreVersion> {
        let url = format!("{}/version", self.base_url);
        let resp = self.auth(self.http.get(&url)).send().await?;
        if !resp.status().is_success() {
            bail!("mihomo /version returned {}", resp.status());
        }
        Ok(resp.json().await?)
    }

    pub async fn proxies(&self) -> Result<HashMap<String, ProxyInfo>> {
        let url = format!("{}/proxies", self.base_url);
        let resp = self.auth(self.http.get(&url)).send().await?;
        if !resp.status().is_success() {
            bail!("mihomo /proxies returned {}", resp.status());
        }
        let body: ProxiesResponse = resp.json().await?;
        Ok(body.proxies)
    }

    pub async fn select_proxy(&self, group: &str, node: &str) -> Result<()> {
        let encoded_group = encode_path_segment(group);
        let url = format!("{}/proxies/{encoded_group}", self.base_url);
        let resp = self
            .auth(self.http.put(&url))
            .json(&json!({ "name": node }))
            .send()
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            bail!("failed to switch group `{group}` to `{node}` ({status}): {text}");
        }
        Ok(())
    }

    /// Closes only proxied connections matching `target_chain` (or all non-DIRECT
    /// connections when `None`), leaving DIRECT traffic (SSH, LAN, local apps) intact.
    pub async fn close_proxied_connections(&self, target_chain: Option<&str>) -> Result<usize> {
        let url = format!("{}/connections", self.base_url);
        let resp = self.auth(self.http.get(&url)).send().await?;
        if !resp.status().is_success() {
            bail!("mihomo GET /connections returned {}", resp.status());
        }
        let body: ConnectionsResponse = resp.json().await?;
        let ids: Vec<String> = body
            .connections
            .into_iter()
            .filter(|c| should_close_connection(&c.chains, target_chain))
            .map(|c| c.id)
            .collect();

        let mut closed = 0usize;
        for id in ids {
            let del_url = format!("{}/connections/{}", self.base_url, encode_path_segment(&id));
            if let Ok(r) = self.auth(self.http.delete(&del_url)).send().await
                && r.status().is_success()
            {
                closed += 1;
            }
        }
        Ok(closed)
    }

    pub async fn test_proxy_delay(
        &self,
        name: &str,
        test_url: &str,
        timeout_ms: u64,
    ) -> Result<u64> {
        let encoded = encode_path_segment(name);
        let url = format!("{}/proxies/{encoded}/delay", self.base_url);
        let resp = self
            .auth(self.http.get(&url))
            .query(&[("url", test_url), ("timeout", &timeout_ms.to_string())])
            .timeout(Duration::from_millis(timeout_ms + 1500))
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("delay test failed for `{name}` ({})", resp.status());
        }
        let body: DelayResponse = resp.json().await?;
        Ok(body.delay)
    }

    /// Triggers concurrent latency refresh across all members of a proxy group.
    pub async fn test_group_delay(
        &self,
        group: &str,
        test_url: &str,
        timeout_ms: u64,
    ) -> Result<HashMap<String, u64>> {
        let encoded = encode_path_segment(group);
        let url = format!("{}/group/{encoded}/delay", self.base_url);
        let resp = self
            .auth(self.http.get(&url))
            .query(&[("url", test_url), ("timeout", &timeout_ms.to_string())])
            .timeout(Duration::from_millis(timeout_ms + 2000))
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("group delay test failed for `{group}` ({})", resp.status());
        }
        let body: HashMap<String, u64> = resp.json().await?;
        Ok(body)
    }

    pub async fn reload_config_payload(&self, yaml_content: &str) -> Result<()> {
        let url = format!("{}/configs?force=true", self.base_url);
        let resp = self
            .auth(self.http.put(&url))
            .json(&json!({ "path": "", "payload": yaml_content }))
            .send()
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            bail!("mihomo hot reload failed ({status}): {body}");
        }
        Ok(())
    }

    pub async fn connections_count(&self) -> Result<usize> {
        let url = format!("{}/connections", self.base_url);
        let resp = self.auth(self.http.get(&url)).send().await?;
        if !resp.status().is_success() {
            bail!("mihomo GET /connections returned {}", resp.status());
        }
        let val: Value = resp.json().await?;
        Ok(val
            .get("connections")
            .and_then(|c| c.as_array())
            .map(|a| a.len())
            .unwrap_or(0))
    }
}

pub fn should_close_connection(chains: &[String], target_chain: Option<&str>) -> bool {
    if chains.is_empty() {
        return false;
    }
    if chains
        .iter()
        .any(|c| c.eq_ignore_ascii_case("DIRECT") || c.eq_ignore_ascii_case("REJECT"))
    {
        return false;
    }
    match target_chain {
        Some(target) => chains.iter().any(|c| c == target),
        None => true,
    }
}

pub fn validate_mihomo_config(binary: &Path, core_dir: &Path, candidate: &Path) -> Result<()> {
    let output = Command::new(binary)
        .arg("-t")
        .arg("-d")
        .arg(core_dir)
        .arg("-f")
        .arg(candidate)
        .output()
        .with_context(|| format!("failed to execute {}", binary.display()))?;

    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "mihomo config validation failed (exit {:?}):\n{}\n{}",
            output.status.code(),
            stdout.trim(),
            stderr.trim()
        );
    }
    Ok(())
}

fn encode_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char);
            }
            _ => {
                out.push_str(&format!("%{b:02X}"));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_closes_direct_or_unrelated_connections() {
        let direct = vec!["DIRECT".to_string()];
        assert!(!should_close_connection(&direct, None));
        assert!(!should_close_connection(&direct, Some("Select")));

        let ai_conn = vec![
            "VPS-9929".to_string(),
            "AI-Auto".to_string(),
            "AI-Dev".to_string(),
        ];
        assert!(!should_close_connection(&ai_conn, Some("Select")));
        assert!(should_close_connection(&ai_conn, Some("AI-Dev")));
        assert!(should_close_connection(&ai_conn, None));

        let select_conn = vec![
            "US-01".to_string(),
            "Auto-Failover".to_string(),
            "Select".to_string(),
        ];
        assert!(should_close_connection(&select_conn, Some("Select")));
    }
}
