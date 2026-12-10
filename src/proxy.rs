//! Yerel tünel hizmeti (yalnızca 127.0.0.1).
//!
//! - SOCKS5 (Discord'un Chromium'u) ve HTTP CONNECT (güncelleyici, HTTPS_PROXY) aynı portta.
//! - Yalnızca politika listesindeki adlara bağlanır (bkz. policy.rs); gerisi reddedilir.
//! - Adlar DoH ile çözülür; ClientHello bir aşma yöntemiyle parçalanır. Sunucu yanıt
//!   vermeden bağlantı kesilirse aynı bağlantı sıradaki yöntemle yeniden denenir.
//! - TLS'nin içi hiç açılmaz: şifreleme uçtan uca Discord ile istemci arasındadır.
//! - İsteğe bağlı saydam dinleyici (127.0.0.1:443, Windows güncelleyicisi için).
//! - `GET /durum`: yalnızca yerel CLI/simge için durum özeti.

use std::collections::VecDeque;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::time::timeout;

use crate::desync::Method;
use crate::dns::Resolver;
use crate::{config, policy, tls};

pub const DEFAULT_PORT: u16 = 17654;
const MAX_CONN: usize = 512;
const FRAG_DELAY: Duration = Duration::from_millis(3);
/// Parçalı ClientHello'dan sonra sunucunun ilk yanıtı için beklenen süre.
const HANDSHAKE_WAIT: Duration = Duration::from_secs(6);

pub struct Config {
    pub port: u16,
    pub transparent: bool,
    pub verbose: bool,
    pub method: Method,
    /// true ise yalnızca `method` denenir ve ayar dosyasına yazılmaz (ölçüm için).
    pub fixed: bool,
    pub extra_hosts: Vec<String>,
}

#[derive(Default)]
struct Stats {
    connections: u64,
    failures: u64,
    rejected: u64,
    switches: u64,
    recent: VecDeque<(String, Instant)>,
    rejected_recent: VecDeque<String>,
}

struct Ctx {
    resolver: Resolver,
    stats: Mutex<Stats>,
    started: Instant,
    verbose: bool,
    port: u16,
    transparent_on: Mutex<bool>,
    method: AtomicUsize,
    saved_method: AtomicUsize,
    fixed: bool,
    extra_hosts: Vec<String>,
}

fn push_bounded<T>(q: &mut VecDeque<T>, v: T, max: usize) {
    q.push_back(v);
    while q.len() > max {
        q.pop_front();
    }
}

impl Ctx {
    fn log(&self, msg: impl AsRef<str>) {
        eprintln!("[{:>7.1}s] {}", self.started.elapsed().as_secs_f32(), msg.as_ref());
    }
    fn method(&self) -> Method {
        Method::ALL[self.method.load(Ordering::Relaxed) % Method::ALL.len()]
    }
    /// `m` ile bağlantı kesildi: hâlâ geçerli yöntem `m` ise sıradakine geç. (Aynı anda
    /// kesilen birçok bağlantı yöntemi birden fazla atlatmasın diye karşılaştırmalı değişim.)
    fn method_failed(&self, m: Method) {
        if self.fixed {
            return;
        }
        let next = m.order_from().nth(1).unwrap_or(m);
        if self
            .method
            .compare_exchange(m.index(), next.index(), Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            self.stats.lock().unwrap().switches += 1;
            self.log(format!("{} yöntemi kesildi, {} yöntemine geçildi", m.name(), next.name()));
        }
    }
    /// `m` ile el sıkışma geçti: kalıcı ayara yaz (değiştiyse).
    fn confirm_method(&self, m: Method) {
        if !self.fixed && self.saved_method.swap(m.index(), Ordering::Relaxed) != m.index() {
            config::save_method(m);
        }
    }
    fn ok(&self, host: &str, port: u16, via: &str) {
        let mut s = self.stats.lock().unwrap();
        s.connections += 1;
        if policy::is_discord(host) {
            push_bounded(&mut s.recent, (host.to_string(), Instant::now()), 30);
        }
        drop(s);
        if self.verbose {
            self.log(format!("{via} -> {host}:{port}"));
        }
    }
    fn reject(&self, host: &str) {
        let mut s = self.stats.lock().unwrap();
        s.rejected += 1;
        // Ad kısaltılır ve listede tekrarlanmaz; yalnızca tanı için.
        let h: String = host.chars().take(80).collect();
        if !s.rejected_recent.contains(&h) {
            push_bounded(&mut s.rejected_recent, h, 10);
        }
        drop(s);
        if self.verbose {
            self.log(format!("REDDEDİLDİ (Discord değil): {host}"));
        }
    }
    fn fail(&self, host: &str, why: &str) {
        self.stats.lock().unwrap().failures += 1;
        if self.fixed {
            return;
        }
        let who = if self.verbose { format!(" ({host})") } else { String::new() };
        self.log(format!("bağlantı kurulamadı: {why}{who}"));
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
            "reddedilen": s.rejected,
            "yontem_degisimi": s.switches,
            "yontem": self.method().name(),
            "saydam": *self.transparent_on.lock().unwrap(),
            "discord_son": recent,
            "reddedilen_son": s.rejected_recent,
        })
        .to_string()
    }
}

