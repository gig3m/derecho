use crate::wire::TrafficKind;
use url::Url;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Classification {
    pub traffic_kind: TrafficKind,
    pub bot_name: Option<String>,
    pub ai_referral: Option<String>,
}

const AI_CRAWLERS: &[(&str, &str)] = &[
    ("oai-searchbot", "OAI-SearchBot"),
    ("chatgpt-user", "ChatGPT-User"),
    ("gptbot", "GPTBot"),
    ("claude-searchbot", "Claude-SearchBot"),
    ("claude-user", "Claude-User"),
    ("claudebot", "ClaudeBot"),
    ("claude-web", "Claude-Web"),
    ("anthropic-ai", "anthropic-ai"),
    ("perplexity-user", "Perplexity-User"),
    ("perplexitybot", "PerplexityBot"),
    ("google-extended", "Google-Extended"),
    ("googleother", "GoogleOther"),
    ("applebot-extended", "Applebot-Extended"),
    ("meta-externalagent", "Meta-ExternalAgent"),
    ("meta-externalfetcher", "Meta-ExternalFetcher"),
    ("bytespider", "Bytespider"),
    ("ccbot", "CCBot"),
    ("amazonbot", "Amazonbot"),
    ("cohere-ai", "cohere-ai"),
    ("diffbot", "Diffbot"),
    ("youbot", "YouBot"),
    ("duckassistbot", "DuckAssistBot"),
    ("mistralai-user", "MistralAI-User"),
];

const KNOWN_BOTS: &[(&str, &str)] = &[
    ("googlebot", "Googlebot"),
    ("bingbot", "Bingbot"),
    ("duckduckbot", "DuckDuckBot"),
    ("applebot", "Applebot"),
    ("yandexbot", "YandexBot"),
    ("baiduspider", "Baiduspider"),
    ("ahrefsbot", "AhrefsBot"),
    ("semrushbot", "SemrushBot"),
    ("mj12bot", "MJ12bot"),
    ("gatus/", "Gatus"),
    ("uptime-kuma", "Uptime-Kuma"),
    ("uptimerobot", "UptimeRobot"),
    ("betterstack", "BetterStack"),
    ("ohdear", "OhDear"),
    ("statuscake", "StatusCake"),
    ("checkly", "Checkly"),
    ("site24x7", "Site24x7"),
    ("datadog", "Datadog"),
    ("blackbox exporter", "BlackboxExporter"),
    ("kube-probe", "kube-probe"),
    ("hetrixtools", "HetrixTools"),
    ("freshping", "Freshping"),
    ("pingdom", "Pingdom"),
    ("facebookexternalhit", "FacebookBot"),
    ("twitterbot", "Twitterbot"),
    ("linkedinbot", "LinkedInBot"),
    ("slackbot", "Slackbot"),
    ("discordbot", "Discordbot"),
    ("whatsapp/", "WhatsApp"),
    ("telegrambot", "TelegramBot"),
    ("headlesschrome", "HeadlessChrome"),
    ("playwright", "Playwright"),
    ("puppeteer", "Puppeteer"),
    ("phantomjs", "PhantomJS"),
    ("selenium", "Selenium"),
    ("curl/", "curl"),
    ("wget/", "wget"),
    ("httpie/", "HTTPie"),
    ("python-requests", "python-requests"),
    ("python-urllib", "python-urllib"),
    ("aiohttp/", "aiohttp"),
    ("httpx/", "httpx"),
    ("scrapy/", "Scrapy"),
    ("go-http-client", "Go-http-client"),
    ("node-fetch", "node-fetch"),
    ("undici", "undici"),
    ("axios/", "axios"),
    ("okhttp/", "okhttp"),
    ("reqwest/", "reqwest"),
    ("guzzlehttp", "GuzzleHttp"),
    ("faraday", "Faraday"),
    ("libwww-perl", "libwww-perl"),
    ("java/", "Java"),
    ("zgrab", "ZGrab"),
    ("censys", "Censys"),
    ("shodan", "Shodan"),
    ("masscan", "Masscan"),
    ("nuclei", "Nuclei"),
    ("nmap", "Nmap"),
];

const AI_REFERRAL_DOMAINS: &[(&str, &str)] = &[
    ("chatgpt.com", "ChatGPT"),
    ("chat.openai.com", "ChatGPT"),
    ("perplexity.ai", "Perplexity"),
    ("claude.ai", "Claude"),
    ("gemini.google.com", "Gemini"),
    ("copilot.microsoft.com", "Copilot"),
    ("grok.com", "Grok"),
    ("x.ai", "Grok"),
    ("you.com", "You.com"),
    ("kagi.com", "Kagi"),
    ("phind.com", "Phind"),
];

