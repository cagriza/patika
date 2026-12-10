# patika

Bilgisayarında çalışan, **yalnızca Discord'a açılan** küçük bir tünel. VPN değildir:
trafik başka bir sunucuya gitmez, Discord dışındaki hiçbir program ya da site etkilenmez.

## Ne yapar

Türkiye'de Discord iki katmanda engelleniyor:

1. **DNS zehirleme:** operatör DNS'i Discord'a yanlış adres verir.
   patika adları yalnızca şifreli DNS (DoH: 1.1.1.1, 8.8.8.8) ile çözer.
2. **DPI (paket inceleme):** şifreli bağlantının ilk paketinde açık yazan site adı (SNI)
   görülünce bağlantı kesilir. patika bu ilk paketi, site adının ortasından geçen
   parçalara bölerek gönderir. Sunucu parçaları birleştirir, DPI adı göremez.

Discord bu tünele bağlı olarak açılır (`--proxy-server=socks5://127.0.0.1:17654`).
Şifreleme Discord ile sunucu arasında uçtan uca kalır, patika içeriği hiçbir zaman görmez.

## Güvenlik tasarımı

| İlke | Uygulama |
|---|---|
| Yalnızca Discord | İzin listesi: Discord alan adları + giriş doğrulaması (hCaptcha). Diğer her ad reddedilir. |
| IP ile bağlantı yok | Ad yerine doğrudan IP isteyen bağlantılar reddedilir. |
| İç ağa kapı yok | Çözülen adres yerel ağ / bu bilgisayar ise bağlanılmaz (DNS ile yanıltma, döngü). |
| Yalnızca bu bilgisayar | Tünel 127.0.0.1'de dinler, dışarıdan erişilemez. |
| İçerik görülmez | TLS açılmaz, sertifika değiştirilmez; yalnızca paket sınırları değişir. |
| Kayıt tutulmaz | Günlükte varsayılan olarak site adı yok; yalnızca sayaçlar. |
| Otomatik güncelleme yok | Program kendini internetten indirip değiştirmez. Yeni sürümü biz derleriz. |
| Discord kurulumu doğrulanır | İndirilen kurulumun kod imzası "Discord, Inc." değilse kurulmaz. |
| Durum bilgisi korunur | Yerel durum uç noktası tarayıcı sayfalarından okunamaz (Origin/Host denetimi). |

`patika test` bunu her seferinde doğrular: Discord açılır, `example.com` ve `1.1.1.1` reddedilir.

## Hatta göre kendini uyarlama

Operatörden operatöre DPI farklı davranır. patika üç bölme yöntemi taşır:

- `kayit`: ilk paket 3 ayrı TLS kaydına bölünür
- `tcp`: tek TLS kaydı, TCP parçaları site adının içinden kesilir
- `kayit+tcp`: ikisi birlikte

Bir yöntem kesilirse tünel sıradakine geçer ve çalışanı kaydeder. Discord yeniden
bağlandığında yeni yöntem kullanılır. Aynı bağlantı içinde yeniden deneme yapılmaz,
çünkü ölçümde DPI'nin kestiği ilk paketi hatırladığı ve tekrarını da kestiği görüldü.

2026-12-10 ölçümü (bu ağ):

| Deneme | Sonuç |
|---|---|
| Doğrudan bağlantı | kesildi |
| Doğru IP, bölmesiz | kesildi |
| `tcp` | kesildi (DPI TCP parçalarını birleştiriyor) |
| `kayit` | açıldı (~0,5 sn) |
| `kayit+tcp` | açıldı |

## Kullanım

**Mac:** `Patika.app`'i aç. Menü çubuğunda halka simgesi çıkar (bağlıyken ortası dolu).
Menüde: Discord'u Aç, Tarayıcıda Aç, Bağlantıyı Test Et, Açılışta Başlat, Çık.

**Windows:** `patika.exe`'yi aç. Saatin yanında simge çıkar, menü aynı.

Komut satırı:
```
patika test        # hattı ölç, en iyi yöntemi seç, doğrula
patika ac          # Discord'u tünele bağlı aç
patika tarayici    # Discord'u ayrı bir Chrome/Edge penceresinde aç
patika kur         # Discord'u indir, imzayı doğrula, kur
patika durum | durdur | kaldir
patika acilis ac|kapat
patika yonlendirme ac|kapat   # yalnızca Windows, yönetici
```

Dosyalar: macOS `~/Library/Application Support/Patika/`, Windows `%LOCALAPPDATA%\Patika\`
(`ayarlar.json`, `patika.log`). `ayarlar.json` içine `"ek_alanlar": ["ornek.com"]` yazılarak
izin listesi bilerek genişletilebilir; varsayılan boştur.

## Sınırlar

- **Ses ve ekran paylaşımı** UDP (WebRTC) kullanır, tünelden geçmez. Operatör Discord
  ses sunucularını da engelliyorsa ses çalışmayabilir.
- **Windows güncelleyicisi** vekil ayarını dinlemeyebilir. (macOS'ta gerekmez:
  updates.discord.com tünelden geçiyor, 2026-12-10'da doğrulandı.) Takılırsa bir kez yönetici
  olarak `patika yonlendirme ac`: yalnızca 4 Discord güncelleme adresi hosts ile tünele
  yönlendirilir. Bu açıkken Discord'un güncellenmesi için patika çalışmalıdır.
  `patika kaldir` geri alır.
- Windows sürümü CI'da derlenir; gerçek Windows'ta henüz denenmedi.

## Derleme

```
cargo test
cargo build --release          # target/release/patika
./scripts/paketle-mac.sh       # dist/Patika.app
```
Kod düzeni: `tls.rs` (ClientHello ayrıştırma), `desync.rs` (bölme yöntemleri),
`policy.rs` (izin listesi), `dns.rs` (DoH), `proxy.rs` (tünel), `app.rs` (sistem işleri),
`actions.rs` (CLI ve simgenin ortak işlemleri), `tray.rs` (simge).