pub async fn run(cfg: Config) -> io::Result<()> {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], cfg.port))).await?;
    serve(listener, cfg).await
}

pub async fn serve(listener: TcpListener, cfg: Config) -> io::Result<()> {
    let port = listener.local_addr()?.port();
    let ctx = Arc::new(Ctx {
        resolver: Resolver::new(),
        stats: Mutex::new(Stats::default()),
        started: Instant::now(),
        verbose: cfg.verbose,
        port,
        transparent_on: Mutex::new(false),
        method: AtomicUsize::new(cfg.method.index()),
        saved_method: AtomicUsize::new(cfg.method.index()),
        fixed: cfg.fixed,
        extra_hosts: cfg.extra_hosts,
    });
    let limit = Arc::new(Semaphore::new(MAX_CONN));
    if !cfg.fixed {
        ctx.log(format!("patika hazır: 127.0.0.1:{port} (yöntem: {})", ctx.method().name()));
    }
    if cfg.transparent {
        match TcpListener::bind("127.0.0.1:443").await {
            Ok(t) => {
                *ctx.transparent_on.lock().unwrap() = true;
                ctx.log("saydam dinleyici hazır: 127.0.0.1:443");
                tokio::spawn(accept_loop(t, ctx.clone(), limit.clone(), true));
            }
            Err(e) => ctx.log(format!("127.0.0.1:443 açılamadı, saydam mod kapalı: {e}")),
        }
    }
    accept_loop(listener, ctx, limit, false).await;
    Ok(())
}

