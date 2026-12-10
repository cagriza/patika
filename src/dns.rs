//! Şifreli DNS (DoH) çözücü. Operatör DNS'i hiç kullanılmaz.
//!
//! Çözücülere IP adresiyle bağlanılır: TLS el sıkışmasında site adı (SNI) gönderilmez,
//! böylece DoH bağlantısının kendisi engele takılmaz. Sertifikalar bu IP'ler için geçerlidir.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// (çözücü IP'si, JSON uç noktası)
const RESOLVERS: &[(&str, &str)] = &[
    ("1.1.1.1", "/dns-query"),
    ("8.8.8.8", "/resolve"),
    ("1.0.0.1", "/dns-query"),
    ("8.8.4.4", "/resolve"),
];

pub struct Resolver {
    http: reqwest::Client,
    cache: Mutex<HashMap<String, (Vec<Ipv4Addr>, Instant)>>,
}

/// Yalnızca geçerli alan adlarına izin verilir (sorgu dizesine başka şey sızmasın).
pub fn valid_hostname(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && h.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

/// DoH JSON yanıtından A kayıtlarını ve en küçük TTL'yi çıkarır.
pub fn parse_answer(v: &serde_json::Value) -> Option<(Vec<Ipv4Addr>, u64)> {
    if v.get("Status").and_then(|s| s.as_i64()) != Some(0) {
        return None;
    }
    let mut ips = Vec::new();
    let mut ttl = u64::MAX;
    for a in v.get("Answer")?.as_array()? {
        if a.get("type").and_then(|t| t.as_i64()) != Some(1) {
            continue; // CNAME vb.
        }
        if let Some(ip) = a.get("data").and_then(|d| d.as_str()).and_then(|s| s.parse().ok()) {
            ips.push(ip);
            ttl = ttl.min(a.get("TTL").and_then(|t| t.as_u64()).unwrap_or(300));
        }
    }
    if ips.is_empty() {
        None
    } else {
        Some((ips, ttl.clamp(60, 3600)))
    }
}

impl Resolver {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .use_rustls_tls()
            .no_proxy() // DoH asla bir vekile (ya da kendimize) gitmesin
            .connect_timeout(Duration::from_secs(4))
            .timeout(Duration::from_secs(6))
            .build()
            .expect("HTTP istemcisi kurulamadı");
        Self { http, cache: Mutex::new(HashMap::new()) }
    }

    pub async fn resolve(&self, host: &str) -> Option<Vec<Ipv4Addr>> {
        if let Ok(ip) = host.parse::<Ipv4Addr>() {
            return Some(vec![ip]);
        }
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        if !valid_hostname(&host) {
            return None;
        }
        if let Some((ips, exp)) = self.cache.lock().unwrap().get(&host) {
            if *exp > Instant::now() {
                return Some(ips.clone());
            }
        }
        for (ip, path) in RESOLVERS {
            let Ok(mut url) = reqwest::Url::parse(&format!("https://{ip}{path}")) else { continue };
            url.query_pairs_mut().append_pair("name", &host).append_pair("type", "A");
            let Ok(resp) = self.http.get(url).header("accept", "application/dns-json").send().await else {
                continue;
            };
            let Ok(v) = resp.json::<serde_json::Value>().await else { continue };
            if let Some((ips, ttl)) = parse_answer(&v) {
                self.cache
                    .lock()
                    .unwrap()
                    .insert(host, (ips.clone(), Instant::now() + Duration::from_secs(ttl)));
                return Some(ips);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ad_denetimi() {
        assert!(valid_hostname("gateway.discord.gg"));
        assert!(valid_hostname("a-b_c.example"));
        assert!(!valid_hostname(""));
        assert!(!valid_hostname("a..b"));
        assert!(!valid_hostname("discord.com&type=AAAA"));
        assert!(!valid_hostname("discord.com/x"));
        assert!(!valid_hostname(&"a".repeat(64)));
    }

    #[test]
    fn yanit_ayristirma() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"Status":0,"Answer":[
                {"name":"x","type":5,"TTL":30,"data":"y."},
                {"name":"y","type":1,"TTL":20,"data":"162.159.136.232"},
                {"name":"y","type":1,"TTL":200,"data":"162.159.137.232"}]}"#,
        )
        .unwrap();
        let (ips, ttl) = parse_answer(&v).unwrap();
        assert_eq!(ips.len(), 2);
        assert_eq!(ttl, 60); // alt sınır
        let bad: serde_json::Value = serde_json::from_str(r#"{"Status":3}"#).unwrap();
        assert!(parse_answer(&bad).is_none());
    }
}
