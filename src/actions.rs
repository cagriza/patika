//! Kullanıcı işlemleri. CLI ve simge (tray) aynı işlemleri çağırır; ilerleme
//! iletileri `say` ile bildirilir (CLI'da ekrana, simgede durum satırına).

use std::time::{Duration, Instant};

use crate::app::{self, Res};
use crate::desync::Method;
use crate::{config, proxy};

pub type Say<'a> = &'a (dyn Fn(&str) + Sync);

pub fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio")
}

/// Windows'ta hosts yönlendirmesi kuruluysa saydam dinleyici de gerekir.
pub fn need_transparent() -> bool {
    cfg!(windows) && app::route_active()
}

pub fn start_service(port: u16) -> Res<()> {
    app::ensure_service(port, need_transparent())
}

/// Windows: Discord'un güncelleyicisi vekil ayarını dinlemez ve engele takılır. Onun
/// 4 adresi hosts ile tünelin saydam dinleyicisine yönlendirilir. hosts'a yazmak yönetici
/// gerektirdiğinden yalnızca bu yazma işi bir kerelik UAC izniyle yapılır; tünel
/// normal kullanıcı olarak çalışmaya devam eder.
pub fn ensure_route(say: Say) -> Res<()> {
    if !cfg!(windows) || app::route_active() {
        return Ok(());
    }
    say("Discord güncelleyicisi için bir kerelik yönetici izni isteniyor...");
    app::set_route_elevated(true)?;
    if !app::route_active() {
        return Err("hosts yönlendirmesi yazılamadı".into());
    }
    say("Güncelleyici yönlendirmesi kuruldu.");
    Ok(())
}

/// Tünelin kısa durumu (tanı kaydı ve hata iletileri için).
fn tunnel_summary(port: u16) -> String {
    let Some(v) = app::status(port) else { return "tünel kapalı".into() };
    let names = |k: &str, f: &dyn Fn(&serde_json::Value) -> Option<String>| -> String {
        let mut n: Vec<String> = v[k].as_array().map(|a| a.iter().filter_map(f).collect()).unwrap_or_default();
        n.sort();
        n.dedup();
        n.join(" ")
    };
    format!(
        "yöntem {}, saydam {}, {} bağlantı, {} hata, {} reddedilen; Discord adları: [{}]; reddedilen: [{}]",
        v["yontem"].as_str().unwrap_or("?"),
        v["saydam"],
        v["baglanti"],
        v["hata"],
        v["reddedilen"],
        names("discord_son", &|e| e["ad"].as_str().map(String::from)),
        names("reddedilen_son", &|e| e.as_str().map(String::from)),
    )
}

pub fn open_discord(port: u16, say: Say) -> Res<()> {
    if let Err(e) = ensure_route(say) {
        // Discord yine de açılmayı dener; güncelleme ekranında takılabilir.
        say(&format!("Uyarı: {e}. Discord güncelleme ekranında takılabilir."));
    }
    start_service(port)?;
    if need_transparent() && app::status(port).is_some_and(|v| v["saydam"].as_bool() != Some(true)) {
        say("Uyarı: 127.0.0.1:443 başka bir program tarafından kullanılıyor; güncelleyici yönlendirmesi çalışmayacak.");
    }
    if app::discord_exe().is_none() {
        say("Discord kurulu değil, indiriliyor...");
        runtime().block_on(app::install_discord(port, say))?;
    }
    let exe = app::discord_exe().ok_or("Discord bulunamadı")?;
    say(&format!("Discord: {}", exe.display()));
    if app::discord_running() {
        say("Açık Discord kapatılıyor (tünel ayarı yeni açılışta geçerli olur)...");
        app::quit_discord();
    }
    let t = Instant::now();
    app::launch_discord(port)?;
    say("Discord açılıyor, bağlantı bekleniyor...");
    let ok = app::wait_connected(port, t, Duration::from_secs(60));
    say(&format!("Tünel: {}", tunnel_summary(port)));
    if ok {
        say("Discord bağlandı.");
        Ok(())
    } else {
        Err("Discord 60 sn içinde bağlanmadı. Bağlantıyı test et ya da tarayıcıda aç.".into())
    }
}

pub fn open_browser(port: u16, say: Say) -> Res<()> {
    start_service(port)?;
    app::open_browser(port)?;
    say("Discord ayrı bir tarayıcı penceresinde açıldı.");
    Ok(())
}

pub fn install(port: u16, say: Say) -> Res<()> {
    start_service(port)?;
    runtime().block_on(app::install_discord(port, say))?;
    say("Discord kuruldu.");
    Ok(())
}

fn socks_client(port: u16, secs: u64) -> Res<reqwest::Client> {
    reqwest::Client::builder()
        .proxy(reqwest::Proxy::all(format!("socks5h://127.0.0.1:{port}")).map_err(|e| e.to_string())?)
        .timeout(Duration::from_secs(secs))
        .build()
        .map_err(|e| e.to_string())
}

