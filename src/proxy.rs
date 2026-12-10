//! Yerel vekil hizmeti (yalnızca 127.0.0.1).
//!
//! - SOCKS5 (Discord'un Chromium'u) ve HTTP CONNECT (güncelleyici, HTTPS_PROXY) aynı portta.
//! - Alan adları DoH ile çözülür; TLS ClientHello parçalanarak gönderilir.
//! - İsteğe bağlı "saydam" dinleyici (127.0.0.1:443): hosts dosyasıyla buraya yönlendirilen
//!   Discord adreslerini SNI'den tanıyıp iletir. Yalnızca Discord adlarını kabul eder.
//! - `GET /durum` yalnızca yerel CLI için küçük bir JSON durum özeti döner.

use std::collections::VecDeque;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::time::timeout;

use crate::dns::Resolver;
use crate::tls;

pub const DEFAULT_PORT: u16 = 17654;
const MAX_CONN: usize = 512;
const FRAG_DELAY: Duration = Duration::from_millis(3);

const DISCORD_SUFFIXES: &[&str] = &[
    "discord.com",
    "discord.gg",
    "discordapp.com",
    "discordapp.net",
    "discord.media",
    "discordcdn.com",
    "discord.dev",
    "discord.new",
    "discord.gift",
    "discordstatus.com",
    "dis.gd",
];

pub fn is_discord(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    DISCORD_SUFFIXES.iter().any(|s| h == *s || h.ends_with(&format!(".{s}")))
}

/// Vekilin bağlanmayı reddettiği hedefler: kendi makinemiz ve yerel ağ.
/// (Döngüye girmeyi ve vekilin yerel ağa açılan bir kapı olmasını önler.)
pub fn allowed_target(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            !(v.is_loopback()
                || v.is_unspecified()
                || v.is_private()
                || v.is_link_local()
                || v.is_multicast()
                || v.is_broadcast()
                || v.octets()[0] == 100 && (v.octets()[1] & 0xc0) == 64) // CGNAT
        }
        IpAddr::V6(v) => {
            let s = v.segments()[0];
            !(v.is_loopback()
                || v.is_unspecified()
                || v.is_multicast()
                || (s & 0xfe00) == 0xfc00 // ULA
                || (s & 0xffc0) == 0xfe80) // link-local
        }
    }
}

pub struct Config {
    pub port: u16,
    pub transparent: bool,
    pub verbose: bool,
}

struct Stats {
    connections: u64,
    failures: u64,
    recent: VecDeque<(String, Instant)>,
}

struct Ctx {
    resolver: Resolver,
    stats: Mutex<Stats>,
    started: Instant,
    verbose: bool,
    port: u16,
    transparent_on: Mutex<bool>,
}

impl Ctx {
    fn log(&self, msg: impl AsRef<str>) {
        eprintln!("[{:>7.1}s] {}", self.started.elapsed().as_secs_f32(), msg.as_ref());
    }
    fn ok(&self, host: &str, port: u16, via: &str) {
        let mut s = self.stats.lock().unwrap();
        s.connections += 1;
        if is_discord(host) {
            s.recent.push_back((host.to_string(), Instant::now()));
            if s.recent.len() > 30 {
                s.recent.pop_front();
            }
        }
        drop(s);
        if self.verbose {
            self.log(format!("{via} -> {host}:{port}"));
        }
    }
    fn fail(&self, host: &str, why: &str) {
        self.stats.lock().unwrap().failures += 1;
        if self.verbose {
            self.log(format!("HATA {host}: {why}"));
        }
    }
    fn status_json(&self) -> String {
        let s = self.stats.lock().unwrap();
        let recent: Vec<_> = s
            .recent
            .iter()
            .rev()
            .map(|(h, t)| serde_json::json!({"ad": h, "sn_once": t.elapsed().as_secs()}))
            .collect();
        serde_json::json!({
            "uygulama": "patika",
            "surum": env!("CARGO_PKG_VERSION"),
            "pid": std::process::id(),
            "calisma_sn": self.started.elapsed().as_secs(),
            "baglanti": s.connections,
            "hata": s.failures,
            "saydam": *self.transparent_on.lock().unwrap(),
            "discord_son": recent,
        })
        .to_string()
    }
}

