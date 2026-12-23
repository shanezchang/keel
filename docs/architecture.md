# Keel Architecture

Keel separates **configuration sovereignty**, **core supervision**, and **user interaction** into three small crates inside a single Rust workspace.

## 1. Crate Boundaries

```text
+-------------------------------------------------------------------+
|  keel-cli (`keel`)                                                |
|  Thin command-line UX (human + --json, --shadow, service/proxy)   |
+--------------------+------------------------------+---------------+
                     |                              |
                     | Local JSON Control API       | Direct library calls
                     v                              v
+--------------------------------------+   +------------------------+
|  keeld (`keeld`)                     |   |  keel-core             |
|  - Win32 Job Object + Rotating Logs  +-->|  - keel.toml & Shadow  |
|  - RSS Monitor + Crash-Loop Backoff  |   |  - Zero-Trust Parser   |
|  - Concurrent Watchdog + Auto-Sync   |   |  - Golden Compiler     |
|  - Framed JSON Control API           |   |  - Atomic Snapshots    |
|  - Windows SCM Service (`--service`) |   |  - Asset Installer     |
+--------------------+-----------------+   |  - Native WinINET      |
                     |                     |  - Mihomo REST Client  |
                     | Spawns & controls   |  - SQLite WAL Ledger   |
                     v                     |  - Host Doctor         |
+--------------------------------------+   +------------------------+
|  Standalone Core (`core/mihomo.exe`) |
|  - Mixed HTTP/SOCKS5 (127.0.0.1:7897)|
|  - TUN Interface (`stack: mixed`)    |
|  - Controller API + optional Zashboard
+--------------------------------------+
```

## 2. Zero-Trust Compilation Pipeline

1. **Ingest**: Load each enabled source declared in `keel.toml` (`clash_yaml`, `uri_list`, or `local_yaml`) with retry on transient network EOFs. Clash YAML ingestion extracts nodes from top-level `proxies`, legacy `Proxy`, and inline `proxy-providers.*.payload`. URI ingestion supports `anytls`, `vless`, `vmess`, `trojan`, `hysteria2`, `ss`, `socks5`, and `http` including `ws-opts`, `grpc-opts`, and `alpn`.
2. **Snapshot**: On successful fetch, atomically persist parsed nodes to `%LOCALAPPDATA%\Keel\snapshots\<source>.json`. On fetch or parse failure, fall back to the previous Last-Known-Good snapshot rather than dropping working nodes.
3. **Sanitize**:
   - Strip all untrusted upstream `dns`, `tun`, `rules`, `rule-providers`, and `script` fields.
   - Normalize AnyTLS nodes with explicit `idle-session-check-interval: 30`, `idle-session-timeout: 30`, and `min-idle-session: 0` defaults to prevent silent stale-session EOFs.
   - Deduplicate node names deterministically and apply optional `include` / `exclude` regex filters.
   - Inject `dialer-proxy` onto chained nodes and strip any dangling `dialer-proxy` references whose target is absent from the compiled graph.
4. **Compile**: Assemble a single deterministic `core/runtime.yaml` (or `core/runtime.shadow.yaml` in `--shadow` mode):
   - Sovereign DNS: `enhanced-mode: fake-ip`, `cache-algorithm: arc`, RFC 2544 `198.18.0.1/16`, expanded `fake-ip-filter`, `prefer-h3: false`, `respect-rules: false` by default, pure-IP `default-nameserver`, encrypted domestic `proxy-server-nameserver` and `nameserver-policy` (`geosite:cn,private`), and encrypted overseas `fallback` with `fallback-filter` (`geoip: CN`, `geosite: gfw`).
   - Sovereign TUN: `stack: mixed`, `auto-route: true`, `auto-detect-interface` (automatically disabled if explicit `core.interface_name` is set), `dns-hijack: [any:53, tcp://any:53]` (disabled in `--shadow` mode).
   - Optional Web UI: automatically mounts `external-ui: ui` when `%LOCALAPPDATA%\Keel\core\ui\index.html` is installed via `keel ui install`.
   - Tiered Resilient Proxy Groups:
     - `Select` (top-level switch)
     - `Auto-Failover` (`fallback`: `Primary-Auto -> Backup-Auto -> Fallback-VPS`)
     - `Auto-Fastest` (`url-test`, `lazy: true`, `interval: 300`, `tolerance: 80`)
     - `AI-Auto` (`fallback`: `Fallback-VPS -> US -> SG -> JP -> TW -> Auto-Failover`)
     - `AI-Dev` (`select` defaulting to `AI-Auto` so AI/developer traffic prefers dedicated VPS yet fails over automatically)
     - `Residential` (optional group for clean residential exit nodes)
     - Regional `url-test` groups (`HK`, `JP`, `SG`, `US`, `TW`, `EU`, `lazy: true`, `interval: 300`) emitted only when matching nodes exist.
