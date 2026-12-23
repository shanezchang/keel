use crate::config::{SourceConfig, SourceKind, SourceTier};
use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_yaml_ng::{Mapping, Value};
use std::collections::HashSet;
use url::Url;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyNode {
    pub name: String,
    pub source: String,
    pub tier: SourceTier,
    pub raw: Mapping,
}

pub fn extract_nodes(raw_payload: &str, source: &SourceConfig) -> Result<Vec<ProxyNode>> {
    let raw_maps = match source.kind {
        SourceKind::ClashYaml | SourceKind::LocalYaml => parse_clash_yaml_proxies(raw_payload)?,
        SourceKind::UriList => parse_uri_list(raw_payload)?,
    };

    let include_re = match &source.include {
        Some(pat) if !pat.trim().is_empty() => Some(
            Regex::new(pat)
                .with_context(|| format!("invalid include regex for source {}", source.name))?,
        ),
        _ => None,
    };
    let exclude_re = match &source.exclude {
        Some(pat) if !pat.trim().is_empty() => Some(
            Regex::new(pat)
                .with_context(|| format!("invalid exclude regex for source {}", source.name))?,
        ),
        _ => None,
    };

    let mut nodes = Vec::new();
    for mut map in raw_maps {
        let Some(name) = get_str(&map, "name").map(|s| s.trim().to_string()) else {
            continue;
        };
        if name.is_empty() || is_non_proxy_banner(&name, &map) {
            continue;
        }
        if let Some(re) = &include_re
            && !re.is_match(&name)
        {
            continue;
        }
        if let Some(re) = &exclude_re
            && re.is_match(&name)
        {
            continue;
        }

        sanitize_proxy_mapping(&mut map, source);
        map.insert(
            Value::String("name".to_string()),
            Value::String(name.clone()),
        );

        nodes.push(ProxyNode {
            name,
            source: source.name.clone(),
            tier: source.tier,
            raw: map,
        });
    }

    Ok(nodes)
}

pub fn deduplicate_nodes(nodes: Vec<ProxyNode>) -> Vec<ProxyNode> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(nodes.len());

    for mut node in nodes {
        let mut candidate = node.name.clone();
        if !seen.insert(candidate.clone()) {
            let mut idx = 2usize;
            loop {
                let next = format!("{} [{}#{}]", node.name, node.source, idx);
                if seen.insert(next.clone()) {
                    candidate = next;
                    break;
                }
                idx += 1;
            }
            node.name = candidate.clone();
            node.raw
                .insert(Value::String("name".to_string()), Value::String(candidate));
        }
        out.push(node);
    }

    out
}

fn parse_clash_yaml_proxies(raw_payload: &str) -> Result<Vec<Mapping>> {
    let doc: Value = serde_yaml_ng::from_str(raw_payload)
        .context("failed to parse upstream Clash YAML document")?;
    let Some(root) = doc.as_mapping() else {
        bail!("upstream Clash YAML root is not a mapping");
    };

    let mut out = Vec::new();

    for key in ["proxies", "Proxy"] {
        if let Some(val) = root.get(Value::String(key.to_string()))
            && let Some(seq) = val.as_sequence()
        {
            for item in seq {
                if let Some(map) = item.as_mapping() {
                    out.push(map.clone());
                }
            }
        }
    }

    if let Some(providers) = root
        .get(Value::String("proxy-providers".to_string()))
        .and_then(|v| v.as_mapping())
    {
        for (_prov_name, prov_val) in providers {
            if let Some(prov_map) = prov_val.as_mapping()
                && let Some(payload) = prov_map
                    .get(Value::String("payload".to_string()))
                    .and_then(|v| v.as_sequence())
            {
                for item in payload {
                    if let Some(map) = item.as_mapping() {
                        out.push(map.clone());
                    }
                }
            }
        }
    }

    Ok(out)
}

fn parse_uri_list(raw_payload: &str) -> Result<Vec<Mapping>> {
    let trimmed = raw_payload.trim();
    let decoded = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        decode_base64_flexible(trimmed).unwrap_or_else(|| trimmed.to_string())
    };

    let mut out = Vec::new();
    for line in decoded.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(map) = parse_single_uri(line) {
            out.push(map);
        }
    }
    Ok(out)
}