pub fn classify_request(
    user_agent: &str,
    referrer_host: Option<&str>,
    utm_source: Option<&str>,
) -> Classification {
    let ua_lower = user_agent.to_ascii_lowercase();

    if ua_lower.trim().is_empty() {
        return Classification {
            traffic_kind: TrafficKind::Bot,
            bot_name: Some("Empty-UA".to_string()),
            ai_referral: None,
        };
    }

    for (needle, canonical) in AI_CRAWLERS {
        if ua_lower.contains(needle) {
            return Classification {
                traffic_kind: TrafficKind::AiCrawler,
                bot_name: Some((*canonical).to_string()),
                ai_referral: None,
            };
        }
    }

    for (needle, canonical) in KNOWN_BOTS {
        if ua_lower.contains(needle) {
            return Classification {
                traffic_kind: TrafficKind::Bot,
                bot_name: Some((*canonical).to_string()),
                ai_referral: None,
            };
        }
    }

    if ua_lower.contains("bot")
        || ua_lower.contains("spider")
        || ua_lower.contains("crawler")
        || ua_lower.contains("scraper")
        || ua_lower.contains("slurp")
        || ua_lower.contains("monitor")
        || ua_lower.contains("healthcheck")
        || ua_lower.contains("uptime")
    {
        return Classification {
            traffic_kind: TrafficKind::Bot,
            bot_name: Some(extract_client_token(user_agent).unwrap_or_else(|| "GenericBot".into())),
            ai_referral: None,
        };
    }

    // Require a real browser signature for server-side human classification; non-browser HTTP
    // clients (monitors, CLI tools, custom scripts) default to Bot with their product token.
    if !looks_like_browser(&ua_lower) {
        return Classification {
            traffic_kind: TrafficKind::Bot,
            bot_name: Some(
                extract_client_token(user_agent).unwrap_or_else(|| "UnknownClient".into()),
            ),
            ai_referral: None,
        };
    }

    let ai_referral = detect_ai_referral(referrer_host, utm_source);
    Classification {
        traffic_kind: TrafficKind::Human,
        bot_name: None,
        ai_referral,
    }
}

fn looks_like_browser(ua_lower: &str) -> bool {
    let has_prefix = ua_lower.contains("mozilla/") || ua_lower.contains("opera/");
    let has_engine = ua_lower.contains("applewebkit/")
        || ua_lower.contains("gecko/")
        || ua_lower.contains("trident/")
        || ua_lower.contains("presto/")
        || ua_lower.contains("chrome/")
        || ua_lower.contains("crios/")
        || ua_lower.contains("firefox/")
        || ua_lower.contains("fxios/")
        || ua_lower.contains("safari/")
        || ua_lower.contains("edg/");
    has_prefix && has_engine
}