5. **Validate, Swap & Payload Hot-Reload**: Run `mihomo -t -d <core_dir> -f runtime.candidate.yaml`. Preserve `runtime.last-good.yaml`, swap atomically, and push the compiled payload via `PUT /configs?force=true`. If live reload fails, automatically roll back to `runtime.last-good.yaml`.

## 3. Hysteresis Watchdog, Targeted Flush & Auto-Sync

```text
  [Healthy] --(1 probe fail)--> [Degraded] --(3s fast retry fails)--> [Failover]
      ^                              |                                     |
      |<-----(retry succeeds)--------+                                     |
      |                                 1) Refresh active auto-group delay |
      |                                 2) Concurrent JoinSet probe groups |
      |                                 3) Flush ONLY group proxied conns  v
      +<------(post-switch probe passes)------------------------ [VerifySwitch]
                                                                           |
                                                   (all tiers fail &       |
                                                    direct ISP is UP)      v
                                                                   [CoreRestart]
```

- **ISP outage & TUN recovery guard**: Before switching groups or restarting the core, the watchdog checks direct domestic connectivity. If the physical link is down, Keel transitions to `isp_down` without thrashing proxy state. When direct connectivity returns, if the proxy remains wedged, Keel restarts the core cleanly to rebuild Windows TUN routes.
- **Targeted connection flushing**: Failover and `keel switch` inspect `GET /connections` and delete **only** non-`DIRECT` connections whose chain matches the switched group, preserving SSH tunnels, local LAN, and direct apps.
- **Crash-loop backoff & rotating logs**: Unexpected core exits back off (`3s -> 6s -> 15s -> 30s -> 60s`) and reset after 60s of stable uptime. Child stdout/stderr write to `%LOCALAPPDATA%\Keel\logs\mihomo.log` with 5 MiB rotation (`mihomo.log.1`).
- **RSS memory guard**: On Windows, `keeld` samples the child core working set via `K32GetProcessMemoryInfo`. Three consecutive samples above `watchdog.max_memory_mb` trigger a graceful restart.
- **Scheduled auto-sync**: Background loop refreshes subscriptions every `watchdog.auto_sync_interval_hours` (default `6`), validates with `mihomo -t`, and hot-reloads via payload API.

## 4. Privilege Split, Boot Order & Firewall

- **Windows Service (`KeelService`)**: Installed with `depend= NlaSvc/Dhcp/Netman` and `--service --home "<KeelHome>"` under `SYSTEM`. At startup, `keeld` waits up to 30s for a routable IPv4 interface before spawning `mihomo`.
- **Windows Defender Firewall**: `keel service install` automatically creates an Inbound Allow rule (`Keel Proxy Core (mihomo)`) required by `mixed`/`system` TUN stacks, and `keel service uninstall` removes it. `keel doctor` audits this rule continuously.
- **User-Session WinINET (`HKCU`)**: Managed natively via Win32 Registry + `InternetSetOptionW` refresh broadcast (`keel proxy on|off|status`, or automatically in foreground live `keeld`). Shadow mode never mutates WinINET.

## 5. Local State Layout (`%LOCALAPPDATA%\Keel\`)

```text
%LOCALAPPDATA%\Keel\
├── keel.toml                  # User declarative config (never committed)
├── control.secret             # Auto-generated random loopback bearer token
├── keel.db                    # SQLite WAL flight recorder (events & probes)
├── logs/
│   └── mihomo.log             # Rotating proxy core stdout/stderr (5 MiB)
├── snapshots/                 # Atomic Last-Known-Good parsed source snapshots
└── core/
    ├── mihomo.exe             # Standalone core binary (`keel core install`)
    ├── ui/                    # Optional Zashboard static assets (`keel ui install`)
    ├── Country.mmdb           # MetaCubeX GeoIP database
    ├── geoip.dat              # MetaCubeX GeoIP dat
    ├── geosite.dat            # MetaCubeX GeoSite dat
    ├── runtime.yaml           # Compiled live golden config
    ├── runtime.last-good.yaml # Previous working live config for rollback
    └── runtime.shadow.yaml    # Isolated shadow-mode compiled config
```