fn parse_single_uri(line: &str) -> Option<Mapping> {
    if let Some(rest) = line.strip_prefix("vmess://") {
        return parse_vmess_uri(rest);
    }
    let url = Url::parse(line).ok()?;
    match url.scheme() {
        "anytls" => parse_anytls_uri(&url),
        "trojan" => parse_trojan_uri(&url),
        "vless" => parse_vless_uri(&url),
        "hysteria2" | "hy2" => parse_hysteria2_uri(&url),
        "ss" => parse_ss_uri(&url),
        "socks5" | "socks" => parse_socks_http_uri(&url, "socks5"),
        "http" | "https" => parse_socks_http_uri(&url, "http"),
        _ => None,
    }
}

fn parse_anytls_uri(url: &Url) -> Option<Mapping> {
    let host = url.host_str()?;
    let port = url.port().unwrap_or(443);
    let password = urlencoding_decode(url.username());
    let name = fragment_or_host(url, host);

    let mut m = Mapping::new();
    set_str(&mut m, "name", &name);
    set_str(&mut m, "type", "anytls");
    set_str(&mut m, "server", host);
    set_u64(&mut m, "port", port as u64);
    set_str(&mut m, "password", &password);
    set_bool(&mut m, "udp", true);

    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "sni" | "peer" => set_str(&mut m, "sni", &v),
            "insecure" | "allowInsecure" => {
                set_bool(&mut m, "skip-cert-verify", v == "1" || v == "true")
            }
            "fp" => set_str(&mut m, "client-fingerprint", &v),
            "alpn" => set_alpn(&mut m, &v),
            _ => {}
        }
    }
    Some(m)
}

fn parse_trojan_uri(url: &Url) -> Option<Mapping> {
    let host = url.host_str()?;
    let port = url.port().unwrap_or(443);
    let password = urlencoding_decode(url.username());
    let name = fragment_or_host(url, host);

    let mut m = Mapping::new();
    set_str(&mut m, "name", &name);
    set_str(&mut m, "type", "trojan");
    set_str(&mut m, "server", host);
    set_u64(&mut m, "port", port as u64);
    set_str(&mut m, "password", &password);
    set_bool(&mut m, "udp", true);

    let mut net = String::new();
    let mut ws_path = String::new();
    let mut ws_host = String::new();
    let mut grpc_service = String::new();

    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "sni" | "peer" => set_str(&mut m, "sni", &v),
            "allowInsecure" | "insecure" => {
                set_bool(&mut m, "skip-cert-verify", v == "1" || v == "true")
            }
            "fp" => set_str(&mut m, "client-fingerprint", &v),
            "alpn" => set_alpn(&mut m, &v),
            "type" if v != "tcp" => net = v.into_owned(),
            "path" => ws_path = v.into_owned(),
            "host" => ws_host = v.into_owned(),
            "serviceName" => grpc_service = v.into_owned(),
            _ => {}
        }
    }
    attach_transport_opts(&mut m, &net, &ws_path, &ws_host, &grpc_service);
    Some(m)
}

fn parse_vless_uri(url: &Url) -> Option<Mapping> {
    let host = url.host_str()?;
    let port = url.port().unwrap_or(443);
    let uuid = urlencoding_decode(url.username());
    let name = fragment_or_host(url, host);

    let mut m = Mapping::new();
    set_str(&mut m, "name", &name);
    set_str(&mut m, "type", "vless");
    set_str(&mut m, "server", host);
    set_u64(&mut m, "port", port as u64);
    set_str(&mut m, "uuid", &uuid);
    set_bool(&mut m, "udp", true);

    let mut reality_opts = Mapping::new();
    let mut net = String::new();
    let mut ws_path = String::new();
    let mut ws_host = String::new();
    let mut grpc_service = String::new();

    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "security" if v == "tls" || v == "reality" => set_bool(&mut m, "tls", true),
            "flow" if !v.is_empty() => set_str(&mut m, "flow", &v),
            "sni" => set_str(&mut m, "servername", &v),
            "fp" => set_str(&mut m, "client-fingerprint", &v),
            "alpn" => set_alpn(&mut m, &v),
            "pbk" => set_str(&mut reality_opts, "public-key", &v),
            "sid" => set_str(&mut reality_opts, "short-id", &v),
            "type" if v != "tcp" => net = v.into_owned(),
            "path" => ws_path = v.into_owned(),
            "host" => ws_host = v.into_owned(),
            "serviceName" => grpc_service = v.into_owned(),
            _ => {}
        }
    }
    if !reality_opts.is_empty() {
        m.insert(
            Value::String("reality-opts".to_string()),
            Value::Mapping(reality_opts),
        );
    }
    attach_transport_opts(&mut m, &net, &ws_path, &ws_host, &grpc_service);
    Some(m)
}

