use crate::config::{KeelConfig, KeelPaths};
use anyhow::Result;
use serde::Serialize;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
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
    let core_bin = cfg.resolve_core_binary(paths);
    match &core_bin {
        Some(bin) => checks.push(CheckItem {
            name: "core_binary".to_string(),
            status: "ok".to_string(),
            detail: bin.display().to_string(),
        }),
        None => checks.push(CheckItem {
            name: "core_binary".to_string(),
            status: "fail".to_string(),
            detail: "mihomo binary not found; run `keel core install` or set core.binary_path"
                .to_string(),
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

    // 5. Windows WinINET, Firewall Inbound (for mixed/system TUN), and NIC EEE checks
    #[cfg(windows)]
    {
        checks.push(check_wininet_proxy());
        if let Some(bin) = &core_bin {
            checks.push(check_firewall_allow(bin, cfg.tun.enable, &cfg.tun.stack));
        }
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
    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(6))
        .user_agent("keel-probe/0.3");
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
    match crate::wininet::get_status() {
        Ok(st) if st.enabled => CheckItem {
            name: "wininet_proxy".to_string(),
            status: "ok".to_string(),
            detail: format!("enabled ({})", st.server),
        },
        Ok(_) => CheckItem {
            name: "wininet_proxy".to_string(),
            status: "warn".to_string(),
            detail: "disabled (WinINET ProxyEnable=0)".to_string(),
        },
        Err(e) => CheckItem {
            name: "wininet_proxy".to_string(),
            status: "warn".to_string(),
            detail: format!("unable to query WinINET registry: {e}"),
        },
    }
}

#[cfg(windows)]
fn check_firewall_allow(core_bin: &Path, tun_enabled: bool, tun_stack: &str) -> CheckItem {
    let target = core_bin.to_string_lossy().replace('\'', "''");
    let cmd = format!(
        "$p = '{target}'; $hits = @(Get-NetFirewallApplicationFilter -ErrorAction SilentlyContinue | Where-Object {{ $_.Program -ieq $p }} | ForEach-Object {{ Get-NetFirewallRule -AssociatedNetFirewallApplicationFilter $_ -ErrorAction SilentlyContinue }} | Where-Object {{ $_.Direction -eq 'Inbound' -and $_.Action -eq 'Allow' -and $_.Enabled -eq 'True' }}); Write-Output $hits.Count"
    );
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", &cmd])
        .output();

    let requires_inbound = tun_enabled && matches!(tun_stack, "mixed" | "system");
    match out {
        Ok(o) if o.status.success() => {
            let count: u32 = String::from_utf8_lossy(&o.stdout)
                .trim()
                .parse()
                .unwrap_or(0);
            if count > 0 {
                CheckItem {
                    name: "firewall".to_string(),
                    status: "ok".to_string(),
                    detail: format!(
                        "Inbound Allow rule present for {} ({count})",
                        core_bin.display()
                    ),
                }
            } else if requires_inbound {
                CheckItem {
                    name: "firewall".to_string(),
                    status: "warn".to_string(),
                    detail: format!(
                        "no Inbound Allow firewall rule for {}; `tun.stack = {tun_stack}` TCP may hang until `keel service install` adds it",
                        core_bin.display()
                    ),
                }
            } else {
                CheckItem {
                    name: "firewall".to_string(),
                    status: "ok".to_string(),
                    detail: "no Inbound Allow rule needed for current TUN mode".to_string(),
                }
            }
        }
        _ => CheckItem {
            name: "firewall".to_string(),
            status: "warn".to_string(),
            detail: "unable to query Windows Firewall rules".to_string(),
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
