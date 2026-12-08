pub fn print_snippet(target: &str) -> anyhow::Result<()> {
    match target.to_ascii_lowercase().as_str() {
        "nginx" => {
            println!(
                r#"# Option A (built-in combined format — zero root nginx.conf changes, works on Forge):
access_log /var/log/nginx/site-access.log combined;

# Option B (structured JSON format — add inside http {{ ... }} in /etc/nginx/nginx.conf; captures Web Bot Auth signature headers):
log_format derecho_json escape=json
  '{{"ts":$msec,"host":"$host","scheme":"$scheme","method":"$request_method","uri":"$request_uri","status":$status,"bytes":$body_bytes_sent,"ip":"$remote_addr","ua":"$http_user_agent","referer":"$http_referer","sig":"$http_signature","sig_input":"$http_signature_input","sig_agent":"$http_signature_agent"}}';
# Inside server {{ ... }}:
access_log /var/log/nginx/derecho-access.json derecho_json;

# Then add to derecho.toml under [[agent.sources]]:
# [[agent.sources]]
# format = "nginx_combined" # or "nginx_json"
# path = "/var/log/nginx/site-access.log"
# default_site_id = "default""#
            );
            Ok(())
        }
        "caddy" => {
            println!(
                r#"# Add inside your site block in /etc/caddy/Caddyfile (includes built-in rotation):
log {{
    output file /var/log/caddy/access.log {{
        roll_size 50mb
        roll_keep 2
    }}
    format json
}}

# Then add to derecho.toml under [[agent.sources]]:
# [[agent.sources]]
# format = "caddy_json"
# path = "/var/log/caddy/access.log"
# default_site_id = "default""#
            );
            Ok(())
        }
        "nginx-proxy" => {
            println!(
                r#"# First-party /_d.js & /_d proxy to a local derecho agent (or standalone).
# Requires `listen = "127.0.0.1:8091"` under [agent] (or `bind = "127.0.0.1:8090"` under [server] for standalone — update port to 8090):
# WARNING: Never proxy /_d across the internet to a remote hub (its proxy will strip X-Forwarded-For).
location = /_d.js {{
    proxy_pass http://127.0.0.1:8091;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Real-IP $remote_addr;
}}

location = /_d {{
    proxy_pass http://127.0.0.1:8091;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Real-IP $remote_addr;
}}"#
            );
            Ok(())
        }
        "caddy-proxy" => {
            println!(
                r#"# First-party /_d.js & /_d proxy to a local derecho agent (or standalone).
# Add inside your site block in /etc/caddy/Caddyfile:
handle /_d.js {{
    reverse_proxy 127.0.0.1:8091
}}

handle /_d {{
    reverse_proxy 127.0.0.1:8091
}}"#
            );
            Ok(())
        }
        "logrotate" => {
            println!(
                r#"# Drop into /etc/logrotate.d/derecho if logging outside /var/log/nginx/*.log:
/home/forge/.derecho/*-access.log {{
    weekly
    rotate 2
    compress
    missingok
    notifempty
    copytruncate
}}"#
            );
            Ok(())
        }
        "systemd-server" => {
            println!(
                r#"# /etc/systemd/system/derecho-server.service
[Unit]
Description=derecho analytics hub
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
StateDirectory=derecho
StateDirectoryMode=0700
UMask=0077
WorkingDirectory=/var/lib/derecho
ExecStart=/usr/local/bin/derecho --config /etc/derecho/server.toml server
Restart=on-failure
RestartSec=3
MemoryMax=128M
NoNewPrivileges=true

[Install]
WantedBy=multi-user.target"#
            );
            Ok(())
        }
        "systemd-agent" => {
            println!(
                r#"# /etc/systemd/system/derecho-agent.service
[Unit]
Description=derecho edge log & beacon agent
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
StateDirectory=derecho
StateDirectoryMode=0700
UMask=0077
WorkingDirectory=/var/lib/derecho
ExecStart=/usr/local/bin/derecho --config /etc/derecho/agent.toml agent
Restart=on-failure
RestartSec=3
MemoryMax=64M
NoNewPrivileges=true

[Install]
WantedBy=multi-user.target"#
            );
            Ok(())
        }
        "script" => {
            println!(
                r#"<!-- Option 1: First-party (recommended, avoids third-party blocklists; pair with nginx-proxy, caddy-proxy, or @derecho/edge) -->
<script defer src="/_d.js" data-site="default"></script>

<!-- Option 2: Hub-hosted (zero proxy changes; replace host & data-site) -->
<script defer src="https://analytics.example.com/d.js" data-site="default"></script>"#
            );
            Ok(())
        }
        "cloudflare-worker" => {
            println!(
                r#"// worker/index.js (Cloudflare Worker with Static Assets)
// wrangler.jsonc: set main = "worker/index.js", assets.binding = "ASSETS",
// assets.run_worker_first = ["/", "/docs/*", "/llms.txt", "/_d.js", "/_d"],
// vars = {{ DERECHO_HUB_URL, DERECHO_SITE_ID }}, and secret DERECHO_AGENT_TOKEN.
import {{ createCloudflareWorkerHandler }} from "@derecho/edge/cloudflare-worker";

export default createCloudflareWorkerHandler();"#
            );
            Ok(())
        }
        "cloudflare-pages" => {
            println!(
                r#"// functions/_middleware.js (Cloudflare Pages)
// Set DERECHO_HUB_URL, DERECHO_SITE_ID, and secret DERECHO_AGENT_TOKEN in Pages Settings.
import {{ createCloudflarePagesMiddleware }} from "@derecho/edge/cloudflare-pages";

export const onRequest = createCloudflarePagesMiddleware();"#
            );
            Ok(())
        }
        "vercel-middleware" => {
            println!(
                r#"// middleware.ts (Vercel Edge Middleware — Next.js, Astro, SvelteKit, static)
// Set DERECHO_HUB_URL, DERECHO_SITE_ID, and DERECHO_AGENT_TOKEN in Vercel env vars.
import {{ waitUntil }} from "@vercel/functions";
import {{ createVercelMiddleware }} from "@derecho/edge/vercel";

export default createVercelMiddleware({{ waitUntil }});

export const config = {{
  matcher: ["/", "/((?!_next/static|_next/image|favicon\\.ico|.*\\.(?:css|js|svg|png|jpe?g|webp|woff2?)$).*)"],
}};"#
            );
            Ok(())
        }
        "netlify-edge" => {
            println!(
                r#"// netlify/edge-functions/derecho.ts (Netlify Edge Functions)
// Set DERECHO_HUB_URL, DERECHO_SITE_ID, and DERECHO_AGENT_TOKEN in Netlify env vars.
import {{ createNetlifyEdgeHandler }} from "@derecho/edge/netlify";

export default createNetlifyEdgeHandler();

export const config = {{
  path: "/*",
  excludedPath: ["/*.css", "/*.js", "/*.svg", "/*.png", "/*.jpg", "/*.webp", "/*.woff2", "/favicon.ico"],
}};"#
            );
            Ok(())
        }
        other => anyhow::bail!(
            "unknown snippet target '{other}' (expected: nginx, nginx-proxy, caddy, caddy-proxy, logrotate, systemd-server, systemd-agent, script, cloudflare-worker, cloudflare-pages, vercel-middleware, netlify-edge)"
        ),
    }
}
