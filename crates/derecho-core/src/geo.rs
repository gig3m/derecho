use maxminddb::geoip2;
use std::net::IpAddr;
use std::path::Path;
use std::sync::{Arc, RwLock};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum GeoError {
    #[error("failed to open GeoIP database: {0}")]
    Open(#[from] maxminddb::MaxMindDBError),
}

/// Resolved geographic and network metadata for a public IP address.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GeoInfo {
    /// Uppercase 2-letter ISO country code (e.g., `"US"`).
    pub country: Option<String>,
    /// Subdivision / state / region (e.g., `"TX"` or `"Texas"`).
    pub region: Option<String>,
    /// City name in English (e.g., `"Tyler"`).
    pub city: Option<String>,
    /// Autonomous System Number when an ASN `.mmdb` is loaded.
    pub asn: Option<u32>,
    /// Known cloud/hosting provider name if `asn` belongs to a major datacenter.
    pub datacenter_provider: Option<&'static str>,
}

/// Well-known cloud / hosting / VPS datacenter ASNs that almost never originate real consumer
/// browser traffic (used to filter headless scrapers and cloud bots).
pub fn datacenter_provider_for_asn(asn: u32) -> Option<&'static str> {
    match asn {
        16509 | 14618 | 8987 => Some("AWS"),
        15169 | 396982 => Some("GoogleCloud"),
        8075 | 8068 | 8069 => Some("Azure"),
        14061 => Some("DigitalOcean"),
        24940 => Some("Hetzner"),
        16276 => Some("OVH"),
        63949 => Some("Linode"),
        20473 => Some("Vultr"),
        31898 => Some("OracleCloud"),
        132203 | 45090 => Some("TencentCloud"),
        45102 | 37963 => Some("AlibabaCloud"),
        12876 => Some("Scaleway"),
        51167 => Some("Contabo"),
        9009 => Some("M247"),
        40509 => Some("Fly.io"),
        212238 => Some("Datacamp"),
        60068 => Some("Datacamp"),
        _ => None,
    }
}

/// Offline MaxMind/DB-IP `.mmdb` resolver (supports Country/City plus optional ASN `.mmdb`).
/// Uses memory-mapped I/O so large City/ASN databases stay within a few MiB of RSS.
/// Safe to share across threads (`Reader<Mmap>` is `Send + Sync`).
pub struct GeoIpResolver {
    reader: maxminddb::Reader<maxminddb::Mmap>,
    asn_reader: Option<maxminddb::Reader<maxminddb::Mmap>>,
}

impl GeoIpResolver {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, GeoError> {
        let reader = maxminddb::Reader::open_mmap(path)?;
        Ok(Self {
            reader,
            asn_reader: None,
        })
    }

    pub fn open_with_asn(
        geo_path: impl AsRef<Path>,
        asn_path: Option<&Path>,
    ) -> Result<Self, GeoError> {
        let reader = maxminddb::Reader::open_mmap(geo_path)?;
        let asn_reader = match asn_path {
            Some(p) => match maxminddb::Reader::open_mmap(p) {
                Ok(r) => Some(r),
                Err(e) => {
                    tracing::warn!(error = %e, path = %p.display(), "failed to load optional ASN database; continuing with GeoIP only");
                    None
                }
            },
            None => None,
        };
        Ok(Self { reader, asn_reader })
    }

    /// Returns true if the optional ASN `.mmdb` database is loaded.
    pub fn has_asn(&self) -> bool {
        self.asn_reader.is_some()
    }

    /// Resolve an IP string to country, region, city, and optional ASN / datacenter classification.
    /// Returns empty `GeoInfo` for invalid, loopback, or private IPs, or if not found.
    pub fn lookup(&self, ip_str: &str) -> GeoInfo {
        let Ok(ip) = ip_str.trim().parse::<IpAddr>() else {
            return GeoInfo::default();
        };
        if is_non_public(ip) {
            return GeoInfo::default();
        }
        let mut info = GeoInfo::default();
        if let Ok(city) = self.reader.lookup::<geoip2::City<'_>>(ip) {
            info.country = city
                .country
                .and_then(|c| c.iso_code)
                .map(|code| code.to_ascii_uppercase());
            info.region = city
                .subdivisions
                .and_then(|subs| subs.into_iter().next())
                .and_then(|sub| {
                    sub.iso_code.map(str::to_string).or_else(|| {
                        sub.names
                            .and_then(|n| n.get("en").map(|s| (*s).to_string()))
                    })
                });
            info.city = city
                .city
                .and_then(|c| c.names)
                .and_then(|n| n.get("en").map(|s| (*s).to_string()));
        }
        if let Some(ref asn_reader) = self.asn_reader
            && let Ok(asn_rec) = asn_reader.lookup::<geoip2::Asn<'_>>(ip)
            && let Some(num) = asn_rec.autonomous_system_number
        {
            info.asn = Some(num);
            info.datacenter_provider = datacenter_provider_for_asn(num);
        }
        info
    }

    /// Resolve an IP string to an uppercase 2-letter ISO country code (e.g., `"US"`).
    pub fn lookup_country(&self, ip_str: &str) -> Option<String> {
        self.lookup(ip_str).country
    }
}

type GeoIpSlot = (Option<Arc<GeoIpResolver>>, Option<String>);

/// Hot-swappable holder for `GeoIpResolver` + optional DB-IP version tag (e.g., `"2026-12"`).
/// Allows background GeoIP/ASN refreshes to atomically swap the mmap reader with zero downtime.
#[derive(Clone, Default)]
pub struct GeoIpHolder {
    inner: Arc<RwLock<GeoIpSlot>>,
}

impl GeoIpHolder {
    pub fn new(resolver: Option<GeoIpResolver>, version_tag: Option<String>) -> Self {
        Self {
            inner: Arc::new(RwLock::new((resolver.map(Arc::new), version_tag))),
        }
    }

    pub fn empty() -> Self {
        Self::default()
    }

    pub fn load(&self) -> Option<Arc<GeoIpResolver>> {
        self.inner.read().ok().and_then(|g| g.0.clone())
    }

    pub fn swap(&self, resolver: GeoIpResolver, version_tag: Option<String>) {
        if let Ok(mut g) = self.inner.write() {
            *g = (Some(Arc::new(resolver)), version_tag);
        }
    }

    pub fn status(&self) -> (bool, bool, Option<String>) {
        match self.inner.read() {
            Ok(g) => match g.0.as_deref() {
                Some(r) => (true, r.has_asn(), g.1.clone()),
                None => (false, false, g.1.clone()),
            },
            Err(_) => (false, false, None),
        }
    }
}

fn is_non_public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let [a, b, _, _] = v4.octets();
            let is_cgnat = a == 100 && (64..=127).contains(&b);
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || is_cgnat
        }
        IpAddr::V6(v6) => {
            let is_link_local = (v6.segments()[0] & 0xffc0) == 0xfe80;
            v6.is_loopback() || v6.is_unspecified() || v6.is_unique_local() || is_link_local
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_and_loopback_ips_are_filtered() {
        assert!(is_non_public("127.0.0.1".parse().unwrap()));
        assert!(is_non_public("10.0.0.5".parse().unwrap()));
        assert!(is_non_public("192.168.1.1".parse().unwrap()));
        assert!(is_non_public("::1".parse().unwrap()));
        assert!(!is_non_public("8.8.8.8".parse().unwrap()));
        assert!(!is_non_public("203.0.113.5".parse().unwrap()));
    }
}