fn parse_hysteria2_uri(url: &Url) -> Option<Mapping> {
    let host = url.host_str()?;
    let port = url.port().unwrap_or(443);
    let password = urlencoding_decode(url.username());
    let name = fragment_or_host(url, host);

    let mut m = Mapping::new();
    set_str(&mut m, "name", &name);
    set_str(&mut m, "type", "hysteria2");
    set_str(&mut m, "server", host);
    set_u64(&mut m, "port", port as u64);
    set_str(&mut m, "password", &password);
    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "sni" => set_str(&mut m, "sni", &v),
            "insecure" => set_bool(&mut m, "skip-cert-verify", v == "1" || v == "true"),
            "obfs" => set_str(&mut m, "obfs", &v),
            "obfs-password" => set_str(&mut m, "obfs-password", &v),
            "alpn" => set_alpn(&mut m, &v),
            _ => {}
        }
    }
    Some(m)
}

fn parse_ss_uri(url: &Url) -> Option<Mapping> {
    let host = url.host_str()?;
    let port = url.port()?;
    let name = fragment_or_host(url, host);
    let user_info = if let Some(pass) = url.password() {
        format!("{}:{}", url.username(), pass)
    } else {
        decode_base64_flexible(url.username()).unwrap_or_else(|| url.username().to_string())
    };
    let (cipher, password) = user_info.split_once(':')?;

    let mut m = Mapping::new();
    set_str(&mut m, "name", &name);
    set_str(&mut m, "type", "ss");
    set_str(&mut m, "server", host);
    set_u64(&mut m, "port", port as u64);
    set_str(&mut m, "cipher", cipher);
    set_str(&mut m, "password", password);
    set_bool(&mut m, "udp", true);
    Some(m)
}

fn parse_socks_http_uri(url: &Url, proxy_type: &str) -> Option<Mapping> {
    let host = url.host_str()?;
    let port = url.port()?;
    let name = fragment_or_host(url, host);

    let mut m = Mapping::new();
    set_str(&mut m, "name", &name);
    set_str(&mut m, "type", proxy_type);
    set_str(&mut m, "server", host);
    set_u64(&mut m, "port", port as u64);
    if !url.username().is_empty() {
        set_str(&mut m, "username", &urlencoding_decode(url.username()));
    }
    if let Some(pass) = url.password() {
        set_str(&mut m, "password", &urlencoding_decode(pass));
    }
    if proxy_type == "socks5" {
        set_bool(&mut m, "udp", true);
    }
    Some(m)
}

fn parse_vmess_uri(encoded: &str) -> Option<Mapping> {
    let json_str = decode_base64_flexible(encoded.trim())?;
    let v: serde_json::Value = serde_json::from_str(&json_str).ok()?;
    let host = v.get("add")?.as_str()?;
    let port: u64 = v
        .get("port")
        .and_then(|p| p.as_u64().or_else(|| p.as_str()?.parse().ok()))?;
    let uuid = v.get("id")?.as_str()?;
    let name = v.get("ps").and_then(|s| s.as_str()).unwrap_or(host);
    let aid: u64 = v
        .get("aid")
        .and_then(|a| a.as_u64().or_else(|| a.as_str()?.parse().ok()))
        .unwrap_or(0);

    let mut m = Mapping::new();
    set_str(&mut m, "name", name);
    set_str(&mut m, "type", "vmess");
    set_str(&mut m, "server", host);
    set_u64(&mut m, "port", port);
    set_str(&mut m, "uuid", uuid);
    set_u64(&mut m, "alterId", aid);
    set_str(&mut m, "cipher", "auto");
    set_bool(&mut m, "udp", true);

    if v.get("tls").and_then(|s| s.as_str()) == Some("tls") {
        set_bool(&mut m, "tls", true);
    }
    if let Some(sni) = v.get("sni").and_then(|s| s.as_str())
        && !sni.is_empty()
    {
        set_str(&mut m, "servername", sni);
    }
    if let Some(fp) = v.get("fp").and_then(|s| s.as_str())
        && !fp.is_empty()
    {
        set_str(&mut m, "client-fingerprint", fp);
    }
    if let Some(alpn) = v.get("alpn").and_then(|s| s.as_str())
        && !alpn.is_empty()
    {
        set_alpn(&mut m, alpn);
    }

    let net = v.get("net").and_then(|s| s.as_str()).unwrap_or("");
    let path = v.get("path").and_then(|s| s.as_str()).unwrap_or("");
    let ws_host = v.get("host").and_then(|s| s.as_str()).unwrap_or("");
    attach_transport_opts(&mut m, net, path, ws_host, path);
    Some(m)
}

