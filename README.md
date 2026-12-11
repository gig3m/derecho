<p align="center">
  <img src="docs/assets/logo.svg" alt="derecho logo" width="56" height="56" />
</p>

<h1 align="center">derecho/</h1>

<p align="center"><strong>See who's really reading your site.</strong></p>

<p align="center">
  Cookieless Rust web analytics that separates people, AI assistants, crawlers, and scrapers using your server logs and a 1 KB first-party script — with the verification basis shown for every hit.<br />
  One <strong>~8 MB</strong> static binary with embedded SQLite beside your site, or <a href="https://app.derecho.dev/register">Derecho Cloud</a> with no server.
</p>

<p align="center">
  <a href="https://derecho.dev/docs">Docs &amp; Quickstart</a> ·
  <a href="https://derecho.dev/docs/metrics">Metrics &amp; Signals</a> ·
  <a href="https://derecho.dev/llms.txt">llms.txt</a> ·
  <a href="docs/AGENT_INSTALL.md">Agent Install Prompts</a> ·
  <strong>AGPL-3.0-only</strong>
</p>

<p align="center">
  <img src="docs/assets/dashboard-site.png" alt="derecho dark-mode site dashboard showing browser-verified pageviews, visitors, AI referrals, verified AI crawlers, top pages, and referrers" width="100%" />
</p>

---

## Why `derecho`?

1. **People, AI assistants, crawlers, and noise — separated with the basis shown.**
   Script-only trackers are blind to crawlers and assistants that never run JavaScript. Raw log parsers count every scraper and datacenter probe as a visitor. Because `derecho` combines server logs with an optional **1.1 KB gzipped** first-party `/_d.js` beacon, it separates every audience cleanly:
   - **Verified AI identity:** Web Bot Auth Ed25519 signatures (**Signed**), daily-synced official provider CIDRs for OpenAI, Perplexity, and Anthropic (**IP Verified**), and a signed agent catalog (**Declared**). Spoofed AI User-Agents from unauthorized IPs are flagged as **Impersonated** and kept out of AI totals.
   - **Clean human metrics:** Pageviews, visitors, sessions, goals, and ordered funnels are browser-confirmed when `/_d.js` is active, with server-only requests, datacenter traffic, and burst scanners tracked separately.
   - **Privacy by architecture:** Zero cookies, ephemeral daily salts rotated at UTC midnight, and in first-party agent or edge mode, **raw visitor IPs never leave your origin**.
2. **Lives beside your site — no extra VPS or database.**
   Plausible CE recommends 2 GB+ RAM (Elixir + ClickHouse + Postgres). Umami needs Node.js + Postgres. `derecho` is a single static musl binary (**~8 MB**) with embedded WAL SQLite and offline auto-updating GeoIP/ASN that runs beside Nginx or Caddy on the VPS already serving your site — or scales across a multi-server fleet (`agent` + `server`) and serverless edge hosts (`@derecho/edge`).
3. **Built for coding agents.**
   - **Day-1 (Install):** Paste one prompt from [docs/AGENT_INSTALL.md](docs/AGENT_INSTALL.md) into Claude Code, Codex, Antigravity, or Cursor. Every step has deterministic JSON verification (`derecho doctor --json`, `derecho test-hit --json`, `POST /api/v1/probe`).
   - **Day-2 (Zero SSH):** Keep boot and auth config read-only in `server.toml`, while managing sites, goals, webhooks, and one-time password links live over MCP (`POST /mcp`) or `/settings` with zero restarts.

---

## Comparison

| Capability | **`derecho`** | **Plausible (Self-Hosted)** | **Umami** | **GA4** | **GoAccess** |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Sees AI Crawlers & Assistants** | **Yes** (server logs + edge) | Referrals only | Referrals only | No | Raw log lines |
| **AI Identity Verification** | **Signed (Web Bot Auth) + live CIDRs + catalog** (flags spoofs) | No | No | No | No |
| **Browser + Server Hybrid** | **Yes** (10s dedup window) | JS-only | JS-only | JS-only | Logs-only |
| **Cookies / Consent Banner** | **None** (ephemeral daily salts) | None | None | Cookies | None |
| **First-Party JS Beacon** | **1.1 KB gzipped** (`/_d.js`, optional) | ~1–2 KB | ~2 KB | ~45+ KB | None |
| **Runtime & Extra Server** | **~8 MB static binary + SQLite** (no extra VPS) | Elixir + ClickHouse + Postgres (2 GB+ RAM) | Node.js + Postgres (~1 GB VPS) | SaaS | CLI / log parser |
| **Built-in MCP Server** | **Yes** (read + write) | Community / read-only | Read-only | No | No |

---

## Three Deployment Paths

| Path | How it works | Best for |
| :--- | :--- | :--- |
| **1. One server (`standalone`)** | Single binary runs local Nginx/Caddy log tailers + local first-party `/_d.js` & `/_d` + SQLite + dashboard on one box | Single-VPS self-hosting: no extra server, zero cookies, raw IPs never leave the box |
| **2. Many servers (Hub + First-Party Agent)** | `derecho agent` on each origin tails logs and serves local `/_d.js` + `/_d`, shipping hashed batches to a self-hosted hub or Derecho Cloud | Multi-server fleets: ad-block resilient, offline spooling during outages, raw IPs never leave the origin *(log-only mode also supported for APIs/file hosts)* |
| **3. No server / Edge (`@derecho/edge`)** | Zero-dependency Web-Standards middleware serves `/_d.js` + `/_d` and ships edge hits via `waitUntil` | Cloudflare Workers/Pages, Vercel Edge Middleware, Netlify Edge Functions (0 ms latency, no VPS to manage) |

*(Fallback: static hosts that cannot run edge middleware can still load hub-hosted `/d.js`, without server-side crawler visibility.)*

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
- **Open-core boundary:** Single-player analytics (goals, ordered funnels, audience splits, AI verification, and the built-in MCP server) live in this AGPL-3.0 binary. [Derecho Cloud](https://app.derecho.dev/register) (Private Beta) runs the same core engine as a managed service with edge collection (Cloudflare, Vercel, Netlify — no VPS required) and the live agent catalog (30 days ahead of the public feed), alongside team workspaces, share links, and digests.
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
