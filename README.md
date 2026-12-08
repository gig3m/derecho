<p align="center">
  <img src="docs/assets/logo.svg" alt="derecho logo" width="56" height="56" />
</p>

<h1 align="center">derecho/</h1>

<p align="center"><strong>Complete analytics that live beside your site.</strong></p>

<p align="center">
  One <strong>~8.5 MB</strong> static Rust binary. <strong>~8–10 MiB of live RAM.</strong> No extra VPS, no ClickHouse, no Postgres, no Docker Compose stack.<br />
  Installed by your coding agent in 60 seconds, operated Day-2 over a built-in <strong>14-tool read-write MCP server</strong> with zero SSH.
</p>

<p align="center">
  <a href="https://derecho.dev/docs">Docs &amp; Quickstart</a> ·
  <a href="https://derecho.dev/llms.txt">llms.txt</a> ·
  <a href="docs/AGENT_INSTALL.md">Agent Install Prompts</a> ·
  <strong>AGPL-3.0-only</strong>
</p>

<p align="center">
  <img src="docs/assets/dashboard-site.png" alt="derecho dark-mode site dashboard showing browser-verified pageviews, visitors, AI referrals, verified AI crawlers, top pages, and referrers" width="100%" />
</p>

---

## Why `derecho`?

1. **Runs right beside your website — no extra VPS.**
   Plausible Community Edition recommends 2 GB+ RAM (Elixir + ClickHouse + PostgreSQL in Docker). Umami requires Node.js 20+ and PostgreSQL (typically a 1 GB+ VPS). `derecho` is a single static musl binary (~8.5 MB) with embedded WAL SQLite and `mmap` auto-updating GeoIP/ASN that runs at **~8–10 MiB RSS** on the exact same $4–$10 box already serving your site — or scales into a multi-server fleet (`agent` + `server`) using the exact same binary.
2. **Built for the AI-native developer.**
   - **Day-1 (Install):** Copy-paste one prompt from [docs/AGENT_INSTALL.md](docs/AGENT_INSTALL.md) into Claude Code, Codex, Antigravity, or Cursor. Every step has deterministic JSON verification (`derecho doctor --json`, `derecho test-hit --json`, `POST /api/v1/probe`).
   - **Day-2 (Zero SSH):** Keep boot and auth config strictly read-only in `server.toml`, while adding sites, conversion goals, Discord/HMAC webhooks, and one-time password setup links live via **14 MCP tools** (`POST /mcp`) or `/settings` — zero SSH, zero restarts.