fn attach_transport_opts(
    m: &mut Mapping,
    network: &str,
    ws_path: &str,
    ws_host: &str,
    grpc_service: &str,
) {
    match network {
        "ws" => {
            set_str(m, "network", "ws");
            let mut ws_opts = Mapping::new();
            if !ws_path.is_empty() {
                set_str(&mut ws_opts, "path", ws_path);
            }
            if !ws_host.is_empty() {
                let mut headers = Mapping::new();
                set_str(&mut headers, "Host", ws_host);
                ws_opts.insert(
                    Value::String("headers".to_string()),
                    Value::Mapping(headers),
                );
            }
            if !ws_opts.is_empty() {
                m.insert(
                    Value::String("ws-opts".to_string()),
                    Value::Mapping(ws_opts),
                );
            }
        }
        "grpc" => {
            set_str(m, "network", "grpc");
            if !grpc_service.is_empty() {
                let mut grpc_opts = Mapping::new();
                set_str(&mut grpc_opts, "grpc-service-name", grpc_service);
                m.insert(
                    Value::String("grpc-opts".to_string()),
                    Value::Mapping(grpc_opts),
                );
            }
        }
        other if !other.is_empty() && other != "tcp" => {
            set_str(m, "network", other);
        }
        _ => {}
    }
}

fn set_alpn(m: &mut Mapping, raw: &str) {
    let items: Vec<Value> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| Value::String(s.to_string()))
        .collect();
    if !items.is_empty() {
        m.insert(Value::String("alpn".to_string()), Value::Sequence(items));
    }
}

fn sanitize_proxy_mapping(map: &mut Mapping, source: &SourceConfig) {
    let proxy_type = get_str(map, "type")
        .unwrap_or_default()
        .to_ascii_lowercase();

    // Prevent AnyTLS stale-session EOF freezes on idle multiplexed links.
    if proxy_type == "anytls" {
        ensure_u64(map, "idle-session-check-interval", 30);
        ensure_u64(map, "idle-session-timeout", 30);
        ensure_u64(map, "min-idle-session", 0);
        if get_str(map, "client-fingerprint").is_none() {
            set_str(map, "client-fingerprint", "chrome");
        }
    }

    if let Some(dialer) = &source.dialer_proxy
        && !dialer.trim().is_empty()
    {
        set_str(map, "dialer-proxy", dialer.trim());
    }
}

fn is_non_proxy_banner(name: &str, map: &Mapping) -> bool {
    let lower = name.to_ascii_lowercase();
    let banner_keywords = [
        "expire",
        "traffic",
        "remaining",
        "website",
        "support",
        "notice",
        "\u{516C}\u{544A}",
        "\u{5B98}\u{7F51}",
        "\u{5BA2}\u{670D}",
        "\u{5269}\u{4F59}\u{6D41}\u{91CF}",
        "\u{5957}\u{9910}\u{5230}\u{671F}",
    ];
    if banner_keywords.iter().any(|kw| lower.contains(kw)) {
        return true;
    }
    matches!(
        get_str(map, "server").as_deref(),
        Some("127.0.0.1") | Some("0.0.0.0") | Some("localhost") | Some("")
    )
}

fn decode_base64_flexible(input: &str) -> Option<String> {
    let compact: String = input.chars().filter(|c| !c.is_whitespace()).collect();
    for engine in [&STANDARD, &STANDARD_NO_PAD, &URL_SAFE, &URL_SAFE_NO_PAD] {
        if let Ok(bytes) = engine.decode(&compact)
            && let Ok(s) = String::from_utf8(bytes)
        {
            return Some(s);
        }
    }
    None
}

fn fragment_or_host(url: &Url, host: &str) -> String {
    url.fragment()
        .map(urlencoding_decode)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| host.to_string())
}