pub async fn run(cfg: Config) -> io::Result<()> {
    let ctx = Arc::new(Ctx {
        resolver: Resolver::new(),
        stats: Mutex::new(Stats { connections: 0, failures: 0, recent: VecDeque::new() }),
        started: Instant::now(),
        verbose: cfg.verbose,
        port: cfg.port,
        transparent_on: Mutex::new(false),
    });
    let limit = Arc::new(Semaphore::new(MAX_CONN));

    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], cfg.port))).await?;
    ctx.log(format!("patika hazır: 127.0.0.1:{}", cfg.port));

    if cfg.transparent {
        match TcpListener::bind("127.0.0.1:443").await {
            Ok(t) => {
                *ctx.transparent_on.lock().unwrap() = true;
                ctx.log("saydam dinleyici hazır: 127.0.0.1:443");
                let (c, l) = (ctx.clone(), limit.clone());
                tokio::spawn(accept_loop(t, c, l, true));
            }
            Err(e) => ctx.log(format!("127.0.0.1:443 açılamadı, saydam mod kapalı: {e}")),
        }
    }
    accept_loop(listener, ctx, limit, false).await;
    Ok(())
}

async fn accept_loop(l: TcpListener, ctx: Arc<Ctx>, limit: Arc<Semaphore>, transparent: bool) {
    loop {
        let (sock, _) = match l.accept().await {
            Ok(v) => v,
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let Ok(permit) = limit.clone().acquire_owned().await else { return };
        let ctx = ctx.clone();
        tokio::spawn(async move {
            let _permit = permit;
            sock.set_nodelay(true).ok();
            let _ = if transparent {
                handle_transparent(sock, &ctx).await
            } else {
                handle(sock, &ctx).await
            };
        });
    }
}

async fn handle(c: TcpStream, ctx: &Ctx) -> io::Result<()> {
    let mut first = [0u8; 1];
    match timeout(Duration::from_secs(10), c.peek(&mut first)).await {
        Ok(Ok(n)) if n > 0 => {}
        _ => return Ok(()),
    }
    if first[0] == 0x05 {
        socks5(c, ctx).await
    } else {
        http(c, ctx).await
    }
}

// ---------------------------------------------------------------- SOCKS5

async fn socks_reply(c: &mut TcpStream, code: u8) -> io::Result<()> {
    c.write_all(&[0x05, code, 0x00, 0x01, 0, 0, 0, 0, 0, 0]).await
}

async fn socks5(mut c: TcpStream, ctx: &Ctx) -> io::Result<()> {
    let mut hdr = [0u8; 2];
    c.read_exact(&mut hdr).await?;
    let mut methods = vec![0u8; hdr[1] as usize];
    c.read_exact(&mut methods).await?;
    if !methods.contains(&0x00) {
        c.write_all(&[0x05, 0xff]).await?;
        return Ok(());
    }
    c.write_all(&[0x05, 0x00]).await?;

    let mut req = [0u8; 4];
    c.read_exact(&mut req).await?;
    if req[0] != 0x05 || req[1] != 0x01 {
        return socks_reply(&mut c, 0x07).await; // yalnızca CONNECT
    }
    let host = match req[3] {
        0x01 => {
            let mut a = [0u8; 4];
            c.read_exact(&mut a).await?;
            IpAddr::from(a).to_string()
        }
        0x04 => {
            let mut a = [0u8; 16];
            c.read_exact(&mut a).await?;
            IpAddr::from(a).to_string()
        }
        0x03 => {
            let mut l = [0u8; 1];
            c.read_exact(&mut l).await?;
            let mut d = vec![0u8; l[0] as usize];
            c.read_exact(&mut d).await?;
            String::from_utf8_lossy(&d).into_owned()
        }
        _ => return socks_reply(&mut c, 0x08).await,
    };
    let mut pb = [0u8; 2];
    c.read_exact(&mut pb).await?;
    let port = u16::from_be_bytes(pb);

    match connect(ctx, &host, port).await {
        Ok(s) => {
            ctx.ok(&host, port, "socks");
            socks_reply(&mut c, 0x00).await?;
            pipe(c, s, port).await
        }
        Err(code) => {
            ctx.fail(&host, "bağlanılamadı");
            socks_reply(&mut c, code).await
        }
    }
}

// ---------------------------------------------------------------- HTTP

/// "host:port" ya da "[v6]:port" ayrıştırır.
pub fn split_host_port(t: &str) -> Option<(String, u16)> {
    if let Some(rest) = t.strip_prefix('[') {
        let (h, p) = rest.split_once("]:")?;
        return Some((h.to_string(), p.parse().ok()?));
    }
    let (h, p) = t.rsplit_once(':')?;
    if h.is_empty() || h.contains(':') {
        return None;
    }
    Some((h.to_string(), p.parse().ok()?))
}

async fn http(mut c: TcpStream, ctx: &Ctx) -> io::Result<()> {
    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 1024];
    let read = async {
        loop {
            let n = c.read(&mut tmp).await?;
            if n == 0 {
                return Ok::<bool, io::Error>(false);
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                return Ok(true);
            }
            if buf.len() > 8192 {
                return Ok(false);
            }
        }
    };
    if !matches!(timeout(Duration::from_secs(10), read).await, Ok(Ok(true))) {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    let mut lines = text.split("\r\n");
    let mut first = lines.next().unwrap_or("").split_whitespace();
    let (method, target) = (first.next().unwrap_or(""), first.next().unwrap_or(""));

    if method.eq_ignore_ascii_case("CONNECT") {
        let Some((host, port)) = split_host_port(target) else {
            c.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await?;
            return Ok(());
        };
        return match connect(ctx, &host, port).await {
            Ok(s) => {
                ctx.ok(&host, port, "http");
                c.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await?;
                pipe(c, s, port).await
            }
            Err(_) => {
                ctx.fail(&host, "bağlanılamadı");
                c.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await
            }
        };
    }

    // Durum uç noktası: yalnızca yerel CLI. Tarayıcıdaki bir sayfa (Origin başlığı)
    // veya farklı bir Host (DNS rebinding) ile okunamaz.
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    let host_ok = headers.iter().any(|(k, v)| {
        k == "host" && (v == &format!("127.0.0.1:{}", ctx.port) || v == &format!("localhost:{}", ctx.port))
    });
    let has_origin = headers.iter().any(|(k, _)| k == "origin" || k == "sec-fetch-site");
    if method == "GET" && target == "/durum" && host_ok && !has_origin {
        let body = ctx.status_json();
        let resp = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        c.write_all(resp.as_bytes()).await?;
    } else {
        c.write_all(b"HTTP/1.1 405 Method Not Allowed\r\nconnection: close\r\n\r\n").await?;
    }
    Ok(())
}

// ---------------------------------------------------------------- saydam

async fn handle_transparent(mut c: TcpStream, ctx: &Ctx) -> io::Result<()> {
    let first = match timeout(Duration::from_secs(10), read_first_record(&mut c)).await {
        Ok(Ok(f)) if !f.is_empty() => f,
        _ => return Ok(()),
    };
    let Some(sni) = tls::parse_sni(&first) else { return Ok(()) };
    if !is_discord(&sni.host) {
        ctx.fail(&sni.host, "saydam modda Discord dışı ad reddedildi");
        return Ok(());
    }
    let s = match connect(ctx, &sni.host, 443).await {
        Ok(s) => s,
        Err(_) => {
            ctx.fail(&sni.host, "bağlanılamadı");
            return Ok(());
        }
    };
    ctx.ok(&sni.host, 443, "saydam");
    relay_with_first(c, s, first).await
}

// ---------------------------------------------------------------- ortak

/// Hedefe bağlanır. Hata durumunda SOCKS5 yanıt kodu döner.
async fn connect(ctx: &Ctx, host: &str, port: u16) -> Result<TcpStream, u8> {
    if port == 0 {
        return Err(0x02);
    }
    let ips: Vec<IpAddr> = match host.parse::<IpAddr>() {
        Ok(ip) => vec![ip],
        Err(_) => match ctx.resolver.resolve(host).await {
            Some(v) => v.into_iter().map(IpAddr::V4).collect(),
            None => return Err(0x04),
        },
    };
    let mut any_allowed = false;
    for ip in ips {
        if !allowed_target(ip) {
            continue;
        }
        any_allowed = true;
        if let Ok(Ok(s)) = timeout(Duration::from_secs(5), TcpStream::connect((ip, port))).await {
            s.set_nodelay(true).ok();
            return Ok(s);
        }
    }
    Err(if any_allowed { 0x05 } else { 0x02 })
}

/// İlk TLS kaydını tamamı gelene kadar okur (en çok 64 KB). TLS değilse ilk okunanı döner.
async fn read_first_record(r: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut buf = vec![0u8; 16 * 1024];
    let n = r.read(&mut buf).await?;
    buf.truncate(n);
    if let Some(need) = tls::record_len(&buf) {
        let mut tmp = [0u8; 4096];
        while buf.len() < need && buf.len() < 64 * 1024 {
            let k = r.read(&mut tmp).await?;
            if k == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..k]);
        }
    }
    Ok(buf)
}

