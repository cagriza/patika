//! Tünel politikası: yalnızca Discord.
//!
//! Tünel bir genel amaçlı vekil değildir. Yalnızca aşağıdaki alan adlarına (ve alt
//! alanlarına) bağlantı açar. IP adresiyle doğrudan bağlantı, yerel ağ ve kendi makinemiz
//! her zaman reddedilir. Discord istemcisinin görmesi gereken her şey bu listededir;
//! dış içerik (YouTube, Tenor, GIF önizlemeleri) Discord'un kendi görsel vekilinden
//! (images-ext-*.discordapp.net) gelir.

use std::net::IpAddr;

/// Discord'un kendi alan adları.
const DISCORD: &[&str] = &[
    "discord.com",
    "discord.gg",
    "discord.co",
    "discordapp.com",
    "discordapp.net",
    "discord.media",
    "discordcdn.com",
    "discord.dev",
    "discord.new",
    "discord.gift",
    "discordstatus.com",
    "discordsays.com",
    "discord-activities.com",
    "dis.gd",
];

/// Discord girişinin çalışması için gereken üçüncü taraflar (giriş doğrulaması).
const LOGIN_HELPERS: &[&str] = &["hcaptcha.com", "hcaptcha.net", "challenges.cloudflare.com"];

fn matches(host: &str, list: &[&str]) -> bool {
    list.iter().any(|s| host == *s || host.strip_suffix(s).is_some_and(|p| p.ends_with('.')))
}

fn norm(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// Discord'un kendi adı mı? (Bağlantı denetimi ve saydam mod için.)
pub fn is_discord(host: &str) -> bool {
    matches(&norm(host), DISCORD)
}

/// Tünelin açılmasına izin verilen ad mı?
pub fn allowed_host(host: &str, extra: &[String]) -> bool {
    let h = norm(host);
    if h.parse::<IpAddr>().is_ok() {
        return false;
    }
    let extra: Vec<&str> = extra.iter().map(String::as_str).collect();
    matches(&h, DISCORD) || matches(&h, LOGIN_HELPERS) || matches(&h, &extra)
}

/// DoH'dan gelen adres bağlanmaya uygun mu? (Kendi makinemiz ve yerel ağ değil.)
/// Zehirlenmiş/yanıltıcı bir yanıtın tüneli iç ağa yöneltmesini engeller.
pub fn allowed_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let o = v.octets();
            !(v.is_loopback()
                || v.is_unspecified()
                || v.is_private()
                || v.is_link_local()
                || v.is_multicast()
                || v.is_broadcast()
                || (o[0] == 100 && (o[1] & 0xc0) == 64) // CGNAT
                || o[0] == 0
                || o[0] >= 240)
        }
        IpAddr::V6(v) => {
            let s = v.segments()[0];
            !(v.is_loopback()
                || v.is_unspecified()
                || v.is_multicast()
                || (s & 0xfe00) == 0xfc00
                || (s & 0xffc0) == 0xfe80)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discord_adlari_gecer() {
        for h in ["discord.com", "Gateway.Discord.gg.", "media.discordapp.net", "cdn.discordapp.com",
                  "newassets.hcaptcha.com", "updates.discord.com"] {
            assert!(allowed_host(h, &[]), "{h}");
        }
    }

    #[test]
    fn digerleri_reddedilir() {
        for h in ["example.com", "notdiscord.com", "discord.com.evil.example", "xdiscord.gg",
                  "162.159.136.232", "::1", "localhost", "hcaptcha.com.evil.example"] {
            assert!(!allowed_host(h, &[]), "{h}");
        }
    }

    #[test]
    fn ek_alanlar() {
        let extra = vec!["spotify.com".to_string()];
        assert!(allowed_host("api.spotify.com", &extra));
        assert!(!allowed_host("api.spotify.com", &[]));
    }

    #[test]
    fn adres_denetimi() {
        for bad in ["127.0.0.1", "0.0.0.0", "10.1.2.3", "192.168.1.1", "172.16.0.1", "169.254.1.1",
                    "100.64.0.1", "255.255.255.255", "::1", "fe80::1", "fd00::1"] {
            assert!(!allowed_ip(bad.parse().unwrap()), "{bad}");
        }
        for good in ["162.159.136.232", "1.1.1.1", "2606:4700::6810:1"] {
            assert!(allowed_ip(good.parse().unwrap()), "{good}");
        }
    }
}
