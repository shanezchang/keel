use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct KeelPaths {
    pub home: PathBuf,
}

impl KeelPaths {
    pub fn resolve() -> Result<Self> {
        if let Ok(custom) = std::env::var("KEEL_HOME")
            && !custom.trim().is_empty()
        {
            return Ok(Self {
                home: PathBuf::from(custom),
            });
        }
        let base =
            dirs::data_local_dir().context("failed to resolve local application data dir")?;
        Ok(Self {
            home: base.join("Keel"),
        })
    }

    pub fn from_root(home: PathBuf) -> Self {
        Self { home }
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        fs::create_dir_all(&self.home)?;
        fs::create_dir_all(self.snapshots_dir())?;
        fs::create_dir_all(self.core_dir())?;
        Ok(())
    }

    pub fn config_file(&self) -> PathBuf {
        self.home.join("keel.toml")
    }

    pub fn runtime_file(&self) -> PathBuf {
        self.home.join("runtime.yaml")
    }

    pub fn candidate_file(&self) -> PathBuf {
        self.home.join("runtime.candidate.yaml")
    }

    pub fn secret_file(&self) -> PathBuf {
        self.home.join("control.secret")
    }

    pub fn db_file(&self) -> PathBuf {
        self.home.join("keel.db")
    }

    pub fn snapshots_dir(&self) -> PathBuf {
        self.home.join("snapshots")
    }

    pub fn core_dir(&self) -> PathBuf {
        self.home.join("core")
    }

