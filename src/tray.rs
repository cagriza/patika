//! Menü çubuğu (macOS) / bildirim alanı (Windows) simgesi.
//!
//! Simge hizmeti başlatır, durumu birkaç saniyede bir yeniler ve menüden işlemleri
//! (Discord'u aç, tarayıcıda aç, test, açılışta başlat) çalıştırır. Uzun işler ayrı
//! iş parçacığında yürür; sonuçlar olay döngüsüne iletiyle döner.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tao::event::{Event, StartCause};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::actions;
use crate::app::{self, Res};

enum Ev {
    Menu(MenuEvent),
    /// Hizmet durumu (periyodik): (bağlı mı, kısa metin)
    State(bool, String),
    /// Bir işlemin ilerleme / sonuç iletisi
    Note(String),
}

/// Kodla çizilen simge: halka; bağlıyken ortası dolu.
fn icon(connected: bool) -> Icon {
    const N: u32 = 44;
    let (r, g, b) = if cfg!(target_os = "macos") { (0, 0, 0) } else { (0x22, 0xa7, 0x7a) };
    let c = (N as f32 - 1.0) / 2.0;
    let mut px = Vec::with_capacity((N * N * 4) as usize);
    for y in 0..N {
        for x in 0..N {
            let d = ((x as f32 - c).powi(2) + (y as f32 - c).powi(2)).sqrt();
            // kenar yumuşatma: mesafeye göre 1 piksellik geçiş
            let ring = (1.0 - ((d - 16.0).abs() - 2.5).clamp(0.0, 1.0)).max(0.0);
            let dot = if connected { (8.5 - d).clamp(0.0, 1.0) } else { 0.0 };
            let a = ((ring.max(dot)) * 255.0) as u8;
            px.extend_from_slice(&[r, g, b, a]);
        }
    }
    Icon::from_rgba(px, N, N).expect("simge")
}

fn state_text(port: u16) -> (bool, String) {
    match app::status(port) {
        None => (false, "Tünel kapalı".into()),
        Some(v) => {
            let yontem = v["yontem"].as_str().unwrap_or("?");
            let recent = v["discord_son"]
                .as_array()
                .and_then(|a| a.iter().filter_map(|e| e["sn_once"].as_u64()).min())
                .is_some_and(|s| s < 120);
            let discord = app::discord_running();
            let text = match (discord, recent) {
                (true, true) => format!("Discord bağlı · yöntem: {yontem}"),
                (true, false) => format!("Discord açık · tünel hazır ({yontem})"),
                (false, _) => format!("Tünel hazır · yöntem: {yontem}"),
            };
            (true, text)
        }
    }
}

/// Bir işlemi arka planda çalıştırır; ilerleme ve sonuç simge menüsüne yazılır.
fn spawn_job(
    busy: &Arc<AtomicBool>,
    proxy: &EventLoopProxy<Ev>,
    job: impl FnOnce(&(dyn Fn(&str) + Sync)) -> Res<String> + Send + 'static,
) {
    if busy.swap(true, Ordering::SeqCst) {
        return; // başka bir işlem sürüyor
    }
    let (busy, proxy) = (busy.clone(), proxy.clone());
    std::thread::spawn(move || {
        let p = std::sync::Mutex::new(proxy.clone());
        let say = move |s: &str| {
            let line = s.trim().to_string();
            if !line.is_empty() {
                app::ops_log(&line);
                let _ = p.lock().unwrap().send_event(Ev::Note(line));
            }
        };
        let msg = match job(&say) {
            Ok(m) => m,
            Err(e) => format!("Hata: {e}"),
        };
        app::ops_log(&msg);
        let _ = proxy.send_event(Ev::Note(msg));
        busy.store(false, Ordering::SeqCst);
    });
}