/// Tek bir yöntemi, geri dönüşü kapalı geçici bir tünelde ölçer.
async fn measure(m: Method) -> Res<u128> {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.map_err(|e| e.to_string())?;
    let port = l.local_addr().map_err(|e| e.to_string())?.port();
    let cfg = proxy::Config { port, transparent: false, verbose: false, method: m, fixed: true, extra_hosts: vec![] };
    let server = tokio::spawn(proxy::serve(l, cfg));
    let client = socks_client(port, 10)?;
    let t = Instant::now();
    let mut r = Ok(());
    for url in ["https://discord.com/api/v9/gateway", "https://gateway.discord.gg/"] {
        if let Err(e) = client.get(url).send().await {
            r = Err(e.to_string());
            break;
        }
    }
    server.abort();
    r.map(|_| t.elapsed().as_millis())
}

/// Hattı ölçer, en iyi yöntemi kaydeder, hizmet üzerinden Discord'a erişimi ve
/// Discord dışı adreslerin reddedildiğini doğrular. Kısa bir özet döner.
pub fn test(port: u16, say: Say) -> Res<String> {
    let rt = runtime();
    say("1) Bu hatta çalışan yöntemler ölçülüyor:");
    let mut best: Option<(Method, u128)> = None;
    for m in Method::ALL {
        match rt.block_on(measure(m)) {
            Ok(ms) => {
                say(&format!("  ✓ {:<10} {ms} ms", m.name()));
                if best.is_none_or(|(_, b)| ms < b) {
                    best = Some((m, ms));
                }
            }
            Err(_) => say(&format!("  ✗ {:<10} kesildi", m.name())),
        }
    }
    let Some((m, _)) = best else {
        return Err("hiçbir yöntem bu hatta çalışmadı".into());
    };
    config::save_method(m);
    say(&format!("  → seçilen yöntem: {}", m.name()));

    // Çalışan hizmet farklı yöntemdeyse yeniden başlat
    if app::status(port).is_some_and(|v| v["yontem"].as_str() != Some(m.name())) {
        app::stop_service(port)?;
    }
    start_service(port)?;

    say("2) Hizmet üzerinden Discord adresleri:");
    rt.block_on(async {
        let client = socks_client(port, 15)?;
        let mut ok = true;
        for url in [
            "https://discord.com/api/v9/gateway",
            "https://gateway.discord.gg/",
            "https://cdn.discordapp.com/",
            "https://media.discordapp.net/",
        ] {
            let t = Instant::now();
            match client.get(url).send().await {
                // TLS el sıkışması tamamlandıysa engel aşılmıştır; HTTP kodu önemsiz
                Ok(r) => say(&format!("  ✓ {url}  ({}, {} ms)", r.status().as_u16(), t.elapsed().as_millis())),
                Err(e) => {
                    ok = false;
                    say(&format!("  ✗ {url}  ({e})"));
                }
            }
        }
        say("3) Tünelin yalnızca Discord'a açıldığı:");
        for url in ["https://example.com/", "https://1.1.1.1/"] {
            match client.get(url).send().await {
                Ok(_) => {
                    ok = false;
                    say(&format!("  ✗ {url} açıldı (açılmamalıydı!)"));
                }
                Err(_) => say(&format!("  ✓ {url} reddedildi")),
            }
        }
        if ok {
            Ok(format!("Test geçti ({} yöntemi). Discord açık, başka yere geçit yok.", m.name()))
        } else {
            Err("test başarısız".into())
        }
    })
}

// ---------------------------------------------------------------- açılışta başlat

#[cfg(target_os = "macos")]
fn launch_agent() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join("Library/LaunchAgents/app.patika.simge.plist"))
}

pub fn autostart_enabled() -> bool {
    #[cfg(target_os = "macos")]
    return launch_agent().is_some_and(|p| p.exists());
    #[cfg(windows)]
    return crate::app::tool("reg")
        .args(["query", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", "Patika"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    #[allow(unreachable_code)]
    false
}

pub fn set_autostart(on: bool) -> Res<()> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    #[cfg(target_os = "macos")]
    {
        let p = launch_agent().ok_or("HOME yok")?;
        if !on {
            let _ = std::fs::remove_file(&p);
            return Ok(());
        }
        let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>app.patika.simge</string>
  <key>ProgramArguments</key><array><string>{}</string><string>simge</string></array>
  <key>RunAtLoad</key><true/>
  <key>ProcessType</key><string>Interactive</string>
</dict>
</plist>
"#,
            esc(&exe.to_string_lossy())
        );
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        return std::fs::write(&p, plist).map_err(|e| e.to_string());
    }
    #[cfg(windows)]
    {
        let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        let ok = if on {
            let val = format!("\"{}\" simge", exe.display());
            crate::app::tool("reg")
                .args(["add", key, "/v", "Patika", "/t", "REG_SZ", "/d", &val, "/f"])
                .output()
        } else {
            crate::app::tool("reg").args(["delete", key, "/v", "Patika", "/f"]).output()
        };
        return match ok {
            Ok(o) if o.status.success() || !on => Ok(()),
            _ => Err("kayıt defterine yazılamadı".into()),
        };
    }
    #[allow(unreachable_code)]
    {
        let _ = (on, exe);
        Err("bu sistemde desteklenmiyor".into())
    }
}
