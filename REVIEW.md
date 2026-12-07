# Code Review Guide — `derecho` (OSS + `derecho-core`)

## What failure looks like
- **Metric drift between OSS and Cloud:** `derecho-core::storage::query::query_site_report_auto` is the single source of truth. Rollup tables (`stats_hourly`, `sessions`, `stats_geo_hourly`) must stay consistent with `raw_events` filtering (`verified_only`, `3xx`/`4xx`/`5xx` exclusions).
- **Schema / migration breakage:** SQLite migrations in `crates/derecho-core/src/storage/migrations.rs` must be idempotent (`CREATE TABLE/INDEX IF NOT EXISTS`) and safe on existing production tenant DBs (`org_*.db`) and live WAL databases.
- **Privacy / PII leaks:** Never store raw client IPs. Visitor hashes must use rotating daily salts (`hash.rs`).
- **Ingest / proxy spoofing:** `client.rs` must only trust `X-Forwarded-For` / `X-Real-IP` / `CF-Connecting-IP` from configured `TRUSTED_PROXIES`.
- **Collector script regressions:** `crates/derecho/assets/d.js` and `packages/edge/src/core.js` (`FALLBACK_D_JS`) must stay in parity with `derecho-cloud/assets/d.js`, remain `< 1.5 KB` raw (`< 1 KB` gzip), and never throw or block page loads.

## Risk tiers
- **High:**
  - `crates/derecho-core/src/storage/migrations.rs`
  - `crates/derecho-core/src/storage/writer.rs`
  - `crates/derecho-core/src/auth.rs`, `client.rs`, `hash.rs`
  - `crates/derecho/assets/d.js`, `packages/edge/src/core.js`
  - `.github/workflows/`
- **Normal:** `crates/derecho-core/src/storage/query.rs`, `classify.rs`, `dedup.rs`, CLI/hub handlers.
- **Low:** Docs, tests, comments.

## Required checks
```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
