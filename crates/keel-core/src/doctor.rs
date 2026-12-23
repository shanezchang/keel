use crate::config::{KeelConfig, KeelPaths};
use anyhow::Result;
use serde::Serialize;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize)]
pub struct CheckItem {
    pub name: String,
    pub status: String, // "ok" | "warn" | "fail"
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    pub checks: Vec<CheckItem>,
}

pub async fn run_doctor(cfg: &KeelConfig, paths: &KeelPaths) -> Result<DoctorReport> {
    let mut checks = Vec::new();

    // 1. Local config & runtime YAML
    checks.push(CheckItem {
        name: "config".to_string(),
        status: if paths.config_file().exists() {
            "ok"
        } else {
            "warn"
        }
        .to_string(),
        detail: paths.config_file().display().to_string(),
    });

    checks.push(CheckItem {
        name: "runtime_yaml".to_string(),
        status: if paths.runtime_file().exists() {
            "ok"
        } else {
            "warn"
        }
        .to_string(),
        detail: paths.runtime_file().display().to_string(),
    });

    // 2. Proxy core binary
    match cfg.resolve_core_binary() {
        Some(bin) => checks.push(CheckItem {
            name: "core_binary".to_string(),
            status: "ok".to_string(),
            detail: bin.display().to_string(),
        }),
        None => checks.push(CheckItem {
            name: "core_binary".to_string(),
            status: "fail".to_string(),
            detail: "mihomo binary not found; set core.binary_path in keel.toml".to_string(),
        }),
    }

    // 3. Mixed port listener
    let mixed_addr = format!("127.0.0.1:{}", cfg.core.mixed_port);
    let listener_ok = TcpStream::connect_timeout(
        &mixed_addr.parse().expect("valid loopback addr"),
        Duration::from_millis(400),
    )
    .is_ok();
    checks.push(CheckItem {
        name: "mixed_port".to_string(),
        status: if listener_ok { "ok" } else { "warn" }.to_string(),
        detail: if listener_ok {
            format!("{mixed_addr} accepting connections")
        } else {
            format!("{mixed_addr} not listening")
        },
    });

    // 4. DNS Fake-IP sanity
    checks.push(check_dns_sanity());

    // 5. Windows NIC power-saving & WinINET proxy check
    #[cfg(windows)]
    {
        checks.push(check_wininet_proxy());
        checks.push(check_nic_power_saving());
    }

    // 6. Live direct & proxied HTTP probes
    checks.push(probe_http("direct_probe", &cfg.watchdog.direct_probe_url, None).await);
    if let Some(proxy_url) = cfg.watchdog.proxy_probe_urls.first() {
        let proxy = format!("http://127.0.0.1:{}", cfg.core.mixed_port);
        checks.push(probe_http("proxy_probe", proxy_url, Some(&proxy)).await);
    }

    Ok(DoctorReport { checks })
}

pub async fn probe_http(name: &str, url: &str, proxy: Option<&str>) -> CheckItem {
    let mut builder = reqwest::Client::builder().timeout(Duration::from_secs(6));
    builder = match proxy {
        Some(p) => match reqwest::Proxy::all(p) {
            Ok(px) => builder.proxy(px),
            Err(e) => {
                return CheckItem {
                    name: name.to_string(),
                    status: "fail".to_string(),
                    detail: format!("invalid proxy {p}: {e}"),
                };
            }
        },
        None => builder.no_proxy(),
    };

    let client = match builder.build() {
        Ok(c) => c,
        Err(e) => {
            return CheckItem {
                name: name.to_string(),
                status: "fail".to_string(),
                detail: format!("client build error: {e}"),
            };
        }
    };

    let started = Instant::now();
    match client.get(url).send().await {
        Ok(resp) => {
            let ms = started.elapsed().as_millis();
            let status_code = resp.status();
            let ok = status_code.is_success() || status_code.is_redirection();
            CheckItem {
                name: name.to_string(),
                status: if ok { "ok" } else { "warn" }.to_string(),
                detail: format!("{url} -> HTTP {} in {ms}ms", status_code.as_u16()),
            }
        }
        Err(e) => CheckItem {
            name: name.to_string(),
            status: "fail".to_string(),
            detail: format!("{url} -> {e}"),
        },
    }
}

