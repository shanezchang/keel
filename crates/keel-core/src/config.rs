use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub const SHADOW_MIXED_PORT: u16 = 17899;
pub const SHADOW_CONTROLLER_ADDR: &str = "127.0.0.1:19097";
pub const SHADOW_CONTROL_ADDR: &str = "127.0.0.1:17898";
pub const SHADOW_DNS_LISTEN: &str = "127.0.0.1:11053";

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
        fs::create_dir_all(self.ui_dir())?;
        fs::create_dir_all(self.logs_dir())?;
        Ok(())
    }

    pub fn config_file(&self) -> PathBuf {
        self.home.join("keel.toml")
    }

    pub fn runtime_file(&self) -> PathBuf {
        self.core_dir().join("runtime.yaml")
    }

    pub fn last_good_runtime_file(&self) -> PathBuf {
        self.core_dir().join("runtime.last-good.yaml")
    }

    pub fn candidate_file(&self) -> PathBuf {
        self.core_dir().join("runtime.candidate.yaml")
    }

    pub fn shadow_runtime_file(&self) -> PathBuf {
        self.core_dir().join("runtime.shadow.yaml")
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

    pub fn ui_dir(&self) -> PathBuf {
        self.core_dir().join("ui")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.home.join("logs")
    }

    pub fn core_log_file(&self) -> PathBuf {
        self.logs_dir().join("mihomo.log")
    }

    pub fn standalone_core_binary(&self) -> PathBuf {
        if cfg!(windows) {
            self.core_dir().join("mihomo.exe")
        } else {
            self.core_dir().join("mihomo")
        }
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

    /// Returns an isolated copy that never touches active ports, TUN, or WinINET.
    pub fn with_shadow_mode(&self) -> Self {
        let mut s = self.clone();
        s.core.mixed_port = SHADOW_MIXED_PORT;
        s.core.controller_addr = SHADOW_CONTROLLER_ADDR.to_string();
        s.core.manage_wininet = false;
        s.tun.enable = false;
        s.dns.listen = SHADOW_DNS_LISTEN.to_string();
        s.watchdog.control_addr = SHADOW_CONTROL_ADDR.to_string();
        s
    }

    pub fn resolve_core_binary(&self, paths: &KeelPaths) -> Option<PathBuf> {
        let standalone = paths.standalone_core_binary();
        if standalone.exists() {
            return Some(standalone);
        }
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
    pub interface_name: Option<String>,
    pub mixed_port: u16,
    pub controller_addr: String,
    pub log_level: String,
    pub ipv6: bool,
    pub tcp_concurrent: bool,
    pub unified_delay: bool,
    pub manage_wininet: bool,
}

impl Default for CoreConfig {
    fn default() -> Self {
        Self {
            engine: "mihomo".to_string(),
            binary_path: None,
            interface_name: None,
            mixed_port: 7897,
            controller_addr: "127.0.0.1:9097".to_string(),
            log_level: "info".to_string(),
            ipv6: false,
            tcp_concurrent: true,
            unified_delay: true,
            manage_wininet: true,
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
    pub respect_rules: bool,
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
            respect_rules: false,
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
    pub auto_sync_interval_hours: u64,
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
            auto_sync_interval_hours: 6,
            direct_probe_url: "https://www.baidu.com".to_string(),
            proxy_probe_urls: vec![
                "https://www.gstatic.com/generate_204".to_string(),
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
                "claude.com".to_string(),
                "cursor.sh".to_string(),
                "cursor.com".to_string(),
                "googleapis.com".to_string(),
                "gemini.google.com".to_string(),
                "aistudio.google.com".to_string(),
                "github.com".to_string(),
                "githubusercontent.com".to_string(),
                "githubcopilot.com".to_string(),
                "huggingface.co".to_string(),
                "pypi.org".to_string(),
                "crates.io".to_string(),
                "npmjs.org".to_string(),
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
# Optional explicit path; by default Keel uses %LOCALAPPDATA%\Keel\core\mihomo.exe (`keel core install`)
# binary_path = "C:\\Path\\To\\mihomo.exe"
# Optional explicit physical adapter name to prevent Hyper-V/WSL2 virtual adapter mis-binding:
# interface_name = "Ethernet"
mixed_port = 7897
controller_addr = "127.0.0.1:9097"
log_level = "info"
ipv6 = false
tcp_concurrent = true
unified_delay = true
manage_wininet = true

[tun]
enable = true
stack = "mixed"
mtu = 1500
strict_route = false

[dns]
listen = "127.0.0.1:1053"
fake_ip_range = "198.18.0.1/16"
prefer_h3 = false
respect_rules = false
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
auto_sync_interval_hours = 6
direct_probe_url = "https://www.baidu.com"
proxy_probe_urls = [
  "https://www.gstatic.com/generate_204",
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
  "claude.com",
  "cursor.sh",
  "cursor.com",
  "googleapis.com",
  "gemini.google.com",
  "aistudio.google.com",
  "github.com",
  "githubusercontent.com",
  "githubcopilot.com",
  "huggingface.co",
  "pypi.org",
  "crates.io",
  "npmjs.org",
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
# dialer_proxy = "Fallback-VPS"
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
        assert!(!cfg.dns.respect_rules);
        assert_eq!(cfg.tun.stack, "mixed");
        assert!(cfg.core.tcp_concurrent);
        assert!(cfg.core.manage_wininet);
        assert_eq!(cfg.watchdog.auto_sync_interval_hours, 6);
    }

    #[test]
    fn shadow_mode_isolates_ports_and_disables_tun_and_wininet() {
        let cfg = KeelConfig::default();
        let shadow = cfg.with_shadow_mode();
        assert_eq!(shadow.core.mixed_port, SHADOW_MIXED_PORT);
        assert_eq!(shadow.core.controller_addr, SHADOW_CONTROLLER_ADDR);
        assert_eq!(shadow.watchdog.control_addr, SHADOW_CONTROL_ADDR);
        assert_eq!(shadow.dns.listen, SHADOW_DNS_LISTEN);
        assert!(!shadow.tun.enable);
        assert!(!shadow.core.manage_wininet);
    }
}
