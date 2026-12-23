# Keel

**A resilient Rust proxy supervisor, zero-trust subscription compiler, and self-healing network watchdog for Windows.**

[![CI](https://img.shields.io/github/actions/workflow/status/shanezchang/keel/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/shanezchang/keel/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-2024%20Edition-B7410E?style=flat-square)](Cargo.toml)
[![License](https://img.shields.io/badge/License-MIT-2F855A?style=flat-square)](LICENSE)

Keel keeps your local proxy stack steady under hostile network conditions without shipping a bloated desktop shell. Instead of rewriting proxy protocols from scratch, Keel supervises an official standalone proxy core (`mihomo`, with room for a `sing-box` adapter later) while taking full sovereignty over subscriptions, DNS hygiene, multi-upstream failover, and active liveness recovery.

## Why Keel

Most desktop proxy GUIs fail in four predictable ways:

1. **Untrusted upstream configs**: Commercial subscriptions frequently inject polluted plaintext UDP fallback DNS, broken `fake-ip-range` CIDRs, missing `fake-ip-filter` bypasses, and stale rules.
2. **Single-point lock-in**: Manual selector groups pin all traffic to one node until it silently stalls with TLS EOFs or resets, even when backup subscriptions or self-hosted VPS nodes exist.
3. **Passive supervision**: GUI wrappers check whether the core process exists, not whether real HTTPS traffic to Google, GitHub, or AI APIs is actually flowing — or they blindly wipe all active connections (including `DIRECT` SSH/LAN sessions) on switch.
4. **Heavy shells & Windows TUN traps**: Long-running Webview/Electron GUIs bloat memory, `mixed`/`system` TUN silently hangs without an Inbound Firewall rule, boot race conditions mis-bind virtual Hyper-V/WSL2 adapters, and abrupt exits leave orphaned cores holding ports.

Keel solves all four with a minimal, self-contained Rust workspace:

- **Zero-Trust Config Compiler (`keel-core`)**: Fetches Clash YAML (including inline `proxy-providers.*.payload`), Base64/plain URI lists (`anytls`, `vless`, `vmess`, `trojan`, `hysteria2`, `ss`, `socks5`, `http` with `ws-opts`/`grpc-opts`/`alpn`), and static local nodes across multiple sources with transient-EOF retry. Strips every upstream DNS/rule/script field, sanitizes AnyTLS idle-session timeouts, preserves atomic Last-Known-Good snapshots, validates `dialer-proxy` chains, and compiles a clean `runtime.yaml` with RFC 2544 `198.18.0.1/16` Fake-IP, `cache-algorithm: arc`, `geosite:cn,private` DNS policy, `mixed` TUN, `Auto-Failover`, and `AI-Auto` resilient fallback groups.
- **Self-Contained Core & Zashboard Installer (`keel core install` / `keel ui install`)**: Downloads official `mihomo` binaries, MetaCubeX geodata, and optional Zashboard directly into `%LOCALAPPDATA%\Keel\core\` so Keel has zero dependency on third-party desktop clients.
- **Self-Healing Supervisor & Windows Service (`keeld`)**: Spawns `mihomo` bound to a Win32 Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) with 5 MiB rotating core logs (`logs/mihomo.log`) and crash-loop exponential backoff, enforces a Win32 RSS memory ceiling (`K32GetProcessMemoryInfo`), runs a hysteresis-guarded concurrent HTTPS watchdog (refreshing group delays first, verifying direct ISP health before failover, rebuilding TUN routes after ISP outage recovery, and flushing **only** affected proxied connections so `DIRECT` traffic stays untouched), auto-syncs subscriptions on a schedule, and runs natively under Windows SCM (`KeelService`, dependent on `NlaSvc/Dhcp/Netman` with automatic firewall rule setup).
- **Safe Side-by-Side Shadow Mode (`--shadow`)**: Test real subscriptions, compiled configs, failover, and live HTTPS traffic on isolated loopback ports (`17899` / `19097` / `17898`) with TUN and WinINET disabled — zero disruption to your active network.

## Repository Structure

```text
keel/
├── crates/
│   ├── keel-core/   # Config schema, zero-trust parser, compiler, snapshots, assets, WinINET, core API, SQLite ledger, doctor
│   ├── keeld/       # Background supervisor daemon, Win32 Job Object + RSS monitor, concurrent watchdog, auto-sync, control API, Windows Service
│   └── keel-cli/    # Thin `keel` CLI binary
├── docs/
│   └── architecture.md
├── scripts/
│   └── check-repo.ps1
├── AGENTS.md        # Contributor & AI agent engineering contract
└── Cargo.toml
```

All personal configuration, subscription URLs, snapshots, runtime configs, core binaries, logs, and SQLite databases live strictly outside the repository in `%LOCALAPPDATA%\Keel\` (override with `KEEL_HOME`).

## Quick Start

### Prerequisites

- Rust 1.85+ (2024 edition)

### Build

```powershell
cargo build --release
```

Produces two standalone binaries in `target/release/`:
- `keel.exe` — CLI tool
- `keeld.exe` — background supervisor daemon and Windows Service host

### Standalone Setup & Shadow Verification

```powershell
# 1. Create a clean local config template at %LOCALAPPDATA%\Keel\keel.toml
keel init

# 2. Install standalone official mihomo core + MetaCubeX geodata (and optional Zashboard UI)
keel core install
keel ui install

# 3. Edit %LOCALAPPDATA%\Keel\keel.toml to add your upstream sources

# 4. Verify safely in Shadow Mode (isolated port 17899, TUN & WinINET untouched)
keel sync --shadow
keeld --shadow
keel status --shadow
keel test --shadow
```

### Live Mode & Windows Service

```powershell
# Compile live runtime.yaml and hot-reload running core
keel sync

# Foreground live run (automatically manages WinINET proxy on start/exit)
keeld

# Or register as a SYSTEM Windows Service (adds NlaSvc/Dhcp/Netman deps + mihomo firewall rule; Administrator required)
keel service install
keel service start
keel proxy on
```

## CLI Reference (Implemented)

Global flag: `--shadow` targets isolated shadow ports (`17899` / `19097` / `17898`) with TUN and WinINET disabled.

- `keel init [--force]` — Create `%LOCALAPPDATA%\Keel\keel.toml` with clean defaults.
- `keel sync [--offline] [--shadow]` — Fetch sources (or reuse snapshots with `--offline`), compile `runtime.yaml`, validate with `mihomo -t`, preserve `runtime.last-good.yaml`, and hot-reload via payload API (rolling back automatically if reload fails).
- `keel status [--json] [--shadow]` — Show Zashboard URL (if installed), daemon/watchdog state, core PID & RSS MB, latency, connections, and active groups (`Select`, `Auto-Failover`, `AI-Dev`, `AI-Auto`, `Residential`).
- `keel switch <group> <node> [--shadow]` — Switch a selector group and flush only proxied connections routed through that group (`DIRECT` connections stay intact).
- `keel doctor [--json] [--shadow]` — Audit core binary, config validity, Windows Firewall Inbound Allow rule, native WinINET proxy state, physical NIC EEE power-saving flags, DNS Fake-IP sanity, and live direct/proxied latency.
- `keel test [--shadow]` — Probe direct and proxied endpoints with timing output.
- `keel events [--limit N] [--json]` — Show recent sync, probe, failover, and restart events recorded in SQLite.
- `keel core status | install [--proxy-port N]` — Inspect or download standalone official `mihomo.exe` and geodata into `%LOCALAPPDATA%\Keel\core\`.
- `keel ui install [--proxy-port N]` — Download official Zashboard static Web UI into `%LOCALAPPDATA%\Keel\core\ui\`.
- `keel proxy status | on | off` — Inspect or toggle native Windows WinINET (`HKCU`) system proxy with instant OS refresh broadcast.
- `keel service status | install [--keeld-path P] | uninstall | start | stop` — Manage `KeelService` (including `NlaSvc/Dhcp/Netman` boot dependencies and the `Keel Proxy Core (mihomo)` firewall rule).

## Scope & Philosophy

Keel intentionally stays focused on core networking reliability. It does **not** ship a custom Electron/Webview GUI, custom web dashboard (use official Zashboard via `keel ui install`), chat alert bots, or bloated plugin layers. Future work is limited to an optional `sing-box` `CoreAdapter` if needed.

See [docs/architecture.md](docs/architecture.md) for the complete system design and [AGENTS.md](AGENTS.md) for engineering rules.

## License

[MIT](LICENSE)
