# Keel

**A resilient Rust proxy supervisor, zero-trust subscription compiler, and self-healing network watchdog for Windows.**

[![CI](https://img.shields.io/github/actions/workflow/status/shanezchang/keel/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/shanezchang/keel/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-2024%20Edition-B7410E?style=flat-square)](Cargo.toml)
[![License](https://img.shields.io/badge/License-MIT-2F855A?style=flat-square)](LICENSE)

Keel keeps your local proxy stack steady under hostile network conditions without shipping a bloated desktop shell. Instead of rewriting proxy protocols from scratch, Keel supervises an official proxy core (`mihomo` in v1, with a clean adapter boundary for `sing-box` next) while taking full sovereignty over subscriptions, DNS hygiene, multi-upstream failover, and active liveness recovery.

## Why Keel

Most desktop proxy GUIs fail in four predictable ways:

1. **Untrusted upstream configs**: Commercial subscriptions frequently inject polluted plaintext UDP fallback DNS, broken `fake-ip-range` CIDRs, missing `fake-ip-filter` bypasses, and stale rules.
2. **Single-point lock-in**: Manual selector groups pin all traffic to one node until it silently stalls with TLS EOFs or resets, even when backup subscriptions or self-hosted VPS nodes exist.
3. **Passive supervision**: GUI wrappers check whether the core process exists, not whether real HTTPS traffic to Google, GitHub, or AI APIs is actually flowing.
4. **Heavy shells & orphan processes**: Long-running Webview/Electron GUIs bloat memory, and abrupt exits leave orphaned cores holding ports or dead WinINET proxy settings.

Keel solves all four with a minimal Rust workspace:

- **Zero-Trust Config Compiler (`keel-core`)**: Fetches Clash YAML, Base64 URI lists, and static local nodes across multiple sources, strips every upstream DNS/rule/script field, sanitizes AnyTLS idle-session timeouts, preserves atomic Last-Known-Good snapshots, and compiles a clean, validated `runtime.yaml` with standard RFC 2544 `198.18.0.1/16` Fake-IP, encrypted DNS, `mixed` TUN stack, `dialer-proxy` chains, and tiered failover groups.
- **Self-Healing Supervisor (`keeld`)**: Spawns the proxy core bound to a Win32 Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) so cores never leak as orphans, runs a hysteresis-guarded active HTTPS watchdog (verifying direct ISP health before triggering failover), flushes stale connections on switch, and logs every switch and outage to a local SQLite WAL ledger.
- **Fast CLI & Host Diagnostics (`keel`)**: Inspect active routes, trigger zero-downtime syncs, switch groups, audit host NIC power-saving (EEE) / DNS / WinINET state with `keel doctor`, and review historical incidents from SQLite.

## Repository Structure

```text
keel/
├── crates/
│   ├── keel-core/   # Config schema, zero-trust parser, compiler, snapshots, core API, SQLite ledger, doctor
│   ├── keeld/       # Background supervisor daemon, Win32 Job Object binding, active watchdog, control API
│   └── keel-cli/    # Thin `keel` CLI binary
├── docs/
│   └── architecture.md
├── scripts/
│   └── check-repo.ps1
├── AGENTS.md        # Contributor & AI agent engineering contract
└── Cargo.toml
```

All personal configuration, subscription URLs, snapshots, runtime configs, and SQLite databases live strictly outside the repository in `%LOCALAPPDATA%\Keel\` (override with `KEEL_HOME`).

## Quick Start

### Prerequisites

- Rust 1.85+ (2024 edition)
- Official `mihomo` binary installed locally (configured via `core.binary_path` in `keel.toml`)

### Build

```powershell
cargo build --release
```

Produces two binaries in `target/release/`:
- `keel.exe` — CLI tool
- `keeld.exe` — background supervisor daemon

### Initialize & Sync

```powershell
# 1. Generate a clean local config template at %LOCALAPPDATA%\Keel\keel.toml
keel init

# 2. Edit %LOCALAPPDATA%\Keel\keel.toml to add your upstream sources and core path
# 3. Fetch sources, compile runtime.yaml, validate with `mihomo -t`, and hot-reload if running
keel sync

# 4. Run host network diagnostics (NIC EEE, WinINET, DNS, proxy listener, live probes)
keel doctor
```

### Run the Supervisor

```powershell
# Run keeld in the foreground (Ctrl+C cleanly terminates both keeld and the bound core)
keeld

# Or inspect state / switch groups / view failover history from another terminal
keel status
keel switch Select Auto-Failover
keel test
keel events --limit 20
```

## CLI Reference (Implemented)

- `keel init [--force]` — Create `%LOCALAPPDATA%\Keel\keel.toml` with clean defaults.
- `keel sync [--offline]` — Fetch sources (or reuse snapshots with `--offline`), compile `runtime.yaml`, validate with `mihomo -t`, and hot-reload a running core.
- `keel status [--json]` — Show core version, memory, mixed-port state, active groups, and watchdog status.
- `keel switch <group> <node>` — Switch a selector group and close stale active connections.
- `keel doctor [--json]` — Audit core binary, config validity, WinINET proxy settings, Realtek/NIC EEE power-saving flags, DNS resolution, and live direct/proxied latency.
- `keel test` — Probe direct and proxied endpoints with timing output.
- `keel events [--limit N] [--json]` — Show recent sync, probe, failover, and restart events recorded in SQLite.

## Roadmap

- **Phase 1 (Current — v0.1)**: Clean Rust workspace, zero-trust multi-source parser & compiler, atomic Last-Known-Good snapshots, `mihomo -t` validation, Job Object supervisor (`keeld`), active HTTPS watchdog, SQLite WAL ledger, and core CLI (`init`, `sync`, `status`, `switch`, `doctor`, `test`, `events`).
- **Phase 2**: Native Windows Service (`SYSTEM`) registration for zero-UAC TUN mode, WinINET lifecycle guard, OS sleep/wake network-change hooks, and embedded static Web UI (Zashboard + watchdog status page).
- **Phase 3**: Minimal system tray, webhook/Telegram outage alerts, `sing-box` `CoreAdapter`, and read-only MCP server for AI-assisted network diagnostics.

See [docs/architecture.md](docs/architecture.md) for the complete system design and [AGENTS.md](AGENTS.md) for engineering rules.

## License

[MIT](LICENSE)
