# AGENTS.md — Contributor & AI Agent Engineering Contract

This document defines the non-negotiable rules for working in the `keel` repository. Every human contributor and AI coding agent must follow these constraints on every commit.

## 1. Strict English-Only Repository Policy

- **Zero non-English (CJK) text anywhere in the repository.** All source code, comments, identifiers, error messages, CLI output, tests, fixtures, documentation (`README.md`, `AGENTS.md`, `docs/`), scripts, CI workflows, and commit messages must be written in clear, idiomatic English.
- Automated enforcement: `scripts/check-repo.ps1` and `.github/workflows/ci.yml` fail if any tracked file contains CJK characters or fullwidth CJK punctuation (`\u3000-\u303F`, `\u3400-\u4DBF`, `\u4E00-\u9FFF`, `\uF900-\uFAFF`, `\uFF00-\uFFEF`).

## 2. Clean Repository & Crate Boundaries

Keep the repository flat, predictable, and free of sprawl. Do not drop scratch scripts, ad-hoc notes, custom web UIs, or duplicate configs in the root directory.

- Root files are strictly limited to: `Cargo.toml`, `Cargo.lock`, `README.md`, `AGENTS.md`, `LICENSE`, `.gitignore`.
- `crates/keel-core`: Pure domain logic — declarative `keel.toml` schema & shadow mode overrides (`config`), zero-trust subscription parser (`parser`), sovereign runtime config compiler (`compiler`), atomic Last-Known-Good snapshot store (`snapshot`), standalone core/geodata/Zashboard installer (`assets`), native WinINET registry/broadcast control (`wininet`), core REST client & validator (`mihomo`), SQLite WAL ledger (`ledger`), and host diagnostics (`doctor`). Must have **no** daemon event loop or Windows SCM code.
- `crates/keeld`: Background supervisor daemon — OS process supervision with Win32 Job Object (`KILL_ON_JOB_CLOSE`), 5 MiB rotating core logs, and RSS memory sampling (`supervisor`), hysteresis active watchdog with crash-loop backoff, concurrent failover, ISP-recovery TUN rebuild, and scheduled auto-sync (`watchdog`), authenticated loopback JSON control API (`control`), and Windows Service SCM host (`service`).
- `crates/keel-cli`: Thin user-facing CLI (`keel`) — command parsing, human/JSON formatting, Windows Service (`sc.exe`) & Firewall (`netsh advfirewall`) management, delegating domain logic to `keel-core` or `keeld`.
- `docs/`: Concise, high-signal technical documentation (`architecture.md` and focused ADRs only).
- `scripts/`: Repo hygiene and developer automation scripts only.

Do not create parallel modules, unused stubs, custom dashboards, or legacy compatibility shims. Refactor cleanly and delete dead code immediately.

## 3. Privacy & Security Redlines (Public Repository)

`keel` is a **public** open-source repository.

- **Never commit real user data**: no subscription URLs, provider domains, node hostnames, residential IPs, proxy passwords, UUIDs, API tokens, bearer secrets, emails, or real local config dumps.
- All personal state lives exclusively outside the repo under `%LOCALAPPDATA%\Keel\` (or `$KEEL_HOME`).
- Unit and integration tests must use strictly synthetic fixtures (`example.com`, `192.0.2.0/24`, `198.51.100.0/24`, `203.0.113.0/24`, dummy passwords like `test-secret`).
- Local API tokens must be randomly generated per host and never printed in default logs.

## 4. Continuous Maintenance of `README.md` and `AGENTS.md`

Documentation drift is treated as a bug.

- **`README.md` contract**:
  - Must accurately reflect the **current implemented state** of the repository. Never document unbuilt commands, flags, or features as already working.
  - Any commit that adds, renames, or removes a CLI subcommand, config field, runtime behavior, or architectural invariant **must** update `README.md` in the same commit.
  - Keep `README.md` crisp, scannable, and technical — no marketing fluff or stale claims.
- **`AGENTS.md` contract**:
  - Any commit that changes crate boundaries, workspace structure, build/test commands, security invariants, or hygiene checks **must** update `AGENTS.md` in the same commit.
  - Keep instructions concise and actionable so agents do not burn context on outdated prose.

## 5. Technical Invariants

- **Zero-trust upstream ingestion**: Subscription parsing must extract **only** proxy node definitions (supporting `proxies`, legacy `Proxy`, inline `proxy-providers.*.payload`, and Base64/plain URI lists including `ws-opts`/`grpc-opts`/`alpn`). Upstream DNS, routing rules, fake-ip ranges, scripts, and TUN directives from third-party subscriptions are always discarded.
- **Sovereign network defaults**: Compiled runtime configs must enforce RFC 2544 `198.18.0.1/16` Fake-IP, `cache-algorithm: arc`, explicit `fake-ip-filter` bypasses, `prefer-h3: false`, `respect-rules: false` by default with `nameserver-policy` for `geosite:cn,private`, `AI-Auto` automatic failover under `AI-Dev`, valid `dialer-proxy` target checking, and `mihomo -t` validation prior to atomic swap.
- **Targeted connection hygiene**: Failover and manual switches must **never** blindly terminate `DIRECT` or unrelated sessions; only proxied connections matching the switched group may be closed.
- **Atomic snapshots & reload safety**: Failed subscription fetches must never overwrite the Last-Known-Good snapshot. Live reloads must use payload reload (`PUT /configs?force=true`) and restore `runtime.last-good.yaml` if live reload fails.
- **Zero-impact shadow isolation**: `--shadow` mode must never bind production ports, create a TUN interface, or mutate WinINET settings.
- **No orphan cores & safe boot**: On Windows, child proxy cores spawned by `keeld` must be bound to a Win32 Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, log to rotating `logs/mihomo.log`, obey crash-loop exponential backoff, wait for host IPv4 readiness in service mode, and pair `KeelService` with `NlaSvc/Dhcp/Netman` dependencies and a Windows Firewall Inbound Allow rule for `mihomo.exe`.
- **Self-contained runtime**: Keel must function cleanly using its own `%LOCALAPPDATA%\Keel\core\` binary and geodata with zero dependency on any external desktop proxy client.

## 6. Mandatory Pre-Push Verification Gate

Before committing or pushing to `main`, run and pass all four checks:

```powershell
pwsh -File scripts/check-repo.ps1
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

All four must exit with code `0`. Never skip or weaken checks to force a push.
