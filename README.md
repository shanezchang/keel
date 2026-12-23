# Keel

**A resilient Rust proxy supervisor, zero-trust subscription compiler, and self-healing network watchdog for Windows.**

[![CI](https://img.shields.io/github/actions/workflow/status/shanezchang/keel/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/shanezchang/keel/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-2024%20Edition-B7410E?style=flat-square)](Cargo.toml)
[![License](https://img.shields.io/badge/License-MIT-2F855A?style=flat-square)](LICENSE)

Keel keeps your local proxy stack steady under hostile network conditions without shipping a bloated desktop shell. Instead of rewriting proxy protocols from scratch, Keel supervises an official standalone proxy core (`mihomo` in v0.2, with a clean adapter boundary for `sing-box` next) while taking full sovereignty over subscriptions, DNS hygiene, multi-upstream failover, and active liveness recovery.

## Why Keel

Most desktop proxy GUIs fail in four predictable ways:

1. **Untrusted upstream configs**: Commercial subscriptions frequently inject polluted plaintext UDP fallback DNS, broken `fake-ip-range` CIDRs, missing `fake-ip-filter` bypasses, and stale rules.
2. **Single-point lock-in**: Manual selector groups pin all traffic to one node until it silently stalls with TLS EOFs or resets, even when backup subscriptions or self-hosted VPS nodes exist.
3. **Passive supervision**: GUI wrappers check whether the core process exists, not whether real HTTPS traffic to Google, GitHub, or AI APIs is actually flowing.
4. **Heavy shells & orphan processes**: Long-running Webview/Electron GUIs bloat memory, and abrupt exits leave orphaned cores holding ports or dead WinINET proxy settings.

Keel solves all four with a minimal, self-contained Rust workspace:

- **Zero-Trust Config Compiler (`keel-core`)**: Fetches Clash YAML (including inline `proxy-providers.*.payload`), Base64 URI lists, and static local nodes across multiple sources, strips every upstream DNS/rule/script field, sanitizes AnyTLS idle-session timeouts, preserves atomic Last-Known-Good snapshots, validates `dialer-proxy` chains, and compiles a clean, validated `runtime.yaml` with standard RFC 2544 `198.18.0.1/16` Fake-IP, encrypted DNS, `mixed` TUN stack, and tiered failover groups.
- **Self-Contained Core & Geodata Installer (`keel core install`)**: Downloads official `mihomo` binaries and MetaCubeX geodata directly into `%LOCALAPPDATA%\Keel\core\` so Keel has zero runtime dependency on third-party desktop clients.
- **Self-Healing Supervisor & Windows Service (`keeld`)**: Spawns the proxy core bound to a Win32 Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) so cores never leak as orphans, enforces a working-set memory ceiling via Win32 `K32GetProcessMemoryInfo`, runs a hysteresis-guarded active HTTPS watchdog (verifying direct ISP health before triggering failover), flushes stale connections on switch, logs every event to SQLite WAL, supports native Windows SCM service mode (`--service`), and serves a zero-RAM-when-closed embedded Web Console (plus optional Zashboard via `keel ui install`).
- **Safe Side-by-Side Shadow Mode (`--shadow`)**: Test real subscriptions, compiled configs, failover, and live HTTPS traffic on isolated loopback ports (`17899` / `19097` / `17898`) with TUN and WinINET disabled — zero disruption to your active network.

## Repository Structure

```text
keel/
├── crates/
│   ├── keel-core/   # Config schema, zero-trust parser, compiler, snapshots, assets, WinINET, core API, SQLite ledger, doctor
│   ├── keeld/       # Background supervisor daemon, Win32 Job Object + RSS monitor, active watchdog, Windows Service, Web Console
│   └── keel-cli/    # Thin `keel` CLI binary
├── docs/
│   └── architecture.md
├── scripts/
│   └── check-repo.ps1
├── AGENTS.md        # Contributor & AI agent engineering contract
└── Cargo.toml
```

All personal configuration, subscription URLs, snapshots, runtime configs, core binaries, and SQLite databases live strictly outside the repository in `%LOCALAPPDATA%\Keel\` (override with `KEEL_HOME`).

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

# Or register as a SYSTEM Windows Service for zero-UAC TUN mode on boot (Administrator terminal)
keel service install
keel service start
keel proxy on
```

## CLI Reference (Implemented)

Global flag: `--shadow` targets isolated shadow ports (`17899` / `19097` / `17898`) with TUN and WinINET disabled.

- `keel init [--force]` — Create `%LOCALAPPDATA%\Keel\keel.toml` with clean defaults.
- `keel sync [--offline] [--shadow]` — Fetch sources (or reuse snapshots with `--offline`), compile `runtime.yaml`, validate with `mihomo -t`, preserve `runtime.last-good.yaml`, and hot-reload via payload API (rolling back automatically if reload fails).
- `keel status [--json] [--shadow]` — Show console URL, daemon/watchdog state, core PID & RSS MB, latency, connections, and active groups.
- `keel switch <group> <node> [--shadow]` — Switch a selector group and flush stale connections.
- `keel doctor [--json] [--shadow]` — Audit core binary, config validity, native WinINET proxy state, physical NIC EEE power-saving flags, DNS Fake-IP sanity, and live direct/proxied latency.
- `keel test [--shadow]` — Probe direct and proxied endpoints with timing output.
- `keel events [--limit N] [--json]` — Show recent sync, probe, failover, and restart events recorded in SQLite.
- `keel core status | install [--proxy-port N]` — Inspect or download standalone official `mihomo.exe` and geodata into `%LOCALAPPDATA%\Keel\core\`.
- `keel ui install [--proxy-port N]` — Download official Zashboard static Web UI into `%LOCALAPPDATA%\Keel\core\ui\`.
- `keel proxy status | on | off` — Inspect or toggle native Windows WinINET (`HKCU`) system proxy with instant OS refresh broadcast.
- `keel service status | install [--keeld-path P] | uninstall | start | stop` — Manage the `KeelService` Windows Service.

## Roadmap

- **Phase 1 (Completed — v0.1)**: Clean Rust workspace, zero-trust multi-source parser & compiler, atomic Last-Known-Good snapshots, `mihomo -t` validation, Job Object supervisor, active HTTPS watchdog, SQLite WAL ledger, and core CLI.
- **Phase 2 (Current — v0.2)**: Inline `proxy-providers` ingestion, dangling `dialer-proxy` validation, payload hot-reload with last-good rollback, first-class `--shadow` mode, standalone core/geodata & Zashboard installer, native WinINET control, Win32 RSS memory ceiling guard, embedded Web Console, and native Windows Service (`KeelService`).
- **Phase 3 (Planned)**: Minimal system tray, webhook/Telegram outage notifications, `sing-box` `CoreAdapter`, and read-only MCP server for AI-assisted network diagnostics.

See [docs/architecture.md](docs/architecture.md) for the complete system design and [AGENTS.md](AGENTS.md) for engineering rules.

## License

[MIT](LICENSE)
