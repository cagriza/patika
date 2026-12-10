//! patika — Discord'a özel yerel bağlantı yardımcısı.
//!
//! Komutlar için: `patika yardim`

mod app;
mod config;
mod desync;
mod dns;
mod policy;
mod proxy;
mod tls;

use desync::Method;

use std::time::{Duration, Instant};

const HELP: &str = "\
patika — yalnızca Discord'u etkileyen yerel bağlantı yardımcısı

Kullanım: patika [komut] [--port N]

  ac            Hizmeti başlatır ve Discord'u hizmete bağlı açar (varsayılan komut)
  tarayici      Discord'u ayrı bir tarayıcı penceresinde (uygulama modu) açar
  kur           Discord'u indirir, imzasını doğrular ve kurar
  test          discord.com'a hizmet üzerinden bağlanmayı dener
  durum         Hizmet, Discord ve yönlendirme durumunu gösterir
  durdur        Hizmeti durdurur
  yonlendirme ac|kapat
                (Windows, yönetici) Discord güncelleyicisi için hosts yönlendirmesi
  kaldir        Hizmeti durdurur, yönlendirmeyi kaldırır
  servis [--saydam] [--ayrintili]
                Hizmeti ön planda çalıştırır (ayrintili: bağlanılan adları yazar)
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut port = proxy::DEFAULT_PORT;
    if let Some(i) = args.iter().position(|a| a == "--port") {
        match args.get(i + 1).and_then(|p| p.parse().ok()) {
            Some(p) => port = p,
            None => fail("--port bir sayı bekliyor"),
        }
    }
    let flag = |f: &str| args.iter().any(|a| a == f);
    let cmd = args.iter().find(|a| !a.starts_with("--") && a.parse::<u16>().is_err()).map(String::as_str);
    let interactive = cmd.is_none();

    let result = match cmd.unwrap_or("ac") {
        "servis" => serve(port, flag("--saydam"), flag("--ayrintili")),
        "ac" => open(port),
        "tarayici" => browser(port),
        "kur" => install(port),
        "test" => self_test(port),
        "durum" => show_status(port),
        "durdur" => app::stop_service(port).map(|was| {
            println!("{}", if was { "Hizmet durduruldu." } else { "Hizmet zaten çalışmıyordu." })
        }),
        "yonlendirme" => match args.iter().skip_while(|a| *a != "yonlendirme").nth(1).map(String::as_str) {
            Some("ac") => route(port, true),
            Some("kapat") => route(port, false),
            _ => Err("kullanım: patika yonlendirme ac|kapat".into()),
        },
        "kaldir" => uninstall(port),
        "yardim" | "help" | "-h" | "--help" => {
            print!("{HELP}");
            Ok(())
        }
        other => Err(format!("bilinmeyen komut: {other}\n\n{HELP}")),
    };

    if let Err(e) = &result {
        eprintln!("Hata: {e}");
    }
    // Çift tıklamayla açıldıysa pencere hemen kapanmasın
    if interactive && cfg!(windows) {
        println!("\nKapatmak için Enter'a bas...");
        let _ = std::io::stdin().read_line(&mut String::new());
    }
    if result.is_err() {
        std::process::exit(1);
    }
}

fn fail(msg: &str) -> ! {
    eprintln!("Hata: {msg}");
    std::process::exit(2);
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio")
}

fn serve(port: u16, transparent: bool, verbose: bool) -> app::Res<()> {
    let s = config::load();
    runtime()
        .block_on(proxy::run(proxy::Config {
            port,
            transparent,
            verbose,
            method: s.method,
            fixed: false,
            extra_hosts: s.extra_hosts,
        }))
        .map_err(|e| format!("127.0.0.1:{port} dinlenemedi: {e}"))
}

/// Windows'ta hosts yönlendirmesi kuruluysa saydam dinleyici de gerekir.
fn need_transparent() -> bool {
    cfg!(windows) && app::route_active()
}

fn open(port: u16) -> app::Res<()> {
    app::ensure_service(port, need_transparent())?;
    println!("Hizmet çalışıyor (127.0.0.1:{port}).");
    if app::discord_exe().is_none() {
        println!("Discord kurulu değil.");
        runtime().block_on(app::install_discord(port))?;
    }
    if cfg!(windows) && !app::route_active() {
        println!(
            "Not: Discord güncelleme denetiminde takılırsa bir kez yönetici olarak \
             `patika yonlendirme ac` çalıştır."
        );
    }
    if app::discord_running() {
        println!("Açık Discord kapatılıyor (vekil ayarı ancak yeni açılışta geçerli olur)...");
        app::quit_discord();
    }
    let t = Instant::now();
    app::launch_discord(port)?;
    println!("Discord açılıyor, bağlantı bekleniyor...");
    if app::wait_connected(port, t, Duration::from_secs(60)) {
        println!("Bağlandı. Discord hazır. Bu pencereyi kapatabilirsin; hizmet arka planda çalışır.");
        Ok(())
    } else {
        Err(format!(
            "Discord 60 sn içinde bağlanmadı. `patika test` ile dene, olmazsa `patika tarayici`. Günlük: {}",
            app::log_path().display()
        ))
    }
}

fn browser(port: u16) -> app::Res<()> {
    app::ensure_service(port, need_transparent())?;
    app::open_browser(port)?;
    println!("Discord ayrı bir tarayıcı penceresinde açıldı.");
    Ok(())
}