async fn accept_loop(l: TcpListener, ctx: Arc<Ctx>, limit: Arc<Semaphore>, transparent: bool) {
    loop {
        let (sock, peer) = match l.accept().await {
            Ok(v) => v,
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        if !peer.ip().is_loopback() {
            continue; // savunma amaçlı; zaten yalnızca 127.0.0.1 dinleniyor
        }
        let Ok(permit) = limit.clone().acquire_owned().await else { return };
        let ctx = ctx.clone();
        tokio::spawn(async move {
            let _permit = permit;
            sock.set_nodelay(true).ok();
            let _ = if transparent { handle_transparent(sock, &ctx).await } else { handle(sock, &ctx).await };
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

/// Hedef denetimi + DoH çözme. Hata durumunda SOCKS5 yanıt kodu döner.
async fn resolve_target(ctx: &Ctx, host: &str, port: u16) -> Result<Vec<IpAddr>, u8> {
    if port == 0 || !policy::allowed_host(host, &ctx.extra_hosts) {
        ctx.reject(host);
        return Err(0x02); // kurallarca izin verilmedi
    }
    let ips: Vec<IpAddr> = ctx
        .resolver
        .resolve(host)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(IpAddr::V4)
        .filter(|ip| policy::allowed_ip(*ip))
        .collect();
    if ips.is_empty() {
        ctx.fail(host, "ad çözülemedi");
        return Err(0x04);
    }
    Ok(ips)
}

async fn dial(ips: &[IpAddr], port: u16) -> Option<TcpStream> {
    for ip in ips {
        if let Ok(Ok(s)) = timeout(Duration::from_secs(5), TcpStream::connect((*ip, port))).await {
            s.set_nodelay(true).ok();
            return Some(s);
        }
    }
    None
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
        return c.write_all(&[0x05, 0xff]).await;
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

    let ips = match resolve_target(ctx, &host, port).await {
        Ok(v) => v,
        Err(code) => return socks_reply(&mut c, code).await,
    };
    let Some(s) = dial(&ips, port).await else {
        ctx.fail(&host, "sunucuya bağlanılamadı");
        return socks_reply(&mut c, 0x05).await;
    };
    socks_reply(&mut c, 0x00).await?;
    tunnel(ctx, c, s, &ips, &host, port).await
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
            return c.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
        };
        let ips = match resolve_target(ctx, &host, port).await {
            Ok(v) => v,
            Err(0x02) => return c.write_all(b"HTTP/1.1 403 Forbidden\r\n\r\n").await,
            Err(_) => return c.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await,
        };
        let Some(s) = dial(&ips, port).await else {
            ctx.fail(&host, "sunucuya bağlanılamadı");
            return c.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
        };
        c.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await?;
        return tunnel(ctx, c, s, &ips, &host, port).await;
    }

    // Durum uç noktası: tarayıcıdaki bir sayfa (Origin / Sec-Fetch-*) veya farklı bir
    // Host (DNS rebinding) ile okunamaz.
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    let host_ok = headers.iter().any(|(k, v)| {
        k == "host" && (v == &format!("127.0.0.1:{}", ctx.port) || v == &format!("localhost:{}", ctx.port))
    });
    let from_browser = headers.iter().any(|(k, _)| k == "origin" || k.starts_with("sec-fetch-"));
    if method == "GET" && target == "/durum" && host_ok && !from_browser {
        let body = ctx.status_json();
        let resp = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        c.write_all(resp.as_bytes()).await
    } else {
        c.write_all(b"HTTP/1.1 405 Method Not Allowed\r\nconnection: close\r\n\r\n").await
    }
}

// ---------------------------------------------------------------- saydam

async fn handle_transparent(mut c: TcpStream, ctx: &Ctx) -> io::Result<()> {
    let first = match timeout(Duration::from_secs(10), read_first_record(&mut c)).await {
        Ok(Ok(f)) if !f.is_empty() => f,
        _ => return Ok(()),
    };
    let Some(sni) = tls::parse_sni(&first) else { return Ok(()) };
    // Saydam modda yalnızca Discord'un kendi adları (hosts ile yönlendirilenler).
    if !policy::is_discord(&sni.host) {
        ctx.reject(&sni.host);
        return Ok(());
    }
    let Ok(ips) = resolve_target(ctx, &sni.host, 443).await else { return Ok(()) };
    tunnel_with_first(ctx, c, None, &ips, &sni.host, 443, first).await
}

// ---------------------------------------------------------------- tünel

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

async fn tunnel(ctx: &Ctx, mut c: TcpStream, s: TcpStream, ips: &[IpAddr], host: &str, port: u16) -> io::Result<()> {
    match timeout(Duration::from_secs(3), read_first_record(&mut c)).await {
        Ok(Ok(first)) if !first.is_empty() => tunnel_with_first(ctx, c, Some(s), ips, host, port, first).await,
        Ok(_) => Ok(()),
        // İstemci susuyor (sunucu önce konuşan protokol): doğrudan aktar.
        Err(_) => relay(c, s).await,
    }
}

async fn send_segments(s: &mut TcpStream, segs: &[Vec<u8>]) -> io::Result<()> {
    for (i, p) in segs.iter().enumerate() {
        if i > 0 {
            tokio::time::sleep(FRAG_DELAY).await;
        }
        s.write_all(p).await?;
        s.flush().await?;
    }
    Ok(())
}

async fn tunnel_with_first(
    ctx: &Ctx,
    mut c: TcpStream,
    s: Option<TcpStream>,
    ips: &[IpAddr],
    host: &str,
    port: u16,
    first: Vec<u8>,
) -> io::Result<()> {
    let srv = match s {
        Some(x) => Some(x),
        None => dial(ips, port).await,
    };
    let Some(mut srv) = srv else {
        ctx.fail(host, "sunucuya bağlanılamadı");
        return Ok(());
    };
    if tls::parse_sni(&first).is_none() {
        // ClientHello değil (ör. düz HTTP): olduğu gibi ilet.
        srv.write_all(&first).await?;
        ctx.ok(host, port, "düz");
        return relay(c, srv).await;
    }

    // Aynı ClientHello'yu başka bir yöntemle yeniden göndermek işe yaramaz: DPI kestiği
    // ClientHello'yu hatırlıyor ve tekrarını da kesiyor (2026-12-10 ölçümü). Bu yüzden
    // bağlantı içinde yeniden deneme yapılmaz; yöntem değiştirilir ve istemcinin (Discord,
    // Chromium) yeni ClientHello ile yaptığı yeniden bağlanma yeni yöntemle gider.
    let m = ctx.method();
    let mut buf = vec![0u8; 16 * 1024];
    let r = match send_segments(&mut srv, &m.segments(&first)).await {
        Ok(()) => timeout(HANDSHAKE_WAIT, srv.read(&mut buf)).await,
        Err(e) => Ok(Err(e)),
    };
    match r {
        Ok(Ok(n)) if n > 0 => {
            ctx.ok(host, port, m.name());
            ctx.confirm_method(m);
            c.write_all(&buf[..n]).await?;
            relay(c, srv).await
        }
        other => {
            let why = match other {
                Ok(Ok(_)) => "sunucu kapattı".to_string(),
                Ok(Err(e)) => e.to_string(),
                Err(_) => "yanıt yok".to_string(),
            };
            ctx.fail(host, &format!("{} yöntemi kesildi ({why})", m.name()));
            ctx.method_failed(m);
            Ok(())
        }
    }
}

async fn relay(mut c: TcpStream, mut s: TcpStream) -> io::Result<()> {
    let _ = tokio::io::copy_bidirectional(&mut c, &mut s).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_port() {
        assert_eq!(split_host_port("discord.com:443"), Some(("discord.com".into(), 443)));
        assert_eq!(split_host_port("[2606:4700::1]:443"), Some(("2606:4700::1".into(), 443)));
        assert_eq!(split_host_port("discord.com"), None);
        assert_eq!(split_host_port("a:b:443"), None);
    }
}