pub fn run(port: u16) -> Res<()> {
    #[allow(unused_mut)]
    let mut event_loop = EventLoopBuilder::<Ev>::with_user_event().build();
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        event_loop.set_activation_policy(ActivationPolicy::Accessory); // Dock'ta görünme
    }

    let proxy = event_loop.create_proxy();
    MenuEvent::set_event_handler(Some(move |e| {
        let _ = proxy.send_event(Ev::Menu(e));
    }));

    let menu = Menu::new();
    let state_i = MenuItem::new("Başlatılıyor...", false, None);
    let note_i = MenuItem::new("", false, None);
    let open_i = MenuItem::new("Discord'u Aç", true, None);
    let web_i = MenuItem::new("Tarayıcıda Aç", true, None);
    let test_i = MenuItem::new("Bağlantıyı Test Et", true, None);
    let auto_i = CheckMenuItem::new("Açılışta Başlat", true, actions::autostart_enabled(), None);
    let log_i = MenuItem::new("Kayıt Klasörünü Aç", true, None);
    let quit_i = MenuItem::new("Tüneli Kapat ve Çık", true, None);
    menu.append_items(&[
        &state_i,
        &note_i,
        &PredefinedMenuItem::separator(),
        &open_i,
        &web_i,
        &test_i,
        &PredefinedMenuItem::separator(),
        &auto_i,
        &log_i,
        &PredefinedMenuItem::separator(),
        &quit_i,
    ])
    .map_err(|e| e.to_string())?;

    // Durum yoklayıcı; ilk turda hizmeti de başlatır.
    let poll = event_loop.create_proxy();
    std::thread::spawn(move || {
        app::ops_log(&format!(
            "simge başladı: patika {} ({} {}), Discord: {:?}, yönlendirme: {}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH,
            app::discord_exe(),
            app::route_active()
        ));
        if let Err(e) = actions::start_service(port) {
            app::ops_log(&format!("Hata: tünel başlatılamadı: {e}"));
            let _ = poll.send_event(Ev::Note(format!("Hata: {e}")));
        }
        loop {
            let (ok, text) = state_text(port);
            if poll.send_event(Ev::State(ok, text)).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_secs(3));
        }
    });

    let jobs = event_loop.create_proxy();
    let busy = Arc::new(AtomicBool::new(false));
    let mut tray: Option<TrayIcon> = None;
    let mut last_ok: Option<bool> = None;

    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::Init) => {
                // macOS: simge, olay döngüsü çalışmaya başladıktan sonra kurulmalı.
                tray = TrayIconBuilder::new()
                    .with_menu(Box::new(menu.clone()))
                    .with_tooltip("patika")
                    .with_icon(icon(false))
                    .with_icon_as_template(true)
                    .build()
                    .ok();
                #[cfg(target_os = "macos")]
                {
                    use objc2_core_foundation::CFRunLoop;
                    if let Some(rl) = CFRunLoop::main() {
                        rl.wake_up();
                    }
                }
            }
            Event::UserEvent(Ev::State(ok, text)) => {
                state_i.set_text(&text);
                if let Some(t) = &tray {
                    let _ = t.set_tooltip(Some(format!("patika — {text}")));
                    if last_ok != Some(ok) {
                        let _ = t.set_icon_with_as_template(Some(icon(ok)), true);
                        last_ok = Some(ok);
                    }
                }
            }
            Event::UserEvent(Ev::Note(text)) => {
                let short: String = text.chars().take(70).collect();
                note_i.set_text(&short);
            }
            Event::UserEvent(Ev::Menu(e)) => {
                let id = e.id;
                if id == *open_i.id() {
                    spawn_job(&busy, &jobs, move |say| actions::open_discord(port, say).map(|_| "Discord bağlandı.".into()));
                } else if id == *web_i.id() {
                    spawn_job(&busy, &jobs, move |say| {
                        actions::open_browser(port, say).map(|_| "Tarayıcıda açıldı.".into())
                    });
                } else if id == *test_i.id() {
                    spawn_job(&busy, &jobs, move |say| actions::test(port, say));
                } else if id == *auto_i.id() {
                    let on = auto_i.is_checked();
                    let msg = match actions::set_autostart(on) {
                        Ok(()) if on => "Açılışta başlatma açık.".to_string(),
                        Ok(()) => "Açılışta başlatma kapalı.".to_string(),
                        Err(e) => {
                            auto_i.set_checked(!on);
                            format!("Hata: {e}")
                        }
                    };
                    note_i.set_text(&msg);
                } else if id == *log_i.id() {
                    open_path(&app::data_dir());
                } else if id == *quit_i.id() {
                    let _ = app::stop_service(port);
                    tray.take();
                    *flow = ControlFlow::Exit;
                }
            }
            _ => {}
        }
    });
}

fn open_path(p: &std::path::Path) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(p).spawn();
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(p).spawn();
}