3. **The complete picture — real humans, verified AI crawlers, and server traffic.**
   JS-only trackers miss ad-blocked browsers and are blind to AI crawlers. Raw log analyzers count every scraper and cloud probe as a "visitor." Because `derecho` sits right beside Nginx/Caddy, it brings both layers together cleanly:
   - **Pageviews, Visitors & Sessions** are strictly **browser-verified** (confirmed by an optional **1.1 KB gzipped** first-party `fetch keepalive` beacon at `/_d.js` that avoids default third-party blocklists, while server logs still capture blocked requests separately).
   - **Log requests** are tracked separately and split into `unverified` vs. `automated` via offline ASN datacenter filtering and SPA-safe burst-scanner detection.
   - **AI crawlers** (`GPTBot`, `OAI-SearchBot`, `ChatGPT-User`, `PerplexityBot`, `Perplexity-User`) are **verified against daily-synced official IP CIDRs** to flag spoofed User-Agents (with Anthropic's published IP ranges checked without false-positive spoofing), alongside first-class **AI answer-engine referrals**.
   - **Privacy by architecture:** cookieless ephemeral daily salts rotated at UTC midnight, and in first-party agent mode (`agent.listen`), **raw visitor IPs never leave your web server**.

---

## Comparison

| Capability | **`derecho`** | **Plausible (Self-Hosted)** | **Umami** | **GA4** | **GoAccess** |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Runtime Footprint** | **1 binary (~8.5 MB), ~8–10 MiB RSS** | Elixir + ClickHouse + Postgres (2 GB+ RAM rec.) | Node.js 20+ + Postgres (1 GB+ VPS typical) | SaaS (heavy JS) | CLI / log parser |
| **Needs Its Own VPS?** | **No** — runs beside your site | Usually yes | Usually yes | SaaS | No |
| **JS Beacon Size** | **1.1 KB gzipped** (optional, first-party `/_d.js`) | ~1–2 KB | ~2 KB | ~45+ KB | None |
| **Complete Browser + Server + AI Split** | **Yes** (6 collection vectors) | JS-only | JS-only | JS-only | Logs-only |
| **AI Crawler Verification (Live CIDRs)** | **Yes** (OpenAI & Perplexity daily-synced, flags spoofs) | No | No | No | No |
| **Built-in MCP Server** | **Yes (14 read + write tools)** | Community / read-only | Read-only | No | No |
| **Auto-Updating Offline GeoIP + ASN** | **Yes (zero-restart hot swap)** | Manual / MaxMind key | Manual | N/A | Manual |
| **Cookies / localStorage** | **None (cookieless daily salts)** | None | None | Cookies | None |

---

## One Binary, Six Collection Vectors

| Vector | How it works | Best for |
| :--- | :--- | :--- |
| **1. Logs-only** | `derecho agent` tails Nginx/Caddy logs (no JS) — tracks **Log requests** & **AI crawlers** cleanly | APIs, docs, download hosts, zero-frontend-touch servers |
| **2. JS-only (Hub)** | Static site loads `<script defer src="https://hub/d.js" data-site="...">` (1.1 KB gzipped) | Static hosts where you can't run edge middleware |
| **3. Hybrid via Hub** | `derecho agent` tails logs + browser loads hub `/d.js`; deduplicated into `Verified` views | Fast multi-server rollout without proxy changes |
| **4. First-Party Agent (`agent.listen`)** | `derecho agent` tails logs **and** serves `/_d.js` + `/_d` locally behind Nginx/Caddy | Ad-blocker resilience, offline JS spooling, **raw IPs never leave the origin box** |
| **5. Standalone** | Single binary runs local tailers + local `/_d.js` + SQLite + dashboard on one box | Single-VPS self-hosting (Vector #4 out of the gate) |
| **6. Edge Middleware (`@derecho/edge`)** | Zero-dependency Web-Standards middleware serves `/_d.js` + `/_d` and ships edge hits via `waitUntil` | Cloudflare Workers/Pages, Vercel Edge, Netlify Edge (0 ms latency, zero raw IPs leaving the edge) |

---

## Start in 60 Seconds

### Option A — Let Your Coding Agent Do It (Recommended)
Paste one of the copy-ready prompts in **[docs/AGENT_INSTALL.md](docs/AGENT_INSTALL.md)** (or point your agent at `https://derecho.dev/llms.txt`).

### Option B — Manual CLI (Standalone on One VPS)
```bash
# 1. Install the static Linux x86_64 musl or macOS arm64 binary (SHA-256 verified)
curl -fsSL https://dl.derecho.dev/install.sh | sh

# 2. Generate config with fresh random tokens
derecho init --mode standalone

# 3. Download initial DB-IP City + ASN Lite databases (auto-updates monthly thereafter)
derecho geoip-update

# 4. Verify config, DB, and log readability
derecho doctor --json

# 5. Start standalone server + dashboard (default: http://127.0.0.1:8090)
derecho standalone
```

### Central Hub + Agents
```bash
# On hub (e.g. a $4/mo 512 MB VPS):
derecho init --mode server
derecho snippet systemd-server
derecho --config /etc/derecho/server.toml doctor --json

# On each web server:
derecho snippet nginx            # or: caddy, logrotate
derecho snippet nginx-proxy      # or: caddy-proxy (for first-party /_d.js)
derecho snippet systemd-agent
derecho --config /etc/derecho/agent.toml doctor --json
```

### Browser Beacon & Custom Events (1.1 KB gzipped)
```html
<!-- First-party (recommended; pair with nginx-proxy or caddy-proxy) -->
<script defer src="/_d.js" data-site="mysite"></script>

<!-- Or hub-hosted (zero proxy config) -->
<script defer src="https://analytics.example.com/d.js" data-site="mysite"></script>
```
```js
// Track any custom goal event from client JS:
window.derecho("signup");
```

---

## Built-in MCP Server (14 Tools)

Point any MCP client at `POST https://<your-hub>/mcp` with `Authorization: Bearer <admin_token>`.

**Read & Diagnostics:**
- `list_sites` — configured properties and traffic summary
- `get_report` — verified pageviews, visitors, sessions, goals, top pages/referrers, AI crawlers & referrals, locations, clients, campaigns (with composable drill-down filters)
- `get_recent_hits` — paginated recent visits/requests with capture mode (`Verified`, `Browser`, `Log`, `Pixel`)
- `get_agents` — connected agents, versions, spool depth, and last heartbeat
- `probe_sites` — live DNS-pinned HTML check for `d.js` / `/_d.js` across all sites
- `list_webhooks` — configured webhooks (`id`, `masked_url`, `source`, `events`, `sites`, `has_secret`) so agents can inspect or discover IDs for `delete_webhook`
- `test_webhooks` — synchronous delivery test across all configured webhooks (URLs masked)

**Zero-SSH Day-2 Management (`db`-owned entries, zero restart):**
- `upsert_site` / `delete_site` — create, update, or remove SQLite-managed sites (`server.toml` sites stay read-only and return `409 Conflict` on collision)
- `upsert_goal` / `delete_goal` — attach or remove conversion goals on any site (including `server.toml` sites)
- `add_webhook` / `delete_webhook` — add or remove Discord or HMAC-SHA256 webhooks with instant worker hot-reload and DNS-pinned SSRF protection
- `create_password_link` — mint a single-use, 2-minute `/setup-password` browser URL so the operator can set or reset their dashboard password without sharing plaintext with the agent (Argon2id hash stored in SQLite; `server.toml` `admin_password_hash` hard-wins if set)

Existing TOML users who want to move sites, goals, and webhooks into SQLite can run `derecho config-import`, remove those blocks from `server.toml`, and restart once.

---

## Goals, Webhooks & Auto-Updates

- **Goals & Funnels:** Match either custom JS events (`event = "signup"`) or path prefixes (`path = "/pricing"`), defined in `server.toml` (`[[sites.goals]]`, `[[sites.funnels]]`) or added live via MCP / `/settings`.
- **Open-core boundary:** Single-player analytics (including goals, ordered funnels, briefing splits, AI crawlers, and the 14-tool MCP server) live in this AGPL-3.0 binary. [Derecho Cloud](https://app.derecho.dev/register) (Private Beta) runs the same core engine as a managed multi-tenant service with team workspaces, passphrase-protected share links, scheduled email digests, and extended retention.
- **Webhooks:** Non-blocking per-endpoint workers for `goal_hit`, `agent_offline`, `agent_recovered`, and `5xx_spike`. Discord webhook URLs auto-format as color-coded rich embeds; generic endpoints receive JSON with `X-Derecho-Signature: sha256=<hex>`.
- **Auto-updating enrichment & signed agent catalog:** With `auto_update_geoip = true` and `auto_update_catalog = true` (both default), `derecho` refreshes DB-IP City/ASN Lite monthly, fetches the minisign-verified public agent catalog (`https://dl.derecho.dev/catalog/latest.json`, CC BY 4.0, 30 days behind Derecho Cloud's live feed) and Web Bot Auth Ed25519 key directories daily, triggers reclassification automatically when `classification_hash` changes, and syncs both catalog and official IP ranges to agents via `GET /ingest/v1/catalog` and `GET /ingest/v1/bot-ips` with zero restarts. Site owners can layer custom agents in `server.toml` (`[[server.custom_agents]]`).

---

## CLI Reference

```bash
derecho init --mode standalone|server|agent
derecho doctor --json
derecho status --json
derecho query --site <id> --hours 24 --json
derecho snippet nginx|nginx-proxy|caddy|caddy-proxy|logrotate|systemd-server|systemd-agent|script
derecho config-import
derecho hash-password
derecho geoip-update [--dir /var/lib/derecho] [--force]
derecho backup -o snapshot.db
derecho reclassify [--site <id>] [--dry-run] [--json]
derecho test-hit --url http://127.0.0.1:8090 --site default --json
```

---

## Building & Testing

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Multi-process load, accuracy, latency, and RSS benchmark
cargo build --release --bins
./target/release/derecho-sim --events 10000 --agents 4
```

## License

Licensed under **AGPL-3.0-only** (see [LICENSE](LICENSE)) — self-hosted is free and open source. Commercial licensing and hosted cloud inquiries are welcome as the managed offering rolls out.