fn install(port: u16) -> app::Res<()> {
    app::ensure_service(port, need_transparent())?;
    runtime().block_on(app::install_discord(port))?;
    println!("Discord kuruldu. Açmak için: patika ac");
    Ok(())
}

fn socks_client(port: u16, secs: u64) -> app::Res<reqwest::Client> {
    reqwest::Client::builder()
        .proxy(reqwest::Proxy::all(format!("socks5h://127.0.0.1:{port}")).map_err(|e| e.to_string())?)
        .timeout(Duration::from_secs(secs))
        .build()
        .map_err(|e| e.to_string())
}

/// Tek bir yöntemi, geri dönüşü kapalı geçici bir tünelde ölçer.
async fn measure(m: Method) -> app::Res<u128> {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.map_err(|e| e.to_string())?;
    let port = l.local_addr().map_err(|e| e.to_string())?.port();
    let cfg = proxy::Config { port, transparent: false, verbose: false, method: m, fixed: true, extra_hosts: vec![] };
    let server = tokio::spawn(proxy::serve(l, cfg));
    let client = socks_client(port, 10)?;
    let t = Instant::now();
    let mut r = Ok(0);
    for url in ["https://discord.com/api/v9/gateway", "https://gateway.discord.gg/"] {
        if let Err(e) = client.get(url).send().await {
            r = Err(e.to_string());
            break;
        }
    }
    server.abort();
    r.map(|_: u128| t.elapsed().as_millis())
}

fn self_test(port: u16) -> app::Res<()> {
    let rt = runtime();
    println!("1) Bu hatta çalışan yöntemler ölçülüyor:");
    let mut best: Option<(Method, u128)> = None;
    for m in Method::ALL {
        match rt.block_on(measure(m)) {
            Ok(ms) => {
                println!("  ✓ {:<10} {ms} ms", m.name());
                if best.is_none_or(|(_, b)| ms < b) {
                    best = Some((m, ms));
                }
            }
            Err(_) => println!("  ✗ {:<10} kesildi", m.name()),
        }
    }
    let Some((m, _)) = best else {
        return Err("hiçbir yöntem bu hatta çalışmadı".into());
    };
    config::save_method(m);
    println!("  → seçilen yöntem: {}", m.name());

    // Çalışan hizmet farklı yöntemdeyse yeniden başlat
    if app::status(port).is_some_and(|v| v["yontem"].as_str() != Some(m.name())) {
        app::stop_service(port)?;
    }
    app::ensure_service(port, need_transparent())?;

    println!("2) Hizmet üzerinden Discord adresleri:");
    rt.block_on(async {
        let client = socks_client(port, 15)?;
        let mut all_ok = true;
        for url in [
            "https://discord.com/api/v9/gateway",
            "https://gateway.discord.gg/",
            "https://cdn.discordapp.com/",
            "https://media.discordapp.net/",
        ] {
            let t = Instant::now();
            match client.get(url).send().await {
                // TLS el sıkışması tamamlandıysa engel aşılmıştır; HTTP kodu önemsiz
                Ok(r) => println!("  ✓ {url}  ({}, {} ms)", r.status().as_u16(), t.elapsed().as_millis()),
                Err(e) => {
                    all_ok = false;
                    println!("  ✗ {url}  ({e})");
                }
            }
        }
        println!("3) Tünelin yalnızca Discord'a açıldığı:");
        for url in ["https://example.com/", "https://1.1.1.1/"] {
            match client.get(url).send().await {
                Ok(_) => {
                    all_ok = false;
                    println!("  ✗ {url} açıldı (açılmamalıydı!)");
                }
                Err(_) => println!("  ✓ {url} reddedildi"),
            }
        }
        if all_ok {
            println!("Tamam: Discord açık, başka hiçbir yere geçit yok.");
            Ok(())
        } else {
            Err("test başarısız".into())
        }
    })
}

fn show_status(port: u16) -> app::Res<()> {
    match app::status(port) {
        Some(v) => println!(
            "Hizmet   : çalışıyor (pid {}, {} sn, {} bağlantı, {} hata{})",
            v["pid"],
            v["calisma_sn"],
            v["baglanti"],
            v["hata"],
            if v["saydam"].as_bool() == Some(true) { ", saydam mod açık" } else { "" }
        ),
        None => println!("Hizmet   : kapalı"),
    }
    match app::discord_exe() {
        Some(p) => println!(
            "Discord  : {} ({})",
            if app::discord_running() { "açık" } else { "kapalı" },
            p.display()
        ),
        None => println!("Discord  : kurulu değil"),
    }
    if cfg!(windows) {
        println!("Yönlendirme: {}", if app::route_active() { "kurulu" } else { "yok" });
    }
    println!("Günlük   : {}", app::log_path().display());
    Ok(())
}

fn route(port: u16, on: bool) -> app::Res<()> {
    if !cfg!(windows) {
        return Err("yönlendirme yalnızca Windows'ta gerekir".into());
    }
    app::set_route(on)?;
    if on {
        app::ensure_service(port, true)?;
        println!("Yönlendirme kuruldu: {}", app::ROUTE_HOSTS.join(", "));
    } else {
        println!("Yönlendirme kaldırıldı.");
    }
    Ok(())
}

fn uninstall(port: u16) -> app::Res<()> {
    let _ = app::stop_service(port);
    if app::route_active() {
        app::set_route(false)?;
    }
    println!(
        "Hizmet durduruldu, yönlendirme kaldırıldı. İstersen şu klasörü silebilirsin: {}",
        app::data_dir().display()
    );
    Ok(())
}
