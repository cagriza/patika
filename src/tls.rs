//! TLS ClientHello ayrıştırma ve parçalama.
//!
//! DPI, bağlantının ilk TLS kaydındaki SNI (site adı) alanını okuyup bağlantıyı keser.
//! Biz ClientHello'yu, site adının içinden geçen sınırlarla birden çok TLS *kaydına*
//! böleriz ve her kaydı ayrı TCP yazımıyla göndeririz. TLS standardı bir el sıkışma
//! mesajının birden çok kayda yayılmasına izin verir; sunucu sorunsuz birleştirir.

/// ClientHello içindeki SNI'nin konumu (kayıt başlığı dahil tam tampona göre).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sni {
    pub host: String,
    /// Adın ilk baytının tampondaki ofseti.
    pub start: usize,
    pub len: usize,
}

const REC_HDR: usize = 5;

fn u16_at(d: &[u8], p: usize) -> Option<usize> {
    Some(u16::from_be_bytes([*d.get(p)?, *d.get(p + 1)?]) as usize)
}

/// İlk TLS kaydının toplam uzunluğu (başlık dahil). Kayıt bir el sıkışma değilse None.
pub fn record_len(d: &[u8]) -> Option<usize> {
    if d.len() < REC_HDR || d[0] != 0x16 {
        return None;
    }
    Some(REC_HDR + u16_at(d, 3)?)
}

/// Tam bir ClientHello kaydından SNI'yi çıkarır. Sınırlar her adımda denetlenir.
pub fn parse_sni(d: &[u8]) -> Option<Sni> {
    let end = record_len(d)?;
    if end > d.len() {
        return None;
    }
    let mut p = REC_HDR;
    if *d.get(p)? != 0x01 {
        return None; // ClientHello değil
    }
    p += 4; // tip + 3 bayt uzunluk
    p += 2 + 32; // sürüm + random
    p += 1 + *d.get(p)? as usize; // oturum kimliği
    p += 2 + u16_at(d, p)?; // şifre takımları
    p += 1 + *d.get(p)? as usize; // sıkıştırma
    let ext_end = (p + 2 + u16_at(d, p)?).min(end);
    p += 2;
    while p + 4 <= ext_end {
        let etype = u16_at(d, p)?;
        let elen = u16_at(d, p + 2)?;
        let body = p + 4;
        if body + elen > ext_end {
            return None;
        }
        if etype == 0 {
            // server_name: liste uzunluğu(2) + tür(1) + ad uzunluğu(2) + ad
            if *d.get(body + 2)? != 0 {
                return None;
            }
            let len = u16_at(d, body + 3)?;
            let start = body + 5;
            if len == 0 || start + len > body + elen {
                return None;
            }
            let host = std::str::from_utf8(&d[start..start + len]).ok()?.to_ascii_lowercase();
            return Some(Sni { host, start, len });
        }
        p = body + elen;
    }
    None
}