fn extract_client_token(ua: &str) -> Option<String> {
    let token = ua.split_whitespace().next()?.trim();
    if token.is_empty() || token == "-" || token.to_ascii_lowercase().starts_with("mozilla/") {
        return None;
    }
    let truncated: String = token.chars().take(40).collect();
    Some(truncated)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClientInfo {
    pub browser: Option<String>,
    pub os: Option<String>,
    pub device: Option<String>,
}

/// Lightweight zero-dependency browser / OS / device parser for human User-Agents.
pub fn parse_client(user_agent: &str) -> ClientInfo {
    let ua = user_agent.to_ascii_lowercase();
    if ua.trim().is_empty() {
        return ClientInfo::default();
    }

    let browser = if ua.contains("edg/") || ua.contains("edga/") || ua.contains("edgios/") {
        Some("Edge")
    } else if ua.contains("opr/") || ua.contains("opera/") {
        Some("Opera")
    } else if ua.contains("samsungbrowser/") {
        Some("Samsung Internet")
    } else if ua.contains("duckduckgo/") {
        Some("DuckDuckGo")
    } else if ua.contains("firefox/") || ua.contains("fxios/") {
        Some("Firefox")
    } else if ua.contains("chrome/") || ua.contains("crios/") {
        Some("Chrome")
    } else if ua.contains("safari/") {
        Some("Safari")
    } else if ua.contains("msie ") || ua.contains("trident/") {
        Some("IE")
    } else {
        None
    };

    let os = if ua.contains("iphone") || ua.contains("ipad") || ua.contains("ipod") {
        Some("iOS")
    } else if ua.contains("android") {
        Some("Android")
    } else if ua.contains("cros ") || ua.contains("; cros") {
        Some("ChromeOS")
    } else if ua.contains("windows") {
        Some("Windows")
    } else if ua.contains("mac os x") || ua.contains("macintosh") {
        Some("macOS")
    } else if ua.contains("linux") {
        Some("Linux")
    } else {
        None
    };

    let device = if ua.contains("ipad")
        || ua.contains("tablet")
        || ua.contains("playbook")
        || ua.contains("silk/")
        || (ua.contains("android") && !ua.contains("mobile"))
    {
        Some("tablet")
    } else if ua.contains("mobile")
        || ua.contains("iphone")
        || ua.contains("ipod")
        || ua.contains("android")
    {
        Some("mobile")
    } else if os.is_some() || browser.is_some() {
        Some("desktop")
    } else {
        None
    };

    ClientInfo {
        browser: browser.map(str::to_string),
        os: os.map(str::to_string),
        device: device.map(str::to_string),
    }
}

const AI_UTM_ALIASES: &[(&str, &str)] = &[
    ("chatgpt", "ChatGPT"),
    ("openai", "ChatGPT"),
    ("perplexity", "Perplexity"),
    ("claude", "Claude"),
    ("anthropic", "Claude"),
    ("gemini", "Gemini"),
    ("copilot", "Copilot"),
    ("grok", "Grok"),
    ("kagi", "Kagi"),
    ("phind", "Phind"),
];

pub fn detect_ai_referral(referrer_host: Option<&str>, utm_source: Option<&str>) -> Option<String> {
    if let Some(host) = referrer_host {
        let host_lower = host.to_ascii_lowercase();
        for (domain, name) in AI_REFERRAL_DOMAINS {
            if host_lower == *domain || host_lower.ends_with(&format!(".{domain}")) {
                return Some((*name).to_string());
            }
        }
    }
    if let Some(utm) = utm_source {
        let utm_lower = utm.trim().to_ascii_lowercase();
        for (domain, name) in AI_REFERRAL_DOMAINS {
            if utm_lower == *domain {
                return Some((*name).to_string());
            }
        }
        for (alias, name) in AI_UTM_ALIASES {
            if utm_lower == *alias {
                return Some((*name).to_string());
            }
        }
    }
    None
}

fn normalize_referrer_host(host: &str) -> String {
    match host {
        "t.co" => "x.com".to_string(),
        "l.facebook.com" | "m.facebook.com" | "lm.facebook.com" | "web.facebook.com" | "fb.com" => {
            "facebook.com".to_string()
        }
        "l.instagram.com" | "m.instagram.com" => "instagram.com".to_string(),
        "old.reddit.com" | "out.reddit.com" | "np.reddit.com" | "amp.reddit.com" => {
            "reddit.com".to_string()
        }
        "lnkd.in" => "linkedin.com".to_string(),
        "l.threads.net" => "threads.net".to_string(),
        "m.youtube.com" | "youtu.be" => "youtube.com".to_string(),
        "gemini.google.com" => "gemini.google.com".to_string(),
        h if h == "google.com" || h.ends_with(".google.com") || is_google_cctld(h) => {
            "google.com".to_string()
        }
        _ => host.to_string(),
    }
}

fn is_google_cctld(host: &str) -> bool {
    let Some(rest) = host.strip_prefix("google.") else {
        return false;
    };
    // Match 2-letter ccTLDs (google.de, google.fr) or google.co.uk / google.com.au.
    (rest.len() == 2 && rest.bytes().all(|b| b.is_ascii_alphabetic()))
        || rest
            .strip_prefix("co.")
            .or_else(|| rest.strip_prefix("com."))
            .is_some_and(|cc| cc.len() == 2 && cc.bytes().all(|b| b.is_ascii_alphabetic()))
}

/// Extract normalized referrer host (lowercase, `www.` stripped, common social/search aliases
/// collapsed), returning `None` for invalid URLs or self-referrals matching `own_domains`.
pub fn extract_referrer_host(raw_referer: &str, own_domains: &[String]) -> Option<String> {
    let trimmed = raw_referer.trim();
    if trimmed.is_empty() || trimmed == "-" {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let stripped = host.strip_prefix("www.").unwrap_or(&host);
    let normalized = normalize_referrer_host(stripped);
    if own_domains.iter().any(|d| {
        let d_norm = d.to_ascii_lowercase();
        let d_norm = d_norm.strip_prefix("www.").unwrap_or(&d_norm);
        d_norm == stripped || d_norm == normalized
    }) {
        return None;
    }
    Some(normalized)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UtmParams {
    pub source: Option<String>,
    pub medium: Option<String>,
    pub campaign: Option<String>,
}

/// Normalize a request URI into `(clean_path, UtmParams)`.
pub fn normalize_path_and_utm(raw_uri: &str) -> (String, UtmParams) {
    let (path_part, query_part) = match raw_uri.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (raw_uri, None),
    };

    let mut path = if path_part.is_empty() {
        "/".to_string()
    } else if path_part.starts_with('/') {
        path_part.to_string()
    } else {
        format!("/{path_part}")
    };

    while path.len() > 1 && path.ends_with('/') {
        path.pop();
    }

    let mut utm = UtmParams::default();
    if let Some(q) = query_part {
        for pair in q.split('&') {
            let Some((k, v)) = pair.split_once('=') else {
                continue;
            };
            let v = v.trim();
            if v.is_empty() {
                continue;
            }
            let clean: String = v.chars().take(64).collect();
            if k.eq_ignore_ascii_case("utm_source") {
                utm.source = Some(clean);
            } else if k.eq_ignore_ascii_case("utm_medium") {
                utm.medium = Some(clean);
            } else if k.eq_ignore_ascii_case("utm_campaign") {
                utm.campaign = Some(clean);
            }
        }
    }

    (path, utm)
}

/// Normalize a request URI into `(clean_path, utm_source)`.
pub fn normalize_path(raw_uri: &str) -> (String, Option<String>) {
    let (path, utm) = normalize_path_and_utm(raw_uri);
    (path, utm.source)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_ai_crawlers() {
        let c = classify_request(
            "Mozilla/5.0 AppleWebKit/537.36 (KHTML, like Gecko; compatible; ClaudeBot/1.0; +claudebot@anthropic.com)",
            None,
            None,
        );
        assert_eq!(c.traffic_kind, TrafficKind::AiCrawler);
        assert_eq!(c.bot_name.as_deref(), Some("ClaudeBot"));
    }

    #[test]
    fn classifies_human_with_ai_referral() {
        let c = classify_request(
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 Chrome/130.0.0.0 Safari/537.36",
            Some("chatgpt.com"),
            None,
        );
        assert_eq!(c.traffic_kind, TrafficKind::Human);
        assert_eq!(c.ai_referral.as_deref(), Some("ChatGPT"));
    }

    #[test]
    fn strips_self_referrals() {
        let own = vec!["www.example.com".to_string()];
        assert_eq!(
            extract_referrer_host("https://example.com/blog", &own),
            None
        );
        assert_eq!(
            extract_referrer_host("https://www.perplexity.ai/search?q=rust", &own).as_deref(),
            Some("perplexity.ai")
        );
    }

    #[test]
    fn normalizes_paths_and_extracts_utm_source() {
        let (path, utm) = normalize_path("/docs/intro/?utm_source=chatgpt.com&ref=1");
        assert_eq!(path, "/docs/intro");
        assert_eq!(utm.as_deref(), Some("chatgpt.com"));
    }

    #[test]
    fn classifies_monitors_and_non_browser_clients_as_bots() {
        let gatus = classify_request("Gatus/1.0", None, None);
        assert_eq!(gatus.traffic_kind, TrafficKind::Bot);
        assert_eq!(gatus.bot_name.as_deref(), Some("Gatus"));

        let custom = classify_request("MyInternalCheck/2.3", None, None);
        assert_eq!(custom.traffic_kind, TrafficKind::Bot);
        assert_eq!(custom.bot_name.as_deref(), Some("MyInternalCheck/2.3"));
    }

    #[test]
    fn parses_browser_os_and_device() {
        let mac = parse_client(
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        );
        assert_eq!(mac.browser.as_deref(), Some("Chrome"));
        assert_eq!(mac.os.as_deref(), Some("macOS"));
        assert_eq!(mac.device.as_deref(), Some("desktop"));

        let ios = parse_client(
            "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1",
        );
        assert_eq!(ios.browser.as_deref(), Some("Safari"));
        assert_eq!(ios.os.as_deref(), Some("iOS"));
        assert_eq!(ios.device.as_deref(), Some("mobile"));

        let edge = parse_client(
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0",
        );
        assert_eq!(edge.browser.as_deref(), Some("Edge"));
        assert_eq!(edge.os.as_deref(), Some("Windows"));
        assert_eq!(edge.device.as_deref(), Some("desktop"));
    }
}
