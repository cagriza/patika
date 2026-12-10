//! patika — yalnızca Discord'a açılan yerel, güvenli tünel.
//!
//! Argümansız açılınca menü çubuğu / bildirim alanı simgesi başlar.
//! Komutlar için: `patika yardim`

// Windows'ta çift tıklamayla konsol penceresi açılmasın; komut satırından
// çalıştırıldığında üst konsola bağlanılır (attach_console).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod actions;
mod app;
mod config;
mod desync;
mod dns;
mod policy;
mod proxy;
mod tls;
#[cfg(any(target_os = "macos", windows))]
mod tray;

const HELP: &str = "\
patika — yalnızca Discord'a açılan yerel tünel

Kullanım: patika [komut] [--port N]

  (komutsuz)    Menü çubuğu / bildirim alanı simgesini açar
  ac            Tüneli başlatır ve Discord'u tünele bağlı açar
  tarayici      Discord'u ayrı bir tarayıcı penceresinde açar
  test          Hattı ölçer, en iyi yöntemi seçer, Discord erişimini doğrular
  kur           Discord'u indirir, imzasını doğrular ve kurar
  durum         Tünel ve Discord durumunu gösterir
  durdur        Tüneli durdurur
  acilis ac|kapat
                Oturum açılınca simgeyi kendiliğinden başlat
  yonlendirme ac|kapat
                (Windows, yönetici) Discord güncelleyicisi için hosts yönlendirmesi
  kaldir        Tüneli durdurur, yönlendirmeyi ve açılış kaydını kaldırır
  servis [--saydam] [--ayrintili]
                Tüneli ön planda çalıştırır (ayrintili: bağlanılan adları yazar)
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut port = proxy::DEFAULT_PORT;
    if let Some(i) = args.iter().position(|a| a == "--port") {
        match args.get(i + 1).and_then(|p| p.parse().ok()) {
            Some(p) => port = p,
            None => exit_err("--port bir sayı bekliyor"),
        }
    }
    let flag = |f: &str| args.iter().any(|a| a == f);
    let words: Vec<&str> = args
        .iter()
        .filter(|a| !a.starts_with("--") && a.parse::<u16>().is_err())
        .map(String::as_str)
        .collect();
    let cmd = words.first().copied().unwrap_or("simge");
    if cmd != "simge" {
        attach_console();
    }
    let say = |s: &str| println!("{s}");

    let result: app::Res<()> = match cmd {
        "simge" => tray_or_open(port),
        "servis" => serve(port, flag("--saydam"), flag("--ayrintili")),
        "ac" => actions::open_discord(port, &say),
        "tarayici" => actions::open_browser(port, &say),
        "kur" => actions::install(port, &say),
        "test" => actions::test(port, &say).map(|m| println!("{m}")),
        "durum" => show_status(port),
        "durdur" => app::stop_service(port).map(|was| {
            println!("{}", if was { "Tünel durduruldu." } else { "Tünel zaten çalışmıyordu." })
        }),
        "acilis" => match words.get(1).copied() {
            Some("ac") => actions::set_autostart(true).map(|_| println!("Açılışta başlatma açık.")),
            Some("kapat") => actions::set_autostart(false).map(|_| println!("Açılışta başlatma kapalı.")),
            _ => Err("kullanım: patika acilis ac|kapat".into()),
        },
        "yonlendirme" => match words.get(1).copied() {
            Some("ac") => route(port, true),
            Some("kapat") => route(port, false),
            _ => Err("kullanım: patika yonlendirme ac|kapat".into()),
        },
        // Gizli: UAC ile yükseltilmiş süreç yalnızca hosts'u yazar ve çıkar.
        "yonlendirme-yaz" => match words.get(1).copied() {
            Some("ac") => app::set_route(true),
            Some("kapat") => app::set_route(false),
            _ => Err("kullanım: patika yonlendirme-yaz ac|kapat".into()),
        },
        "kaldir" => uninstall(port),
        "yardim" | "help" | "-h" | "--help" => {
            print!("{HELP}");
            Ok(())
        }
        other => Err(format!("bilinmeyen komut: {other}\n\n{HELP}")),
    };

    if let Err(e) = result {
        exit_err(&e);
    }
}

fn exit_err(msg: &str) -> ! {
    eprintln!("Hata: {msg}");
    std::process::exit(1);
}

#[cfg(windows)]
fn attach_console() {
    // GUI alt sistemiyle derlenmiş programı, çağrıldığı konsola bağlar.
    unsafe {
        windows_sys::Win32::System::Console::AttachConsole(windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS);
    }
}

#[cfg(not(windows))]
fn attach_console() {}

#[cfg(any(target_os = "macos", windows))]
fn tray_or_open(port: u16) -> app::Res<()> {
    tray::run(port)
}

#[cfg(not(any(target_os = "macos", windows)))]
fn tray_or_open(port: u16) -> app::Res<()> {
    actions::open_discord(port, &|s: &str| println!("{s}"))
}

fn serve(port: u16, transparent: bool, verbose: bool) -> app::Res<()> {
    let s = config::load();
    actions::runtime()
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

fn show_status(port: u16) -> app::Res<()> {
    match app::status(port) {
        Some(v) => println!(
            "Tünel    : çalışıyor (pid {}, {} sn, yöntem {}, {} bağlantı, {} reddedilen, {} hata{})",
            v["pid"],
            v["calisma_sn"],
            v["yontem"].as_str().unwrap_or("?"),
            v["baglanti"],
            v["reddedilen"],
            v["hata"],
            if v["saydam"].as_bool() == Some(true) { ", saydam mod açık" } else { "" }
        ),
        None => println!("Tünel    : kapalı"),
    }
    match app::discord_exe() {
        Some(p) => println!(
            "Discord  : {} ({})",
            if app::discord_running() { "açık" } else { "kapalı" },
            p.display()
        ),
        None => println!("Discord  : kurulu değil"),
    }
    println!("Açılışta : {}", if actions::autostart_enabled() { "başlar" } else { "başlamaz" });
    if cfg!(windows) {
        println!("Yönlendirme: {}", if app::route_active() { "kurulu" } else { "yok" });
    }
    println!("Ayarlar  : {}", config::path().display());
    println!("Günlük   : {}", app::log_path().display());
    Ok(())
}

fn route(port: u16, on: bool) -> app::Res<()> {
    if !cfg!(windows) {
        return Err("yönlendirme yalnızca Windows'ta gerekir".into());
    }
    app::set_route_elevated(on)?;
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
        app::set_route_elevated(false)?;
    }
    let _ = actions::set_autostart(false);
    println!(
        "Tünel durduruldu; yönlendirme ve açılış kaydı kaldırıldı. İstersen şu klasörü silebilirsin: {}",
        app::data_dir().display()
    );
    Ok(())
}