/// Tek kayıtlık ClientHello'yu, SNI'nin içinden bölünmüş birkaç TLS kaydına çevirir.
/// Dönen her parça ayrı TCP yazımıyla gönderilmelidir. Parçalanamıyorsa None.
pub fn split_records(d: &[u8]) -> Option<Vec<Vec<u8>>> {
    let end = record_len(d)?;
    if end > d.len() {
        return None;
    }
    let payload = &d[REC_HDR..end];
    // Kesim noktaları (yüke göre). SNI varsa adın 1. baytından sonra ve ortasından;
    // yoksa yine de yükün başını küçük bir kayda ayır.
    let mut cuts: Vec<usize> = match parse_sni(d) {
        Some(s) => {
            let a = s.start - REC_HDR;
            vec![a + 1, a + s.len / 2]
        }
        None => vec![1],
    };
    cuts.retain(|&c| c > 0 && c < payload.len());
    cuts.dedup();
    if cuts.is_empty() {
        return None;
    }
    let (v0, v1) = (d[1], d[2]);
    let mut out = Vec::with_capacity(cuts.len() + 1);
    let mut prev = 0;
    for c in cuts.into_iter().chain(std::iter::once(payload.len())) {
        let chunk = &payload[prev..c];
        let n = chunk.len() as u16;
        let mut rec = Vec::with_capacity(REC_HDR + chunk.len());
        rec.extend_from_slice(&[0x16, v0, v1, (n >> 8) as u8, n as u8]);
        rec.extend_from_slice(chunk);
        out.push(rec);
        prev = c;
    }
    // İlk kayıttan sonra gelen baytlar (nadiren) son parçaya eklenir.
    if end < d.len() {
        out.last_mut()?.extend_from_slice(&d[end..]);
    }
    Some(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Gerçeğe yakın bir ClientHello kaydı üretir.
    pub fn client_hello(host: &str) -> Vec<u8> {
        let mut ext = Vec::new();
        // önce alakasız bir uzantı (supported_versions)
        ext.extend_from_slice(&[0x00, 0x2b, 0x00, 0x03, 0x02, 0x03, 0x04]);
        // server_name
        let h = host.as_bytes();
        let list_len = 3 + h.len();
        ext.extend_from_slice(&[0x00, 0x00]);
        ext.extend_from_slice(&((list_len + 2) as u16).to_be_bytes());
        ext.extend_from_slice(&(list_len as u16).to_be_bytes());
        ext.push(0);
        ext.extend_from_slice(&(h.len() as u16).to_be_bytes());
        ext.extend_from_slice(h);

        let mut body = vec![0x03, 0x03];
        body.extend_from_slice(&[7u8; 32]);
        body.push(32);
        body.extend_from_slice(&[9u8; 32]);
        body.extend_from_slice(&[0x00, 0x04, 0x13, 0x01, 0x13, 0x02]);
        body.extend_from_slice(&[0x01, 0x00]);
        body.extend_from_slice(&(ext.len() as u16).to_be_bytes());
        body.extend_from_slice(&ext);

        let mut hs = vec![0x01];
        hs.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
        hs.extend_from_slice(&body);

        let mut rec = vec![0x16, 0x03, 0x01];
        rec.extend_from_slice(&(hs.len() as u16).to_be_bytes());
        rec.extend_from_slice(&hs);
        rec
    }

    #[test]
    fn sni_bulunur() {
        let r = client_hello("Gateway.Discord.gg");
        let s = parse_sni(&r).unwrap();
        assert_eq!(s.host, "gateway.discord.gg");
        assert_eq!(&r[s.start..s.start + s.len], b"Gateway.Discord.gg");
    }

    #[test]
    fn bozuk_girdide_cokmez() {
        let r = client_hello("discord.com");
        for n in 0..r.len() {
            let _ = parse_sni(&r[..n]);
            let _ = split_records(&r[..n]);
        }
        let mut x = r.clone();
        for i in 5..x.len() {
            x[i] = 0xff;
            let _ = parse_sni(&x);
            let _ = split_records(&x);
        }
        assert_eq!(parse_sni(b"GET / HTTP/1.1\r\n"), None);
    }

    #[test]
    fn parcalar_birlesince_ayni_yuk() {
        let r = client_hello("cdn.discordapp.com");
        let parts = split_records(&r).unwrap();
        assert!(parts.len() >= 3);
        let mut joined = Vec::new();
        for p in &parts {
            assert_eq!(p[0], 0x16);
            let n = u16::from_be_bytes([p[3], p[4]]) as usize;
            assert_eq!(n, p.len() - 5);
            joined.extend_from_slice(&p[5..]);
        }
        assert_eq!(joined, r[5..]);
        // Hiçbir parça site adının tamamını içermez
        for p in &parts {
            assert!(!p.windows(18).any(|w| w == b"cdn.discordapp.com"));
        }
    }

    #[test]
    fn ekli_baytlar_korunur() {
        let mut r = client_hello("discord.com");
        r.extend_from_slice(b"ek");
        let parts = split_records(&r).unwrap();
        assert!(parts.last().unwrap().ends_with(b"ek"));
    }
}