    pub fn ensure_control_secret(&self) -> Result<String> {
        self.ensure_dirs()?;
        let path = self.secret_file();
        if path.exists() {
            let existing = fs::read_to_string(&path)
                .with_context(|| format!("failed to read {}", path.display()))?;
            let trimmed = existing.trim();
            if !trimmed.is_empty() {
                return Ok(trimmed.to_string());
            }
        }
        let generated = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        fs::write(&path, format!("{generated}\n"))
            .with_context(|| format!("failed to write {}", path.display()))?;
        Ok(generated)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct KeelConfig {
    pub core: CoreConfig,
    pub tun: TunConfig,
    pub dns: DnsConfig,
    pub watchdog: WatchdogConfig,
    pub routing: RoutingConfig,
    #[serde(default)]
    pub sources: Vec<SourceConfig>,
}

impl KeelConfig {
    pub fn load(path: &Path) -> Result<Self> {
        let content = fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        let cfg: Self = toml::from_str(&content)
            .with_context(|| format!("failed to parse TOML in {}", path.display()))?;
        Ok(cfg)
    }

    pub fn resolve_core_binary(&self) -> Option<PathBuf> {
        if let Some(explicit) = &self.core.binary_path {
            let path = PathBuf::from(explicit);
            if path.exists() {
                return Some(path);
            }
        }
        let candidates = [
            "mihomo.exe",
            "mihomo",
            r"D:\App\Clash Verge\verge-mihomo.exe",
            r"C:\Program Files\Clash Verge\verge-mihomo.exe",
        ];
        for cand in candidates {
            let p = PathBuf::from(cand);
            if p.exists() {
                return Some(p);
            }
        }
        None
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CoreConfig {
    pub engine: String,
    pub binary_path: Option<String>,
    pub mixed_port: u16,
    pub controller_addr: String,
    pub log_level: String,
    pub ipv6: bool,
    pub tcp_concurrent: bool,
    pub unified_delay: bool,
}

impl Default for CoreConfig {
    fn default() -> Self {
        Self {
            engine: "mihomo".to_string(),
            binary_path: None,
            mixed_port: 7897,
            controller_addr: "127.0.0.1:9097".to_string(),
            log_level: "info".to_string(),
            ipv6: false,
            tcp_concurrent: true,
            unified_delay: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TunConfig {
    pub enable: bool,
    pub stack: String,
    pub mtu: u16,
    pub strict_route: bool,
}

impl Default for TunConfig {
    fn default() -> Self {
        Self {
            enable: true,
            stack: "mixed".to_string(),
            mtu: 1500,
            strict_route: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DnsConfig {
    pub listen: String,
    pub fake_ip_range: String,
    pub prefer_h3: bool,
    pub default_nameservers: Vec<String>,
    pub domestic_nameservers: Vec<String>,
    pub overseas_fallback: Vec<String>,
    pub extra_fake_ip_filter: Vec<String>,
}

impl Default for DnsConfig {
    fn default() -> Self {
        Self {
            listen: "127.0.0.1:1053".to_string(),
            fake_ip_range: "198.18.0.1/16".to_string(),
            prefer_h3: false,
            default_nameservers: vec!["223.5.5.5".to_string(), "119.29.29.29".to_string()],
            domestic_nameservers: vec![
                "https://dns.alidns.com/dns-query".to_string(),
                "https://doh.pub/dns-query".to_string(),
            ],
            overseas_fallback: vec![
                "https://1.1.1.1/dns-query".to_string(),
                "https://8.8.8.8/dns-query".to_string(),
                "tls://1.0.0.1:853".to_string(),
            ],
            extra_fake_ip_filter: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WatchdogConfig {
    pub enabled: bool,
    pub control_addr: String,
    pub interval_secs: u64,
    pub retry_delay_secs: u64,
    pub fail_threshold: u32,
    pub probe_timeout_ms: u64,
    pub max_memory_mb: u64,
    pub direct_probe_url: String,
    pub proxy_probe_urls: Vec<String>,
    pub primary_group: String,
}

impl Default for WatchdogConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            control_addr: "127.0.0.1:17897".to_string(),
            interval_secs: 20,
            retry_delay_secs: 3,
            fail_threshold: 2,
            probe_timeout_ms: 5000,
            max_memory_mb: 512,
            direct_probe_url: "https://www.baidu.com".to_string(),
            proxy_probe_urls: vec![
                "http://www.gstatic.com/generate_204".to_string(),
                "https://cp.cloudflare.com/generate_204".to_string(),
            ],
            primary_group: "Select".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RoutingConfig {
    pub direct_domains: Vec<String>,
    pub proxy_domains: Vec<String>,
    pub ai_domains: Vec<String>,
    pub residential_domains: Vec<String>,
}

impl Default for RoutingConfig {
    fn default() -> Self {
        Self {
            direct_domains: vec![
                "tencentcloudapi.com".to_string(),
                "myqcloud.com".to_string(),
                "feishu.cn".to_string(),
                "dingtalk.com".to_string(),
            ],
            proxy_domains: Vec::new(),
            ai_domains: vec![
                "openai.com".to_string(),
                "chatgpt.com".to_string(),
                "oaistatic.com".to_string(),
                "oaiusercontent.com".to_string(),
                "anthropic.com".to_string(),
                "claude.ai".to_string(),
                "googleapis.com".to_string(),
                "gemini.google.com".to_string(),
                "aistudio.google.com".to_string(),
                "github.com".to_string(),
                "githubusercontent.com".to_string(),
                "githubcopilot.com".to_string(),
            ],
            residential_domains: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    ClashYaml,
    UriList,
    LocalYaml,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceTier {
    Primary,
    Backup,
    Fallback,
    Residential,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceConfig {
    pub name: String,
    pub kind: SourceKind,
    pub tier: SourceTier,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub url: Option<String>,
    pub path: Option<String>,
    pub include: Option<String>,
    pub exclude: Option<String>,
    pub dialer_proxy: Option<String>,
}

fn default_true() -> bool {
    true
}

pub fn default_template_toml() -> &'static str {
    r#"# Keel local configuration (%LOCALAPPDATA%\Keel\keel.toml)
# Personal subscription URLs and credentials stay strictly outside the git repository.

[core]
engine = "mihomo"
# binary_path = "C:\\Path\\To\\mihomo.exe"
mixed_port = 7897
controller_addr = "127.0.0.1:9097"
log_level = "info"
ipv6 = false
tcp_concurrent = true
unified_delay = true

[tun]
enable = true
stack = "mixed"
mtu = 1500
strict_route = false

[dns]
listen = "127.0.0.1:1053"
fake_ip_range = "198.18.0.1/16"
prefer_h3 = false
default_nameservers = ["223.5.5.5", "119.29.29.29"]
domestic_nameservers = [
  "https://dns.alidns.com/dns-query",
  "https://doh.pub/dns-query",
]
overseas_fallback = [
  "https://1.1.1.1/dns-query",
  "https://8.8.8.8/dns-query",
  "tls://1.0.0.1:853",
]
extra_fake_ip_filter = []

[watchdog]
enabled = true
control_addr = "127.0.0.1:17897"
interval_secs = 20
retry_delay_secs = 3
fail_threshold = 2
probe_timeout_ms = 5000
max_memory_mb = 512
direct_probe_url = "https://www.baidu.com"
proxy_probe_urls = [
  "http://www.gstatic.com/generate_204",
  "https://cp.cloudflare.com/generate_204",
]
primary_group = "Select"

[routing]
direct_domains = ["tencentcloudapi.com", "myqcloud.com", "feishu.cn", "dingtalk.com"]
proxy_domains = []
ai_domains = [
  "openai.com",
  "chatgpt.com",
  "anthropic.com",
  "claude.ai",
  "googleapis.com",
  "gemini.google.com",
  "github.com",
  "githubusercontent.com",
]
residential_domains = []

# Example sources (uncomment and fill with your real local endpoints):
# [[sources]]
# name = "provider-a"
# kind = "clash_yaml"
# tier = "primary"
# url = "https://sub.example.com/clash.yaml"
#
# [[sources]]
# name = "self-hosted-vps"
# kind = "local_yaml"
# tier = "fallback"
# path = "C:\\Users\\you\\AppData\\Local\\Keel\\vps.yaml"
#
# [[sources]]
# name = "residential-us"
# kind = "local_yaml"
# tier = "residential"
# path = "C:\\Users\\you\\AppData\\Local\\Keel\\residential.yaml"
# dialer_proxy = "US"
"#
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_template_parses_cleanly() {
        let cfg: KeelConfig = toml::from_str(default_template_toml()).expect("valid template TOML");
        assert_eq!(cfg.core.mixed_port, 7897);
        assert_eq!(cfg.dns.fake_ip_range, "198.18.0.1/16");
        assert!(!cfg.dns.prefer_h3);
        assert_eq!(cfg.tun.stack, "mixed");
        assert!(cfg.core.tcp_concurrent);
    }
}
