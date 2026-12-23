# AGENTS.md — Contributor & AI Agent Engineering Contract

This document defines the non-negotiable rules for working in the `keel` repository. Every human contributor and AI coding agent must follow these constraints on every commit.

## 1. Strict English-Only Repository Policy

- **Zero non-English (CJK) text anywhere in the repository.** All source code, comments, identifiers, error messages, CLI output, tests, fixtures, documentation (`README.md`, `AGENTS.md`, `docs/`), scripts, CI workflows, and commit messages must be written in clear, idiomatic English.
- Automated enforcement: `scripts/check-repo.ps1` and `.github/workflows/ci.yml` fail if any tracked file contains CJK characters or fullwidth CJK punctuation (`\u3000-\u303F`, `\u3400-\u4DBF`, `\u4E00-\u9FFF`, `\uF900-\uFAFF`, `\uFF00-\uFFEF`).

## 2. Clean Repository & Crate Boundaries

Keep the repository flat, predictable, and free of sprawl. Do not drop scratch scripts, ad-hoc notes, or duplicate configs in the root directory.

- Root files are strictly limited to: `Cargo.toml`, `Cargo.lock`, `README.md`, `AGENTS.md`, `LICENSE`, `.gitignore`.
- `crates/keel-core`: Pure domain logic — declarative `keel.toml` schema, zero-trust subscription parser, sovereign runtime config compiler, atomic Last-Known-Good snapshot store, core REST client & validator, SQLite WAL ledger, and host diagnostics. Must have **no** daemon event loop or UI/tray code.
- `crates/keeld`: Background supervisor daemon — OS process supervision (Win32 Job Object with `KILL_ON_JOB_CLOSE`), hysteresis active watchdog, and local authenticated control API.
- `crates/keel-cli`: Thin user-facing CLI (`keel`) — command parsing, human/JSON formatting, delegating all logic to `keel-core` or `keeld`.
- `docs/`: Concise, high-signal technical documentation (`architecture.md` and focused ADRs only).
- `scripts/`: Repo hygiene and developer automation scripts only.

Do not create parallel modules, unused stubs, or legacy compatibility shims. Refactor cleanly and delete dead code immediately.

## 3. Privacy & Security Redlines (Public Repository)

`keel` is a **public** open-source repository.

- **Never commit real user data**: no subscription URLs, provider domains, node hostnames, residential IPs, proxy passwords, UUIDs, API tokens, bearer secrets, emails, or real local config dumps.
- All personal state lives exclusively outside the repo under `%LOCALAPPDATA%\Keel\` (or `$KEEL_HOME`).
- Unit and integration tests must use strictly synthetic fixtures (`example.com`, `192.0.2.0/24`, `198.51.100.0/24`, `203.0.113.0/24`, dummy passwords like `test-secret`).
- Local API tokens must be randomly generated per host and never printed in default logs.

## 4. Continuous Maintenance of `README.md` and `AGENTS.md`

Documentation drift is treated as a bug.

- **`README.md` contract**:
  - Must accurately reflect the **current implemented state** of the repository. Never document unbuilt commands, flags, or features as already working; clearly label planned phases under Roadmap.
  - Any commit that adds, renames, or removes a CLI subcommand, config field, runtime behavior, or milestone status **must** update `README.md` in the same commit.
  - Keep `README.md` crisp, scannable, and technical — no marketing fluff or stale screenshots.
- **`AGENTS.md` contract**:
  - Any commit that changes crate boundaries, workspace structure, build/test commands, security invariants, or hygiene checks **must** update `AGENTS.md` in the same commit.
  - Keep instructions concise and actionable so agents do not burn context on outdated prose.

## 5. Technical Invariants

- **Zero-trust upstream ingestion**: Subscription parsing must extract **only** proxy node definitions. Upstream DNS, routing rules, fake-ip ranges, scripts, and TUN directives from third-party subscriptions are always discarded.
- **Sovereign network defaults**: Compiled runtime configs must enforce RFC 2544 `198.18.0.1/16` Fake-IP, explicit `fake-ip-filter` bypasses for local/LAN/NCSI domains, encrypted DoH/DoT DNS with `prefer-h3: false`, and `mihomo -t` validation prior to atomic swap.
- **Atomic snapshots**: Failed subscription fetches must never overwrite or clear the last known good snapshot.
- **No orphan cores**: On Windows, child proxy cores spawned by `keeld` must be bound to a Win32 Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
- **No stranded system proxy**: If `keel` manages WinINET proxy state, graceful shutdown and crash recovery must leave the host with clean connectivity.

## 6. Mandatory Pre-Push Verification Gate

Before committing or pushing to `main`, run and pass all four checks:

```powershell
pwsh -File scripts/check-repo.ps1
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

All four must exit with code `0`. Never skip or weaken checks to force a push.