async fn pipe(mut c: TcpStream, s: TcpStream, port: u16) -> io::Result<()> {
    // Sunucunun önce konuştuğu protokollerde istemci susar; kısa bekleyip doğrudan aktar.
    match timeout(Duration::from_secs(3), read_first_record(&mut c)).await {
        Ok(Ok(first)) if !first.is_empty() && port != 0 => relay_with_first(c, s, first).await,
        Ok(Ok(_)) | Ok(Err(_)) => Ok(()),
        Err(_) => relay(c, s).await,
    }
}

async fn relay_with_first(mut c: TcpStream, mut s: TcpStream, first: Vec<u8>) -> io::Result<()> {
    match tls::split_records(&first) {
        Some(parts) => {
            for (i, p) in parts.iter().enumerate() {
                if i > 0 {
                    tokio::time::sleep(FRAG_DELAY).await;
                }
                s.write_all(p).await?;
                s.flush().await?;
            }
        }
        None => s.write_all(&first).await?,
    }
    let _ = tokio::io::copy_bidirectional(&mut c, &mut s).await;
    Ok(())
}

async fn relay(mut c: TcpStream, mut s: TcpStream) -> io::Result<()> {
    let _ = tokio::io::copy_bidirectional(&mut c, &mut s).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discord_adlari() {
        assert!(is_discord("discord.com"));
        assert!(is_discord("Gateway.Discord.gg."));
        assert!(is_discord("media.discordapp.net"));
        assert!(!is_discord("notdiscord.com"));
        assert!(!is_discord("discord.com.evil.example"));
    }

    #[test]
    fn hedef_denetimi() {
        for bad in ["127.0.0.1", "0.0.0.0", "10.1.2.3", "192.168.1.1", "169.254.1.1", "100.64.0.1", "::1", "fe80::1", "fd00::1"] {
            assert!(!allowed_target(bad.parse().unwrap()), "{bad}");
        }
        for good in ["162.159.136.232", "1.1.1.1", "2606:4700::6810:1"] {
            assert!(allowed_target(good.parse().unwrap()), "{good}");
        }
    }

    #[test]
    fn host_port() {
        assert_eq!(split_host_port("discord.com:443"), Some(("discord.com".into(), 443)));
        assert_eq!(split_host_port("[2606:4700::1]:443"), Some(("2606:4700::1".into(), 443)));
        assert_eq!(split_host_port("discord.com"), None);
        assert_eq!(split_host_port("a:b:443"), None);
    }
}