fn urlencoding_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn get_str(map: &Mapping, key: &str) -> Option<String> {
    map.get(Value::String(key.to_string()))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

fn set_str(map: &mut Mapping, key: &str, value: &str) {
    map.insert(
        Value::String(key.to_string()),
        Value::String(value.to_string()),
    );
}

fn set_u64(map: &mut Mapping, key: &str, value: u64) {
    map.insert(Value::String(key.to_string()), Value::Number(value.into()));
}

fn ensure_u64(map: &mut Mapping, key: &str, value: u64) {
    let k = Value::String(key.to_string());
    if !map.contains_key(&k) {
        map.insert(k, Value::Number(value.into()));
    }
}

fn set_bool(map: &mut Mapping, key: &str, value: bool) {
    map.insert(Value::String(key.to_string()), Value::Bool(value));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_source(kind: SourceKind, tier: SourceTier) -> SourceConfig {
        SourceConfig {
            name: "test-src".to_string(),
            kind,
            tier,
            enabled: true,
            url: None,
            path: None,
            include: None,
            exclude: None,
            dialer_proxy: None,
        }
    }

    #[test]
    fn strips_untrusted_dns_and_sanitizes_anytls() {
        let upstream = r#"
dns:
  enable: true
  fake-ip-range: 198.81.0.1/16
  fallback:
    - 8.8.4.4
proxies:
  - name: "US-01"
    type: anytls
    server: 198.51.100.10
    port: 443
    password: "test-password"
  - name: "Notice: Website example.com"
    type: vmess
    server: 198.51.100.11
    port: 443
    uuid: "00000000-0000-0000-0000-000000000000"
rules:
  - MATCH,DIRECT
"#;
        let nodes = extract_nodes(
            upstream,
            &sample_source(SourceKind::ClashYaml, SourceTier::Primary),
        )
        .expect("extract ok");
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].name, "US-01");
        assert_eq!(
            nodes[0]
                .raw
                .get(Value::String("idle-session-timeout".to_string()))
                .and_then(|v| v.as_u64()),
            Some(30)
        );
        assert_eq!(
            nodes[0]
                .raw
                .get(Value::String("min-idle-session".to_string()))
                .and_then(|v| v.as_u64()),
            Some(0)
        );
    }

    #[test]
    fn parses_uri_list_with_ws_grpc_alpn_and_dialer_proxy() {
        let mut src = sample_source(SourceKind::UriList, SourceTier::Residential);
        src.dialer_proxy = Some("US".to_string());
        let uris = concat!(
            "socks5://user:pass@203.0.113.5:1080#Res-NY\n",
            "vless://11111111-1111-1111-1111-111111111111@198.51.100.2:443?security=tls&type=ws&path=%2Fws&host=cdn.example.com&alpn=h2,http/1.1#VLESS-WS\n",
            "trojan://dummy-pass@198.51.100.3:443?type=grpc&serviceName=tun-grpc&sni=grpc.example.com#Trojan-GRPC"
        );
        let nodes = extract_nodes(uris, &src).expect("uri parse ok");
        assert_eq!(nodes.len(), 3);
        assert_eq!(
            get_str(&nodes[0].raw, "dialer-proxy").as_deref(),
            Some("US")
        );
        assert_eq!(get_str(&nodes[1].raw, "network").as_deref(), Some("ws"));
        let ws_opts = nodes[1]
            .raw
            .get(Value::String("ws-opts".to_string()))
            .and_then(|v| v.as_mapping())
            .expect("ws-opts present");
        assert_eq!(get_str(ws_opts, "path").as_deref(), Some("/ws"));
        assert_eq!(get_str(&nodes[2].raw, "network").as_deref(), Some("grpc"));
    }

    #[test]
    fn deduplicates_colliding_names() {
        let src = sample_source(SourceKind::ClashYaml, SourceTier::Primary);
        let yaml = r#"
proxies:
  - name: "JP-01"
    type: trojan
    server: 198.51.100.1
    port: 443
    password: "a"
  - name: "JP-01"
    type: trojan
    server: 198.51.100.2
    port: 443
    password: "b"
"#;
        let nodes = deduplicate_nodes(extract_nodes(yaml, &src).expect("ok"));
        assert_eq!(nodes.len(), 2);
        assert_ne!(nodes[0].name, nodes[1].name);
    }

    #[test]
    fn extracts_inline_proxy_provider_payloads() {
        let mut src = sample_source(SourceKind::LocalYaml, SourceTier::Residential);
        src.include = Some("Virgin".to_string());
        src.dialer_proxy = Some("Fallback-VPS".to_string());
        let yaml = r#"
proxy-providers:
  CustomPool:
    type: http
    payload:
      - name: "US-NY Virgin"
        type: socks5
        server: 203.0.113.10
        port: 1080
        dialer-proxy: "Old-Relay"
      - name: "US-West 9929"
        type: ss
        server: 198.51.100.20
        port: 8388
        cipher: chacha20-ietf-poly1305
        password: "dummy"
"#;
        let nodes = extract_nodes(yaml, &src).expect("ok");
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].name, "US-NY Virgin");
        assert_eq!(
            get_str(&nodes[0].raw, "dialer-proxy").as_deref(),
            Some("Fallback-VPS")
        );
    }
}
