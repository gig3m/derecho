<p align="center">
  <img src="docs/assets/logo.svg" alt="derecho logo" width="56" height="56" />
</p>

<h1 align="center">derecho/</h1>

<p align="center">
  <strong>See who's really reading your site.</strong><br />
  Cookieless Rust web analytics that separates people, AI assistants, crawlers, and bots.
</p>

<p align="center">
  <a href="https://derecho.dev">Website</a> ·
  <a href="https://derecho.dev/docs">Docs</a> ·
  <a href="https://app.derecho.dev/register">Cloud (Beta)</a> ·
  <a href="https://discord.gg/YXCxhnuVNZ">Discord</a> ·
  <a href="https://github.com/gig3m/derecho/releases">Releases</a>
</p>

<br />

<p align="center">
  <img src="docs/assets/dashboard-site.png" alt="derecho site dashboard" width="100%" />
</p>

<br />

Script-only trackers can't see crawlers or AI assistants that never run JavaScript. Raw log parsers count every scraper as a visitor. **derecho** reads your server logs alongside an optional 1 KB first-party script — so you get clean human metrics and verified AI traffic in one place, with zero cookies and no extra server to babysit.

## Highlights

- **Humans, AI, and noise — separated.** Pageviews, visitors, sessions, goals, and funnels stay clean while AI assistants, crawlers, and scrapers are tracked in their own lane.
- **Proof, not guesses.** Identifies AI readers using Web Bot Auth signatures, official provider IP ranges, and a signed agent catalog — and flags spoofed bots as impersonated.
- **No cookies, no consent banner.** Ephemeral daily visitor hashes rotate at midnight; in first-party agent or edge mode, raw IPs never leave your origin.
- **One ~8 MB binary.** Embedded SQLite, auto-updating offline GeoIP, and zero external database — runs right beside Nginx or Caddy on the box you already have.
- **Runs anywhere.** Standalone on one VPS, hub-and-spoke across many servers, or serverless at the edge on Cloudflare, Vercel, and Netlify.
- **Built for coding agents.** Point Claude Code, Codex, or Cursor at [`derecho.dev/llms.txt`](https://derecho.dev/llms.txt) to install, verify, and operate over MCP.

## Quick Start

Install the static binary (Linux `x86_64` musl or macOS `arm64`):

```bash
curl -fsSL https://dl.derecho.dev/install.sh | sh
derecho init --mode standalone
derecho standalone
```

Or hand this prompt to your coding agent:

> Read `https://derecho.dev/llms.txt` and install derecho in standalone mode for `example.com`.

## Documentation

Full guides and references live at **[derecho.dev/docs](https://derecho.dev/docs)**:

- [Quickstart & Deployment Paths](https://derecho.dev/docs/vectors) — standalone, multi-server agents, and `@derecho/edge`
- [Install with a Coding Agent](https://derecho.dev/docs/agent-install) — copy-ready setup prompts
- [MCP Server](https://derecho.dev/docs/mcp) — query reports and manage sites, goals, and webhooks
- [Metrics & Signals](https://derecho.dev/docs/metrics) — how views, sessions, funnels, and AI tiers are calculated
- [Configuration & CLI](https://derecho.dev/docs/configuration) — `server.toml`, webhooks, backups, and upgrades

## Derecho Cloud

Don't want to manage a box? **[Derecho Cloud](https://app.derecho.dev/register)** (Private Beta) runs the same open-source engine as a hosted service with edge collection for Cloudflare, Vercel, and Netlify plus the live agent catalog (30 days ahead of the public feed).

## Development

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## License

Licensed under [AGPL-3.0-only](LICENSE). Self-hosted is free and open source.
