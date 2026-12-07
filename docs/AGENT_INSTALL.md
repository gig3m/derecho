# Installing `derecho` with a Coding Agent

`derecho` is built so your coding agent (Claude Code, Codex, Antigravity, Cursor, etc.) can install, configure, and verify it end-to-end with zero guesswork.

Copy the prompt for the topology you want, fill in the bracketed values, and paste it into your agent.

---

## Prompt 1 — Standalone (All-in-One on a Single VPS)

Best for: one server running Nginx or Caddy where you want logs, first-party `/_d.js`, SQLite, and the dashboard in a single ~8.5 MB binary.

```text
Install and verify `derecho` in standalone mode on <HOST> for <DOMAIN> (site_id: <SITE_ID>):

1. Install the static binary:
   curl -fsSL https://dl.derecho.dev/install.sh | sh
2. Create `/etc/derecho/derecho.toml` (`chmod 600`) in `standalone` mode:
   - bind `127.0.0.1:8090`, db_path `/var/lib/derecho/derecho.db`, geoip_db_path `/var/lib/derecho/dbip-city-lite.mmdb`, `auto_update_geoip = true`
   - generate a fresh random `admin_token` (`drcho_<48 hex>`) and `agent_tokens` (`drcho_<48 hex>`)
   - configure `[[sites]]` for `<SITE_ID>` with domains `["<DOMAIN>", "www.<DOMAIN>"]`
   - configure `[[agent.sources]]` pointing at the existing Nginx or Caddy access log (`nginx_combined`, `nginx_json`, or `caddy_json`)
3. Download initial GeoIP + ASN databases: `derecho --config /etc/derecho/derecho.toml geoip-update`
4. Validate config: `derecho --config /etc/derecho/derecho.toml doctor --json`
5. Install and start a systemd unit (`derecho snippet systemd-server`, using `standalone` mode).
6. Wire Nginx/Caddy:
   - Reverse proxy `https://analytics.<DOMAIN>` -> `http://127.0.0.1:8090`
   - Proxy `/_d.js` and `/_d` on `<DOMAIN>` -> `http://127.0.0.1:8090` (run `derecho snippet nginx-proxy` or `caddy-proxy` for exact headers)
7. Add `<script defer src="/_d.js" data-site="<SITE_ID>"></script>` to the site's HTML `<head>`.
8. Verify: run `derecho --config /etc/derecho/derecho.toml test-hit --url http://127.0.0.1:8090 --site <SITE_ID> --json`, check `GET https://<DOMAIN>/_d.js` returns 200, and confirm `POST https://analytics.<DOMAIN>/api/v1/probe` reports `installed: true, matched_site: true`.
9. Mint a one-time dashboard password setup link via `POST https://analytics.<DOMAIN>/api/v1/password/link` (Bearer `admin_token`, `{"ttl_secs": 300}`) and return the `/setup-password?code=...` URL in your final reply so I can set my password and sign in immediately.
```

---

## Prompt 2 — Hub (`derecho server`)

Best for: one small $4/mo VPS aggregating multiple web servers and static sites.

```text
Set up a central `derecho` analytics hub on <HUB_HOST> at `https://<HUB_DOMAIN>`:

1. Install the static binary:
   curl -fsSL https://dl.derecho.dev/install.sh | sh
2. Create `/var/lib/derecho` and `/etc/derecho/server.toml` (`chmod 600`):
   - `mode = "server"`, `bind = "127.0.0.1:8090"`, `db_path = "/var/lib/derecho/derecho.db"`
   - `geoip_db_path = "/var/lib/derecho/dbip-city-lite.mmdb"`, `auto_update_geoip = true`
   - generate fresh random `admin_token` (`drcho_<48 hex>`) and `agent_tokens` (`drcho_<48 hex>`)
   - add `[[sites]]` entries for: <LIST_OF_SITES_AND_DOMAINS>
   - (optional) add `[[server.webhooks]]` with my Discord webhook URL
3. Fetch initial DB-IP City + ASN databases: `derecho --config /etc/derecho/server.toml geoip-update`
4. Validate: `derecho --config /etc/derecho/server.toml doctor --json`
5. Install and enable `/etc/systemd/system/derecho-server.service` from `derecho snippet systemd-server`.
6. Reverse proxy `https://<HUB_DOMAIN>` -> `http://127.0.0.1:8090` with Caddy or Nginx.
7. Set up a daily systemd timer running `derecho --config /etc/derecho/server.toml backup -o /var/backups/derecho/derecho-$(date +%F).db` (7-day retention).
8. Verify: `curl -fsS https://<HUB_DOMAIN>/healthz`, check Fleet Health shows City GeoIP + ASN + live AI crawler CIDRs, and if a webhook was configured, verify `POST /api/v1/webhooks/test` returns `ok: true`.
9. Mint a one-time dashboard password setup link via `POST https://<HUB_DOMAIN>/api/v1/password/link` (Bearer `admin_token`, `{"ttl_secs": 300}`) and return the `/setup-password?code=...` URL in your final reply so I can set my password and sign in immediately.
```

---

## Prompt 3 — Agent with First-Party `/_d.js` (Nginx / Laravel Forge)

Best for: production web servers where you want ad-blocker resilience, offline JS spooling, and raw visitor IPs kept strictly on the origin box (Vector #4).

```text
Install `derecho agent` with first-party `/_d.js` collection on <WEB_HOST> for `<DOMAIN>` (site_id: `<SITE_ID>`), shipping to `https://<HUB_DOMAIN>`:

1. Ensure `<SITE_ID>` and `<DOMAIN>` exist in the hub's `/etc/derecho/server.toml` first.
2. Install the static binary on <WEB_HOST> (`INSTALL_DIR="$HOME/.local/bin"` on Forge or `/usr/local/bin` on root VPS):
   curl -fsSL https://dl.derecho.dev/install.sh | sh
3. Write `agent.toml` (`chmod 600`):
   - `mode = "agent"`, `agent_id = "<AGENT_ID>"`, `hub_url = "https://<HUB_DOMAIN>"`, `token = "<AGENT_TOKEN>"`
   - `geoip_db_path` + `auto_update_geoip = true`
   - `listen = "127.0.0.1:8091"` (first-party local collector)
   - `[[sites]]` matching `<SITE_ID>` and `domains = ["<DOMAIN>", "www.<DOMAIN>"]`
   - `[[agent.sources]]` tailing the site's Nginx access log (`format = "nginx_combined"` or `"nginx_json"`)
4. Download local GeoIP + ASN databases: `derecho --config <AGENT_TOML> geoip-update`
5. Validate: `derecho --config <AGENT_TOML> doctor --json`
6. Start the daemon (systemd via `derecho snippet systemd-agent`, or a Forge Background Daemon).
7. Add the first-party Nginx location blocks from `derecho snippet nginx-proxy` (`/_d.js` and `/_d` -> `http://127.0.0.1:8091`, forwarding unescaped `$host`, `$proxy_add_x_forwarded_for`, and `$remote_addr`), test `nginx -t`, and reload Nginx.
8. Add `<script defer src="/_d.js" data-site="<SITE_ID>"></script>` to the site's HTML layout and deploy.
9. Verify:
   - `curl -fsS https://<DOMAIN>/_d.js` returns 200 and contains `/_d`
   - `GET https://<HUB_DOMAIN>/api/v1/agents` shows `<AGENT_ID>` online
   - `POST https://<HUB_DOMAIN>/api/v1/probe` shows `<SITE_ID>` with `installed: true, matched_site: true`
   - Load `https://<DOMAIN>/` in a browser and confirm a `Verified` (hybrid) hit appears in Recent Activity with real city/country.
```

---

## Prompt 4 — Agent on Caddy (Hybrid via Hub or First-Party)

```text
Install `derecho agent` on <CADDY_HOST> for `<DOMAIN>` (site_id: `<SITE_ID>`), shipping to `https://<HUB_DOMAIN>`:

1. Install the static binary:
   curl -fsSL https://dl.derecho.dev/install.sh | sh
2. Add JSON access logging with built-in rotation to the site's Caddyfile block (`derecho snippet caddy`).
3. For first-party `/_d.js`, also add the `handle /_d.js` and `handle /_d` reverse_proxy blocks from `derecho snippet caddy-proxy` and set `listen = "127.0.0.1:8091"` in `agent.toml`.
4. Write `/etc/derecho/agent.toml` (`chmod 600`), run `geoip-update`, validate with `doctor --json`, and start `derecho-agent.service` (`derecho snippet systemd-agent`).
5. Add `<script defer src="/_d.js" data-site="<SITE_ID>"></script>` (first-party) or `<script defer src="https://<HUB_DOMAIN>/d.js" data-site="<SITE_ID>"></script>` (hub-hosted) to the site's HTML.
6. Reload Caddy and verify `GET /api/v1/agents` and `POST /api/v1/probe` on the hub.
```

---

## Prompt 5 — Static / Serverless Site (JS-Only)

Best for: GitHub Pages, Cloudflare Pages, or Netlify where there is no web server log to tail.

```text
Add `derecho` analytics to my static site `<DOMAIN>` (site_id: `<SITE_ID>`):

1. Add `[[sites]]` with `id = "<SITE_ID>"` and `domains = ["<DOMAIN>"]` to the hub's `/etc/derecho/server.toml` and restart `derecho-server`.
2. Add `<script defer src="https://<HUB_DOMAIN>/d.js" data-site="<SITE_ID>"></script>` to the site's base HTML `<head>` and deploy.
3. Run `POST https://<HUB_DOMAIN>/api/v1/probe` and confirm `<SITE_ID>` reports `installed: true, matched_site: true`.
```

---

## Connecting Your Coding Agent to `derecho` via MCP

Add your hub to your agent's MCP config (`Authorization: Bearer <DERECHO_ADMIN_TOKEN>`):

```json
{
  "mcpServers": {
    "derecho": {
      "url": "https://<HUB_DOMAIN>/mcp",
      "headers": {
        "Authorization": "Bearer <DERECHO_ADMIN_TOKEN>"
      }
    }
  }
}
```

Then ask your agent:
- *"Check my derecho fleet health and summarize traffic, goals, and AI referrals across all sites over the last 7 days."*
- *"Add a new site `myblog` for `myblog.com` and attach a `Newsletter` goal on event `subscribe`."* (Zero SSH, zero restart — uses `upsert_site` and `upsert_goal` over MCP!)
- *"Add my Discord webhook and send a test notification."* (`add_webhook` + `test_webhooks`)
- *"Probe all my sites to confirm `d.js` / `/_d.js` is installed properly."* (`probe_sites`)

> Existing TOML users who want to migrate sites, goals, and webhooks from `server.toml` into SQLite for MCP/UI management can run `derecho --config /etc/derecho/server.toml config-import`, then remove those `[[sites]]` / `[[server.webhooks]]` blocks from `server.toml` and restart once.
