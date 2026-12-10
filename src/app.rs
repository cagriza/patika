//! Hizmeti yönetme, Discord'u bulma/kurma/açma, tarayıcı modu ve (Windows) hosts yönlendirmesi.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub type Res<T> = Result<T, String>;

pub fn data_dir() -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    };
    base.unwrap_or_else(std::env::temp_dir).join("Patika")
}

pub fn log_path() -> PathBuf {
    data_dir().join("patika.log")
}

// ---------------------------------------------------------------- hizmet

/// Çalışan hizmetin durum JSON'u; hizmet yoksa None.
pub fn status(port: u16) -> Option<serde_json::Value> {
    let mut s = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(500)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    write!(s, "GET /durum HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").ok()?;
    let mut out = String::new();
    s.read_to_string(&mut out).ok()?;
    let body = out.split_once("\r\n\r\n")?.1;
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    (v.get("uygulama")?.as_str()? == "patika").then_some(v)
}

pub fn ensure_service(port: u16, transparent: bool) -> Res<()> {
    if let Some(v) = status(port) {
        let has_t = v["saydam"].as_bool().unwrap_or(false);
        if !transparent || has_t {
            return Ok(());
        }
        stop_service(port)?; // saydam mod istendi ama kapalı: yeniden başlat
    }
    std::fs::create_dir_all(data_dir()).map_err(|e| e.to_string())?;
    let log = std::fs::File::create(log_path()).map_err(|e| format!("günlük açılamadı: {e}"))?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(exe);
    cmd.args(["servis", "--port", &port.to_string()]);
    if transparent {
        cmd.arg("--saydam");
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(log);
    detach(&mut cmd);
    cmd.spawn().map_err(|e| format!("hizmet başlatılamadı: {e}"))?;
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(6) {
        if status(port).is_some() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    Err(format!("hizmet açılmadı; günlük: {}", log_path().display()))
}

#[cfg(unix)]
fn detach(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0); // terminal kapanınca/Ctrl-C ile hizmet ölmesin
}

#[cfg(windows)]
fn detach(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
}

pub fn stop_service(port: u16) -> Res<bool> {
    let Some(v) = status(port) else { return Ok(false) };
    let pid = v["pid"].as_u64().ok_or("pid yok")?;
    let ok = if cfg!(windows) {
        run_quiet("taskkill", &["/PID", &pid.to_string(), "/F"])
    } else {
        run_quiet("kill", &[&pid.to_string()])
    };
    for _ in 0..30 {
        if status(port).is_none() {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(if ok { "hizmet kapanmadı".into() } else { "hizmet durdurulamadı".into() })
}

/// Yardımcı komut (tasklist, taskkill, reg, powershell...). Windows'ta program GUI alt
/// sistemiyle derlendiği için her konsol aracı kendi boş penceresini açar; durum her
/// 3 sn'de yoklandığından pencere sürekli yanıp sönüyordu (2026-12-10, ilk Windows testi).
/// CREATE_NO_WINDOW bunu engeller.
pub fn tool(prog: &str) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(prog);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

fn run_quiet(prog: &str, args: &[&str]) -> bool {
    tool(prog)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Discord'un hizmet üzerinden gerçekten bağlandığını bekler.
pub fn wait_connected(port: u16, since: Instant, max: Duration) -> bool {
    while since.elapsed() < max {
        std::thread::sleep(Duration::from_secs(1));
        let elapsed = since.elapsed().as_secs();
        if let Some(v) = status(port) {
            let hit = v["discord_son"].as_array().is_some_and(|a| {
                a.iter().any(|e| {
                    let ad = e["ad"].as_str().unwrap_or("");
                    let yeni = e["sn_once"].as_u64().unwrap_or(u64::MAX) <= elapsed;
                    yeni && (ad.starts_with("gateway.") || ad == "discord.com" || ad.ends_with(".discord.com"))
                })
            });
            if hit {
                return true;
            }
        }
    }
    false
}

// ---------------------------------------------------------------- Discord

pub fn discord_exe() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        let mut c = vec![PathBuf::from("/Applications/Discord.app/Contents/MacOS/Discord")];
        if let Some(h) = std::env::var_os("HOME") {
            c.push(PathBuf::from(h).join("Applications/Discord.app/Contents/MacOS/Discord"));
        }
        c.into_iter().find(|p| p.exists())
    } else if cfg!(windows) {
        let root = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Discord");
        let mut best: Option<(Vec<u32>, PathBuf)> = None;
        for e in std::fs::read_dir(root).ok()?.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(ver) = name.strip_prefix("app-") else { continue };
            let exe = e.path().join("Discord.exe");
            if !exe.exists() {
                continue;
            }
            let v: Vec<u32> = ver.split('.').map(|x| x.parse().unwrap_or(0)).collect();
            if best.as_ref().is_none_or(|(bv, _)| v > *bv) {
                best = Some((v, exe));
            }
        }
        best.map(|b| b.1)
    } else {
        ["/usr/bin/discord", "/usr/share/discord/Discord", "/opt/discord/Discord"]
            .iter()
            .map(PathBuf::from)
            .find(|p| p.exists())
    }
}

pub fn discord_running() -> bool {
    if cfg!(windows) {
        tool("tasklist")
            .args(["/FI", "IMAGENAME eq Discord.exe", "/NH"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains("Discord.exe"))
            .unwrap_or(false)
    } else {
        run_quiet("pgrep", &["-x", "Discord"])
    }
}

pub fn quit_discord() {
    if cfg!(windows) {
        for n in ["Discord.exe", "Update.exe"] {
            run_quiet("taskkill", &["/IM", n, "/F", "/T"]);
        }
    } else {
        run_quiet("pkill", &["-x", "Discord"]);
    }
    for _ in 0..30 {
        if !discord_running() {
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Chromium tabanlı uygulamalar için vekil bayrakları. Yerel DNS tamamen kapatılır
/// (ad çözme yalnızca vekilde, DoH ile); QUIC (UDP) kapalıdır çünkü SOCKS üzerinden gitmez.
fn chromium_flags(port: u16) -> Vec<String> {
    vec![
        format!("--proxy-server=socks5://127.0.0.1:{port}"),
        "--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1".into(),
        "--disable-quic".into(),
    ]
}

pub fn launch_discord(port: u16) -> Res<()> {
    let exe = discord_exe().ok_or("Discord kurulu değil (kurmak için: patika kur)")?;
    let proxy = format!("http://127.0.0.1:{port}");
    let mut cmd = Command::new(&exe);
    cmd.args(chromium_flags(port))
        // Güncelleyici gibi Chromium dışı bileşenler için
        .env("HTTPS_PROXY", &proxy)
        .env("HTTP_PROXY", &proxy)
        .env("https_proxy", &proxy)
        .env("http_proxy", &proxy)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    detach(&mut cmd);
    cmd.spawn().map_err(|e| format!("Discord açılamadı: {e}"))?;
    Ok(())
}

pub fn open_browser(port: u16) -> Res<()> {
    let candidates: Vec<PathBuf> = if cfg!(target_os = "macos") {
        [
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
        ]
        .iter()
        .map(PathBuf::from)
        .collect()
    } else if cfg!(windows) {
        let mut v = Vec::new();
        for var in ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"] {
            if let Some(b) = std::env::var_os(var) {
                let b = PathBuf::from(b);
                v.push(b.join(r"Microsoft\Edge\Application\msedge.exe"));
                v.push(b.join(r"Google\Chrome\Application\chrome.exe"));
                v.push(b.join(r"BraveSoftware\Brave-Browser\Application\brave.exe"));
            }
        }
        v
    } else {
        ["/usr/bin/google-chrome", "/usr/bin/chromium", "/usr/bin/microsoft-edge"]
            .iter()
            .map(PathBuf::from)
            .collect()
    };
    let br = candidates.into_iter().find(|p| p.exists()).ok_or("Chrome/Edge/Brave bulunamadı")?;
    let profile = data_dir().join("tarayici-profili");
    let mut cmd = Command::new(br);
    cmd.arg("--app=https://discord.com/app")
        .args(chromium_flags(port))
        .arg(format!("--user-data-dir={}", profile.display()))
        .args(["--no-first-run", "--no-default-browser-check"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    detach(&mut cmd);
    cmd.spawn().map_err(|e| format!("tarayıcı açılamadı: {e}"))?;
    Ok(())
}

// ---------------------------------------------------------------- kurulum

/// Discord kurulum dosyasını kendi hizmetimiz üzerinden indirir, imzasını doğrular, kurar.
pub async fn install_discord(port: u16, say: crate::actions::Say<'_>) -> Res<()> {
    let platform = if cfg!(windows) {
        "win"
    } else if cfg!(target_os = "macos") {
        "osx"
    } else {
        return Err("Linux'ta Discord'u paket yöneticinle kur".into());
    };
    let client = reqwest::Client::builder()
        .proxy(reqwest::Proxy::all(format!("socks5h://127.0.0.1:{port}")).map_err(|e| e.to_string())?)
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|e| e.to_string())?;
    let url = format!("https://discord.com/api/download?platform={platform}");
    say("Discord indiriliyor...");
    let resp = client.get(&url).send().await.map_err(|e| format!("indirilemedi: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("indirme yanıtı: {}", resp.status()));
    }
    let final_host = resp.url().host_str().unwrap_or("").to_string();
    if !crate::policy::is_discord(&final_host) {
        return Err(format!("beklenmeyen indirme adresi: {final_host}"));
    }
    let bytes = resp.bytes().await.map_err(|e| format!("indirilemedi: {e}"))?;
    if bytes.len() < 1_000_000 {
        return Err("indirilen dosya çok küçük".into());
    }
    let dir = data_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    if cfg!(windows) {
        install_windows(&dir, &bytes, say)
    } else {
        install_macos(&dir, &bytes, say)
    }
}

fn install_windows(dir: &Path, bytes: &[u8], say: crate::actions::Say) -> Res<()> {
    let setup = dir.join("DiscordSetup.exe");
    std::fs::write(&setup, bytes).map_err(|e| e.to_string())?;
    let ps = format!(
        "$s=Get-AuthenticodeSignature -LiteralPath '{}'; if($s.Status -eq 'Valid' -and $s.SignerCertificate.Subject -match 'O=\"?Discord,? Inc'){{exit 0}}else{{Write-Output $s.Status $s.SignerCertificate.Subject; exit 1}}",
        setup.display()
    );
    let out = tool("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&setup);
        return Err(format!("imza doğrulanamadı: {}", String::from_utf8_lossy(&out.stdout).trim()));
    }
    say("İmza doğrulandı (Discord Inc.). Kuruluyor (1-3 dk)...");
    Command::new(&setup).spawn().map_err(|e| e.to_string())?;
    let t = Instant::now();
    while discord_exe().is_none() && t.elapsed() < Duration::from_secs(240) {
        std::thread::sleep(Duration::from_secs(1));
    }
    std::thread::sleep(Duration::from_secs(5));
    quit_discord(); // kurulumun kendi açtığı (vekilsiz) pencereyi kapat
    let _ = std::fs::remove_file(&setup);
    discord_exe().map(|_| ()).ok_or_else(|| "kurulum tamamlanmadı".into())
}

fn install_macos(dir: &Path, bytes: &[u8], say: crate::actions::Say) -> Res<()> {
    let dmg = dir.join("Discord.dmg");
    let mnt = dir.join("dmg-baglama");
    std::fs::write(&dmg, bytes).map_err(|e| e.to_string())?;
    let _ = std::fs::create_dir_all(&mnt);
    let attached = Command::new("hdiutil")
        .args(["attach", "-nobrowse", "-readonly", "-quiet", "-mountpoint"])
        .arg(&mnt)
        .arg(&dmg)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !attached {
        return Err("dmg açılamadı".into());
    }
    let result = (|| {
        let app = mnt.join("Discord.app");
        let check = Command::new("codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(&app)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        // -dvv imzalayan zincirini (Authority) yazar; -dv yazmaz.
        let info = Command::new("codesign").args(["-dvv"]).arg(&app).output().map_err(|e| e.to_string())?;
        let info = String::from_utf8_lossy(&info.stderr);
        let signer_ok = info.contains("Authority=Developer ID Application: Discord, Inc. (53Q6R32WPB)")
            && info.lines().any(|l| l.trim() == "TeamIdentifier=53Q6R32WPB");
        // Apple onayı (notarization) ve Gatekeeper değerlendirmesi
        let notarized = Command::new("spctl")
            .args(["--assess", "--type", "execute"])
            .arg(&app)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !check || !signer_ok || !notarized {
            return Err(format!(
                "imza doğrulanamadı (bütünlük: {check}, Discord, Inc. 53Q6R32WPB: {signer_ok}, Apple onayı: {notarized})"
            ));
        }
        say("İmza doğrulandı (Discord, Inc.). Uygulamalar klasörüne kopyalanıyor...");
        let ok = Command::new("ditto").arg(&app).arg("/Applications/Discord.app").status();
        if !matches!(ok, Ok(s) if s.success()) {
            return Err("kopyalanamadı".into());
        }
        Ok(())
    })();
    run_quiet("hdiutil", &["detach", "-quiet", &mnt.to_string_lossy()]);
    let _ = std::fs::remove_file(&dmg);
    result
}

// ---------------------------------------------------------------- hosts (saydam mod)

/// Discord'un güncelleyicisi (Windows) hiçbir vekil ayarını dinlemez. Yalnızca bu
/// adresler hosts ile 127.0.0.1'e (saydam dinleyiciye) yönlendirilir.
pub const ROUTE_HOSTS: &[&str] =
    &["updates.discord.com", "dl.discordapp.net", "dl2.discordapp.net", "stable.dl2.discordapp.net"];
const ROUTE_TAG: &str = "# patika";

pub fn hosts_path() -> PathBuf {
    if cfg!(windows) {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        PathBuf::from(root).join(r"System32\drivers\etc\hosts")
    } else {
        PathBuf::from("/etc/hosts")
    }
}

fn is_our_line(l: &str) -> bool {
    l.trim_end().ends_with(ROUTE_TAG)
}

pub fn route_lines_present(content: &str) -> bool {
    ROUTE_HOSTS.iter().all(|h| content.lines().any(|l| is_our_line(l) && l.split_whitespace().nth(1) == Some(h)))
}

/// hosts içeriğine bizim satırlarımızı ekler (önceki bizim satırlarımızı silerek).
pub fn with_route(content: &str, on: bool) -> String {
    let nl = if content.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<&str> = content.lines().filter(|l| !is_our_line(l)).collect();
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    let mut out = lines.join(nl);
    if on {
        out.push_str(nl);
        for h in ROUTE_HOSTS {
            out.push_str(&format!("{nl}127.0.0.1 {h} {ROUTE_TAG}"));
        }
    }
    out.push_str(nl);
    out
}

pub fn set_route(on: bool) -> Res<()> {
    let p = hosts_path();
    let cur = std::fs::read_to_string(&p).unwrap_or_default();
    let new = with_route(&cur, on);
    if new == cur {
        return Ok(());
    }
    std::fs::write(&p, new).map_err(|e| {
        format!("{} yazılamadı ({e}). Yönetici olarak çalıştırman gerekiyor.", p.display())
    })?;
    if cfg!(windows) {
        run_quiet("ipconfig", &["/flushdns"]);
    }
    Ok(())
}

pub fn route_active() -> bool {
    std::fs::read_to_string(hosts_path()).map(|c| route_lines_present(&c)).unwrap_or(false)
}

/// Yönlendirmeyi yazar; yetki yoksa yalnızca bu iş için kendini UAC ile yükseltir
/// (`patika yonlendirme-yaz ac|kapat`). Yükseltilmiş süreç hosts'u yazıp çıkar.
pub fn set_route_elevated(on: bool) -> Res<()> {
    if set_route(on).is_ok() {
        return Ok(());
    }
    if !cfg!(windows) {
        return Err("yönetici yetkisi gerekiyor".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let ps = format!(
        "try {{ $p = Start-Process -FilePath '{}' -ArgumentList 'yonlendirme-yaz','{}' -Verb RunAs -Wait -PassThru; exit $p.ExitCode }} catch {{ exit 1223 }}",
        exe.display().to_string().replace('\'', "''"),
        if on { "ac" } else { "kapat" }
    );
    let st = tool("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| e.to_string())?;
    match st.code() {
        Some(0) => Ok(()),
        Some(1223) => Err("yönetici izni verilmedi".into()),
        c => Err(format!("hosts yazılamadı (çıkış kodu {c:?}); antivirüs engellemiş olabilir")),
    }
}

// ---------------------------------------------------------------- işlem kaydı

pub fn ops_log_path() -> PathBuf {
    data_dir().join("islemler.log")
}

/// UTC zaman damgası (YYYY-MM-DD HH:MM:SS), ek bağımlılık olmadan.
fn utc_now() -> String {
    let s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (days, rem) = (s.div_euclid(86_400), s.rem_euclid(86_400));
    // Howard Hinnant'ın civil_from_days algoritması
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// Simgeden yapılan işlemlerin adımlarını tanı için dosyaya ekler (en çok ~256 KB).
pub fn ops_log(line: &str) {
    let p = ops_log_path();
    if std::fs::metadata(&p).is_ok_and(|m| m.len() > 256 * 1024) {
        let _ = std::fs::remove_file(&p);
    }
    let _ = std::fs::create_dir_all(data_dir());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(f, "{} UTC  {line}", utc_now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_ekle_kaldir() {
        let orig = "# yorum\r\n127.0.0.1 localhost\r\n";
        let on = with_route(orig, true);
        assert!(route_lines_present(&on));
        assert!(on.contains("\r\n127.0.0.1 updates.discord.com # patika"));
        assert_eq!(with_route(&on, true), on, "iki kez eklenmez");
        let off = with_route(&on, false);
        assert_eq!(off, orig);
        assert!(!route_lines_present(off.as_str()));
    }

    #[test]
    fn zaman_damgasi_bicimi() {
        let t = utc_now();
        assert_eq!(t.len(), 19);
        assert!(t.starts_with("20"));
        assert_eq!(&t[4..5], "-");
        assert_eq!(&t[10..11], " ");
    }

    #[test]
    fn baskasinin_satirina_dokunmaz() {
        let orig = "127.0.0.1 updates.discord.com # baska-arac\n";
        let off = with_route(&with_route(orig, true), false);
        assert_eq!(off, orig);
    }
}
