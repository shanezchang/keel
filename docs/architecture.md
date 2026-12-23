# Keel Architecture

Keel separates **configuration sovereignty**, **core supervision**, and **user interaction** into three small crates inside a single Rust workspace.

## 1. Crate Boundaries

```text
+-------------------------------------------------------------------+
|  keel-cli (`keel`)                                                |
|  Thin command-line UX (human + --json output, zero business logic)|
+--------------------+------------------------------+---------------+
                     |                              |
                     | Local HTTP Control API       | Direct library calls
                     v                              v
+--------------------------------------+   +------------------------+
|  keeld (`keeld`)                     |   |  keel-core             |
|  - Win32 Job Object Core Supervisor  +-->|  - keel.toml Schema    |
|  - Hysteresis Active Watchdog        |   |  - Zero-Trust Parser   |
|  - Local Authenticated Control API   |   |  - Golden Compiler     |
+--------------------+-----------------+   |  - Atomic Snapshots    |
                     |                     |  - Mihomo REST Client  |
                     | Spawns & controls   |  - SQLite WAL Ledger   |
                     v                     |  - Host Doctor         |
+--------------------------------------+   +------------------------+
|  Official Proxy Core (`mihomo.exe`)  |
|  - Mixed HTTP/SOCKS5 (127.0.0.1:7897)|
|  - TUN Interface (`stack: mixed`)    |
|  - Local Controller API              |
+--------------------------------------+
```

## 2. Zero-Trust Compilation Pipeline

1. **Ingest**: Load each enabled source declared in `keel.toml` (`clash_yaml`, `uri_list`, `local_yaml`, or `inline`).
2. **Snapshot**: On successful remote fetch, atomically persist raw nodes to `%LOCALAPPDATA%\Keel\snapshots\<source>.json`. On fetch failure, fall back to the previous Last-Known-Good snapshot rather than dropping nodes.
3. **Sanitize**:
   - Strip all untrusted upstream `dns`, `tun`, `rules`, `rule-providers`, and `script` fields.
   - Normalize AnyTLS nodes with explicit `idle-session-check-interval`, `idle-session-timeout`, and `min-idle-session` defaults to prevent silent stale-session EOFs.
   - Deduplicate node names deterministically and apply optional `include` / `exclude` regex filters.
   - Inject `dialer-proxy` onto chained nodes (for example, routing a residential SOCKS5/HTTP node through a low-latency transit group).
4. **Compile**: Assemble a single deterministic `runtime.yaml`:
   - Sovereign DNS: `enhanced-mode: fake-ip`, RFC 2544 `198.18.0.1/16`, explicit `fake-ip-filter`, `prefer-h3: false`, encrypted domestic `nameserver` and `proxy-server-nameserver`, encrypted overseas `fallback` with `respect-rules: true`.
   - Sovereign TUN: `stack: mixed`, `auto-route: true`, `auto-detect-interface: true`, `dns-hijack: [any:53, tcp://any:53]`.
   - Tiered Proxy Groups:
     - `Select` (top-level manual/auto switch)
     - `Auto-Failover` (`fallback`: Primary -> Backup -> Self-Hosted Fallback)
     - `Auto-Fastest` (`url-test` with tolerance)
     - `AI-Dev` (dedicated route for AI APIs, GitHub, and developer platforms)
     - `Residential` (optional group for clean residential exit nodes)
     - Regional `url-test` groups (`HK`, `JP`, `SG`, `US`, `TW`, `EU`) emitted only when matching nodes exist.
5. **Validate & Swap**: Run `mihomo -t -d <work_dir> -f runtime.candidate.yaml`. Only replace `runtime.yaml` and call `PUT /configs?force=true` when validation succeeds.

## 3. Hysteresis Watchdog State Machine

```text
  [Healthy] --(1 probe fail)--> [Degraded] --(2s fast retry fails)--> [Failover]
      ^                              |                                     |
      |<-----(retry succeeds)--------+                                     |
      |                                     switch group / trigger delay   |
      |                                     + DELETE /connections          v
      +<------(post-switch probe passes)------------------------ [VerifySwitch]
                                                                           |
                                                   (all tiers fail &       |
                                                    direct ISP is UP)      v
                                                                   [CoreRestart]
```

Crucial guard: before escalating from `Degraded` to `Failover` or `CoreRestart`, the watchdog performs a lightweight direct check to domestic connectivity. If physical internet is down, Keel logs `isp_down` and avoids thrashing proxy groups or restarting the core.

## 4. Local State Layout (`%LOCALAPPDATA%\Keel\`)

```text
%LOCALAPPDATA%\Keel\
├── keel.toml             # User declarative config (never committed)
├── runtime.yaml          # Compiled golden mihomo config
├── control.secret        # Auto-generated random loopback bearer token
├── keel.db               # SQLite WAL flight recorder (events & probes)
├── snapshots/            # Atomic Last-Known-Good parsed source snapshots
└── core/                 # Core working directory (GeoIP/GeoSite assets & logs)
```
