# Keel Architecture

Keel separates **configuration sovereignty**, **core supervision**, and **user interaction** into three small crates inside a single Rust workspace.

## 1. Crate Boundaries

```text
+-------------------------------------------------------------------+
|  keel-cli (`keel`)                                                |
|  Thin command-line UX (human + --json, --shadow, service/proxy)   |
+--------------------+------------------------------+---------------+
                     |                              |
                     | Local HTTP Control API       | Direct library calls
                     v                              v
+--------------------------------------+   +------------------------+
|  keeld (`keeld`)                     |   |  keel-core             |
|  - Win32 Job Object + RSS Monitor    +-->|  - keel.toml & Shadow  |
|  - Hysteresis Active Watchdog        |   |  - Zero-Trust Parser   |
|  - Embedded Web Console & Control API|   |  - Golden Compiler     |
|  - Windows SCM Service (`--service`) |   |  - Atomic Snapshots    |
+--------------------+-----------------+   |  - Asset Installer     |
                     |                     |  - Native WinINET      |
                     | Spawns & controls   |  - Mihomo REST Client  |
                     v                     |  - SQLite WAL Ledger   |
+--------------------------------------+   |  - Host Doctor         |
|  Standalone Core (`core/mihomo.exe`) |   +------------------------+
|  - Mixed HTTP/SOCKS5 (127.0.0.1:7897)|
|  - TUN Interface (`stack: mixed`)    |
|  - Controller API + optional Zashboard
+--------------------------------------+
```

## 2. Zero-Trust Compilation Pipeline

1. **Ingest**: Load each enabled source declared in `keel.toml` (`clash_yaml`, `uri_list`, or `local_yaml`). Clash YAML ingestion extracts nodes from top-level `proxies`, legacy `Proxy`, and inline `proxy-providers.*.payload`.
2. **Snapshot**: On successful fetch, atomically persist parsed nodes to `%LOCALAPPDATA%\Keel\snapshots\<source>.json`. On fetch or parse failure, fall back to the previous Last-Known-Good snapshot rather than dropping working nodes.
3. **Sanitize**:
   - Strip all untrusted upstream `dns`, `tun`, `rules`, `rule-providers`, and `script` fields.
   - Normalize AnyTLS nodes with explicit `idle-session-check-interval`, `idle-session-timeout`, and `min-idle-session` defaults to prevent silent stale-session EOFs.
   - Deduplicate node names deterministically and apply optional `include` / `exclude` regex filters.
   - Inject `dialer-proxy` onto chained nodes and strip any dangling `dialer-proxy` references whose target is absent from the compiled graph.
4. **Compile**: Assemble a single deterministic `core/runtime.yaml` (or `core/runtime.shadow.yaml` in `--shadow` mode):
   - Sovereign DNS: `enhanced-mode: fake-ip`, RFC 2544 `198.18.0.1/16`, explicit `fake-ip-filter`, `prefer-h3: false`, encrypted domestic `nameserver` and `proxy-server-nameserver`, encrypted overseas `fallback` with `respect-rules: true`.
   - Sovereign TUN: `stack: mixed`, `auto-route: true`, `auto-detect-interface: true`, `dns-hijack: [any:53, tcp://any:53]` (automatically disabled in `--shadow` mode).
   - Optional Web UI: automatically mounts `external-ui: ui` when `%LOCALAPPDATA%\Keel\core\ui\index.html` is installed via `keel ui install`.
   - Tiered Proxy Groups:
     - `Select` (top-level manual/auto switch)
     - `Auto-Failover` (`fallback`: Primary -> Backup -> Fallback-VPS)
     - `Auto-Fastest` (`url-test` with tolerance)
     - `AI-Dev` (dedicated route for AI APIs, GitHub, and developer platforms)
     - `Residential` (optional group for clean residential exit nodes)
     - Regional `url-test` groups (`HK`, `JP`, `SG`, `US`, `TW`, `EU`) emitted only when matching nodes exist.
5. **Validate, Swap & Payload Hot-Reload**: Run `mihomo -t -d <core_dir> -f runtime.candidate.yaml`. Preserve `runtime.last-good.yaml`, swap atomically, and push the compiled payload via `PUT /configs?force=true`. If live reload fails, automatically roll back to `runtime.last-good.yaml`.

## 3. Hysteresis Watchdog & Memory Guard

```text
  [Healthy] --(1 probe fail)--> [Degraded] --(3s fast retry fails)--> [Failover]
      ^                              |                                     |
      |<-----(retry succeeds)--------+                                     |
      |                                     probe alternate groups         |
      |                                     + DELETE /connections          v
      +<------(post-switch probe passes)------------------------ [VerifySwitch]
                                                                           |
                                                   (all tiers fail &       |
                                                    direct ISP is UP)      v
                                                                   [CoreRestart]
```

- **ISP outage guard**: Before switching groups or restarting the core, the watchdog checks direct domestic connectivity. If the physical link is down, Keel transitions to `isp_down` without thrashing proxy state.
- **RSS memory guard**: On Windows, `keeld` samples the child core's working set via `K32GetProcessMemoryInfo`. Three consecutive samples above `watchdog.max_memory_mb` trigger a graceful restart and record a `memory_restart` event in SQLite.

## 4. Privilege Split & WinINET Lifecycle

- **Windows Service (`KeelService`)**: Runs `keeld.exe --service --home "<KeelHome>"` under `SYSTEM` for zero-UAC TUN mode on boot. Passing `--home` explicitly prevents Session 0 `SYSTEM` profile path mismatch.
- **User-Session WinINET (`HKCU`)**: Managed natively via Win32 Registry + `InternetSetOptionW` refresh broadcast (`keel proxy on|off|status`, or automatically in foreground live `keeld`). Shadow mode never mutates WinINET.

## 5. Local State Layout (`%LOCALAPPDATA%\Keel\`)

```text
%LOCALAPPDATA%\Keel\
├── keel.toml                  # User declarative config (never committed)
├── control.secret             # Auto-generated random loopback bearer token
├── keel.db                    # SQLite WAL flight recorder (events & probes)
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
