//! Kalıcı ayarlar: `<veri klasörü>/ayarlar.json`.
//! { "yontem": "kayit", "ek_alanlar": ["ornek.com"] }

use std::path::PathBuf;

use crate::desync::Method;

pub struct Settings {
    pub method: Method,
    /// Kullanıcının bilerek eklediği ek alan adları (varsayılan boş).
    pub extra_hosts: Vec<String>,
}

pub fn path() -> PathBuf {
    crate::app::data_dir().join("ayarlar.json")
}

fn read() -> serde_json::Value {
    std::fs::read_to_string(path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .filter(|v: &serde_json::Value| v.is_object())
        .unwrap_or_else(|| serde_json::json!({}))
}

pub fn load() -> Settings {
    let v = read();
    Settings {
        method: v["yontem"].as_str().and_then(Method::from_name).unwrap_or(Method::Record),
        extra_hosts: v["ek_alanlar"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str())
                    .map(|s| s.trim().trim_end_matches('.').to_ascii_lowercase())
                    .filter(|s| crate::dns::valid_hostname(s) && s.contains('.'))
                    .collect()
            })
            .unwrap_or_default(),
    }
}

pub fn save_method(m: Method) {
    let mut v = read();
    v["yontem"] = serde_json::Value::from(m.name());
    let _ = std::fs::create_dir_all(crate::app::data_dir());
    let _ = std::fs::write(path(), serde_json::to_string_pretty(&v).unwrap_or_default());
}
