//! DPI'yi aşma yöntemleri. Her yöntem, ClientHello'yu ayrı ayrı gönderilecek TCP
//! yazımlarına (parçalara) çevirir. Sunucunun gördüğü TLS akışı her yöntemde geçerlidir;
//! yalnızca DPI'nin site adını tek parçada görmesi engellenir.
//!
//! Operatörden operatöre hangi yöntemin işe yaradığı değişir. Tünel bir yöntem
//! kesilirse aynı bağlantıyı sıradaki yöntemle yeniden dener ve çalışanı hatırlar.

use crate::tls;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// ClientHello, site adının içinden 3 ayrı TLS kaydına bölünür.
    Record,
    /// Tek TLS kaydı korunur, TCP parçaları site adının içinden kesilir.
    Tcp,
    /// Kayıt bölme + her kaydın başlığı ayrı TCP parçalarına dağıtılır.
    RecordTcp,
}

impl Method {
    pub const ALL: [Method; 3] = [Method::Record, Method::Tcp, Method::RecordTcp];

    pub fn name(self) -> &'static str {
        match self {
            Method::Record => "kayit",
            Method::Tcp => "tcp",
            Method::RecordTcp => "kayit+tcp",
        }
    }

    pub fn from_name(s: &str) -> Option<Method> {
        Self::ALL.into_iter().find(|m| m.name() == s)
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|m| *m == self).unwrap_or(0)
    }

    /// Bu yöntemle başlayıp diğerlerine geçen deneme sırası.
    pub fn order_from(self) -> impl Iterator<Item = Method> {
        let i = self.index();
        (0..Self::ALL.len()).map(move |k| Self::ALL[(i + k) % Self::ALL.len()])
    }

    /// ClientHello'yu gönderilecek parçalara böler. Bölünemiyorsa tek parça döner.
    pub fn segments(self, hello: &[u8]) -> Vec<Vec<u8>> {
        let whole = || vec![hello.to_vec()];
        match self {
            Method::Record => tls::split_records(hello).unwrap_or_else(whole),
            Method::Tcp => match tls::parse_sni(hello) {
                Some(s) => cut(hello, &[s.start + 1, s.start + s.len / 2]),
                None => whole(),
            },
            Method::RecordTcp => match tls::split_records(hello) {
                Some(parts) => parts
                    .into_iter()
                    .flat_map(|p| {
                        let k = 2.min(p.len());
                        let (a, b) = p.split_at(k);
                        [a.to_vec(), b.to_vec()]
                    })
                    .filter(|p| !p.is_empty())
                    .collect(),
                None => whole(),
            },
        }
    }
}

fn cut(d: &[u8], points: &[usize]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut prev = 0;
    for &p in points.iter().chain(std::iter::once(&d.len())) {
        if p > prev && p <= d.len() {
            out.push(d[prev..p].to_vec());
            prev = p;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tls::tests::client_hello;

    #[test]
    fn hicbir_parca_adin_tamamini_icermez() {
        let host = b"gateway.discord.gg";
        let hello = client_hello("gateway.discord.gg");
        for m in Method::ALL {
            let segs = m.segments(&hello);
            assert!(segs.len() >= 3, "{m:?}");
            for s in &segs {
                assert!(!s.windows(host.len()).any(|w| w == host), "{m:?}");
            }
        }
    }

    #[test]
    fn akis_gecerli_kalir() {
        let hello = client_hello("discord.com");
        let tcp: Vec<u8> = Method::Tcp.segments(&hello).concat();
        assert_eq!(tcp, hello, "tcp yöntemi baytları değiştirmez");
        let rec: Vec<u8> = Method::Record.segments(&hello).concat();
        let rectcp: Vec<u8> = Method::RecordTcp.segments(&hello).concat();
        assert_eq!(rec, rectcp, "kayit+tcp aynı kayıtları gönderir");
        assert_eq!(rec, tls::split_records(&hello).unwrap().concat());
    }

    #[test]
    fn tls_olmayan_veri_tek_parca() {
        for m in Method::ALL {
            assert_eq!(m.segments(b"GET / HTTP/1.1\r\n\r\n").len(), 1);
        }
    }

    #[test]
    fn sira() {
        let o: Vec<_> = Method::Tcp.order_from().collect();
        assert_eq!(o, vec![Method::Tcp, Method::RecordTcp, Method::Record]);
        assert_eq!(Method::from_name("kayit+tcp"), Some(Method::RecordTcp));
    }
}
