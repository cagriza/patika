# patika

Yalnızca Discord'u etkileyen yerel bağlantı yardımcısı. VPN değildir: trafik başka bir
sunucuya gitmez, bilgisayarın geri kalanına dokunulmaz.

DiscordPass'in (baristilki/DiscordPass) yaklaşımı örnek alındı. Kod sıfırdan yazıldı ve
güven açısından bilerek farklı tasarlandı (aşağıya bak).

## Nasıl çalışır

Türkiye'deki engel iki katmanlı:

1. **DNS zehirleme:** operatör DNS'i Discord'a yanlış adres verir.
   → patika adları yalnızca şifreli DNS (DoH, 1.1.1.1 / 8.8.8.8, IP ile) üzerinden çözer.
2. **SNI tabanlı DPI:** TLS bağlantısının ilk paketindeki site adı görülünce bağlantı kesilir.
   → patika TLS ClientHello'yu site adının içinden geçen 3 ayrı TLS kaydına böler ve
   her birini ayrı TCP paketiyle gönderir. Sunucu birleştirir, DPI adı göremez.

Discord, `--proxy-server=socks5://127.0.0.1:17654` ile açılır. Yalnızca bu Discord süreci
vekili kullanır. Yerel DNS de kapatılır (`--host-resolver-rules`), QUIC kapatılır.

Bu ağda ölçüldü (2026-12-10): doğrudan bağlantı `discord.com` → kesiliyor (curl 35);
doğru IP ile ama parçasız → yine kesiliyor; patika üzerinden → 200.

## Kullanım

```
patika            # = patika ac: hizmeti başlatır, Discord'u bağlı açar
patika tarayici   # Discord'u ayrı Chrome/Edge penceresinde açar (kurulum gerektirmez)
patika kur        # Discord'u indirir, imzasını doğrular (Discord, Inc.), kurar
patika test       # discord.com, gateway, cdn adreslerini dener
patika durum | durdur | kaldir
patika yonlendirme ac|kapat   # yalnızca Windows, yönetici: güncelleyici için hosts
```

Hizmet arka planda çalışır. Günlük:
macOS `~/Library/Application Support/Patika/patika.log`, Windows `%LOCALAPPDATA%\Patika\patika.log`.
Varsayılan günlükte site adı yazılmaz; `patika servis --ayrintili` ile ön planda görülebilir.

## DiscordPass'ten farkları

| Konu | DiscordPass | patika |
|---|---|---|
| Otomatik güncelleme | 6 saatte bir GitHub'dan exe indirip kendini değiştirir (SHA256 aynı sürümden gelir, imza yok) | **Yok.** Güncellemeyi biz derleriz |
| Yapı | C# WPF + gömülü Rust exe | Tek Rust programı, ~1,9 MB |
| Platform | Windows | macOS, Windows, Linux |
| Discord kurulumu | Sadece "MZ" başlığı kontrolü | Kod imzası doğrulanır (Discord, Inc.) |
| "Onar" | `%LOCALAPPDATA%\Discord` klasörünü siler | Yok (veri silen işlem yok) |
| hosts | Her çalıştırmada yönetici izni ister | İsteğe bağlı, yalnızca Windows'ta, tek komut |
| Saydam 443 dinleyici | Her SNI'yi iletir | Yalnızca Discord adlarını kabul eder |
| Vekil hedefleri | Sınırsız | 127.0.0.1 ve yerel ağ reddedilir (döngü / iç ağa kapı olmaz) |
| DoH | Sorgu dizesi kaçışsız, 8.8.8.8 / 9.9.9.9 uç noktaları yanlış | Ad doğrulanır, doğru uç noktalar, TTL'ye göre önbellek |
| Bağlantı denetimi | Günlük dosyasında metin arar | Yerel `/durum` uç noktası (tarayıcı sayfaları okuyamaz) |

## Sınırlar

- Sesli sohbet ve ekran paylaşımı UDP (WebRTC) kullanır, SOCKS üzerinden geçmez.
  Operatör ses sunucularını da engellerse ses çalışmayabilir (DiscordPass'te de aynı).
- Windows'ta Discord güncelleyicisi vekil ayarını dinlemezse `patika yonlendirme ac`
  gerekir. Bu açıkken Discord'un güncellenebilmesi için patika hizmetinin çalışması gerekir.
  `patika kaldir` satırları geri alır.

## Derleme

```
cargo test
cargo build --release      # target/release/patika
```
Windows ikilisi CI'da (`.github/workflows/ci.yml`, windows-latest) derlenir.