fn check_dns_sanity() -> CheckItem {
    match ("www.google.com", 443).to_socket_addrs() {
        Ok(mut addrs) => {
            if let Some(first) = addrs.next() {
                let ip = first.ip().to_string();
                if ip.starts_with("198.81.") {
                    CheckItem {
                        name: "dns_fake_ip".to_string(),
                        status: "warn".to_string(),
                        detail: format!(
                            "resolved to non-RFC2544 range {ip}; switch fake-ip-range to 198.18.0.1/16"
                        ),
                    }
                } else {
                    CheckItem {
                        name: "dns_fake_ip".to_string(),
                        status: "ok".to_string(),
                        detail: format!("www.google.com -> {ip}"),
                    }
                }
            } else {
                CheckItem {
                    name: "dns_fake_ip".to_string(),
                    status: "warn".to_string(),
                    detail: "no DNS records returned for www.google.com".to_string(),
                }
            }
        }
        Err(e) => CheckItem {
            name: "dns_fake_ip".to_string(),
            status: "fail".to_string(),
            detail: format!("DNS resolution failed: {e}"),
        },
    }
}

#[cfg(windows)]
fn check_wininet_proxy() -> CheckItem {
    let out = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "$p = Get-ItemProperty 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings'; Write-Output \"$($p.ProxyEnable)|$($p.ProxyServer)\"",
        ])
        .output();

    match out {
        Ok(o) if o.status.success() => {
            let text = String::from_utf8_lossy(&o.stdout).trim().to_string();
            let (enabled, server) = text.split_once('|').unwrap_or(("0", ""));
            if enabled == "1" {
                CheckItem {
                    name: "wininet_proxy".to_string(),
                    status: "ok".to_string(),
                    detail: format!("enabled ({server})"),
                }
            } else {
                CheckItem {
                    name: "wininet_proxy".to_string(),
                    status: "warn".to_string(),
                    detail: "disabled (WinINET ProxyEnable=0)".to_string(),
                }
            }
        }
        _ => CheckItem {
            name: "wininet_proxy".to_string(),
            status: "warn".to_string(),
            detail: "unable to query WinINET registry".to_string(),
        },
    }
}

#[cfg(windows)]
fn check_nic_power_saving() -> CheckItem {
    let cmd = concat!(
        "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; ",
        "$bad = @(Get-NetAdapter -Physical | Where-Object { $_.Status -eq 'Up' } | ForEach-Object { ",
        "$desc = $_.InterfaceDescription; ",
        "Get-NetAdapterAdvancedProperty -Name $_.Name -ErrorAction SilentlyContinue | ",
        "Where-Object { $_.RegistryKeyword -in @('*EEE','EnableGreenEthernet','PowerSavingMode') -and (($_.RegistryValue -join '') -ne '0') } | ",
        "ForEach-Object { \"$desc`:$($_.RegistryKeyword)=$($_.RegistryValue -join ',')\" } ",
        "}); ",
        "Write-Output ($bad -join ', ')"
    );
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", cmd])
        .output();

    match out {
        Ok(o) if o.status.success() => {
            let text = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if text.is_empty() {
                CheckItem {
                    name: "nic_eee".to_string(),
                    status: "ok".to_string(),
                    detail: "physical NIC EEE / power-saving flags disabled".to_string(),
                }
            } else {
                CheckItem {
                    name: "nic_eee".to_string(),
                    status: "warn".to_string(),
                    detail: format!(
                        "power-saving enabled on active NIC ({text}); may cause micro-drops"
                    ),
                }
            }
        }
        _ => CheckItem {
            name: "nic_eee".to_string(),
            status: "warn".to_string(),
            detail: "unable to query NIC power-saving properties".to_string(),
        },
    }
}
