//! `manifest.json` compatible con el formato de extensiones de Mornye/SpotiFLAC,
//! limitado a lo que Glass Music admite: metadatos y letras.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const METADATA: &str = "metadata_provider";
pub const LYRICS: &str = "lyrics_provider";
const SUPPORTED_TYPES: &[&str] = &[METADATA, LYRICS];
const MAX_MANIFEST_BYTES: usize = 256 * 1024;
const MAX_NETWORK_ENTRIES: usize = 32;
const MAX_SETTINGS: usize = 32;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub id: String,
    pub display_name: String,
    pub version: String,
    pub description: String,
    pub author: String,
    pub homepage: String,
    pub types: Vec<String>,
    pub network: Vec<String>,
    pub storage: bool,
    pub settings: Vec<Setting>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Setting {
    pub key: String,
    #[serde(default)]
    pub label: String,
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub default: Value,
    #[serde(default)]
    pub secret: bool,
    #[serde(default)]
    pub options: Vec<Value>,
}

impl Manifest {
    pub fn provides(&self, kind: &str) -> bool {
        self.types.iter().any(|t| t == kind)
    }
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && !id.starts_with('.')
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

fn text(obj: &Map<String, Value>, key: &str, max: usize) -> String {
    obj.get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim().chars().take(max).collect())
        .unwrap_or_default()
}

/// Valida un patrón de red: `dominio.tld` o `*.dominio.tld`. Rechaza IPs y nombres locales.
pub fn valid_host_pattern(pattern: &str) -> bool {
    let host = pattern.strip_prefix("*.").unwrap_or(pattern);
    let labels: Vec<&str> = host.split('.').collect();
    labels.len() >= 2
        && host.len() <= 253
        && labels.iter().all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        })
        // Una etiqueta final numérica indica una dirección IP, no un dominio.
        && !labels.last().unwrap().chars().all(|c| c.is_ascii_digit())
        && !matches!(*labels.last().unwrap(), "localhost" | "local" | "internal" | "lan" | "home")
}

pub fn parse(source: &str) -> Result<Manifest, String> {
    if source.len() > MAX_MANIFEST_BYTES {
        return Err("manifest.json supera 256 KB.".into());
    }
    let raw: Value = serde_json::from_str(source.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("manifest.json no es JSON válido: {e}"))?;
    let obj = raw
        .as_object()
        .ok_or("manifest.json debe contener un objeto.")?;

    let id = text(obj, "name", 64);
    if !valid_id(&id) {
        return Err("El campo «name» debe ser un identificador en minúsculas con letras, números, «.», «_» o «-».".into());
    }
    let version = text(obj, "version", 40);
    if version.is_empty() {
        return Err(format!("«{id}» no declara «version»."));
    }

    let types: Vec<String> = match obj.get("type") {
        Some(Value::String(s)) => vec![s.trim().to_string()],
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(|s| s.trim().to_string())
            .collect(),
        _ => Vec::new(),
    };
    if types.is_empty() {
        return Err(format!("«{id}» no declara su tipo («type»)."));
    }
    let unsupported: Vec<&str> = types
        .iter()
        .map(String::as_str)
        .filter(|t| !SUPPORTED_TYPES.contains(t))
        .collect();
    if !unsupported.is_empty() {
        return Err(format!(
            "Glass Music solo admite extensiones de metadatos y letras. «{id}» también declara: {}.",
            unsupported.join(", ")
        ));
    }
    if obj.contains_key("signedSession") {
        return Err(format!(
            "«{id}» necesita sesiones firmadas con un servidor externo; Glass Music no las admite."
        ));
    }
    if let Some(features) = obj.get("requiredRuntimeFeatures").and_then(Value::as_array) {
        if !features.is_empty() {
            let names: Vec<&str> = features.iter().filter_map(Value::as_str).collect();
            return Err(format!(
                "«{id}» requiere funciones del motor de Mornye que Glass Music no implementa: {}.",
                names.join(", ")
            ));
        }
    }

    let permissions = obj.get("permissions").and_then(Value::as_object);
    if permissions
        .and_then(|p| p.get("file"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Err(format!(
            "«{id}» pide acceso a archivos; Glass Music no lo concede a las extensiones."
        ));
    }
    let storage = permissions
        .and_then(|p| p.get("storage"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut network = Vec::new();
    if let Some(list) = permissions
        .and_then(|p| p.get("network"))
        .and_then(Value::as_array)
    {
        for entry in list {
            let pattern = entry
                .as_str()
                .unwrap_or_default()
                .trim()
                .trim_end_matches('.')
                .to_ascii_lowercase();
            if !valid_host_pattern(&pattern) {
                return Err(format!(
                    "«{id}» declara un permiso de red no admitido: «{}». Solo se permiten dominios públicos, no IPs ni redes locales.",
                    entry.as_str().unwrap_or("?")
                ));
            }
            if !network.contains(&pattern) {
                network.push(pattern);
            }
        }
    }
    if network.len() > MAX_NETWORK_ENTRIES {
        return Err(format!(
            "«{id}» declara más de {MAX_NETWORK_ENTRIES} dominios."
        ));
    }

    let mut settings: Vec<Setting> = Vec::new();
    if let Some(list) = obj.get("settings").and_then(Value::as_array) {
        for item in list.iter().take(MAX_SETTINGS) {
            let mut setting: Setting = serde_json::from_value(item.clone())
                .map_err(|e| format!("Ajuste inválido en «{id}»: {e}"))?;
            setting.key = setting.key.trim().to_string();
            if setting.key.is_empty() || setting.key.len() > 64 {
                return Err(format!("«{id}» declara un ajuste sin clave válida."));
            }
            if settings.iter().any(|s| s.key == setting.key) {
                continue;
            }
            if setting.label.is_empty() {
                setting.label = setting.key.clone();
            }
            settings.push(setting);
        }
    }

    let display_name = Some(text(obj, "displayName", 80))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| id.clone());
    Ok(Manifest {
        display_name,
        version,
        description: text(obj, "description", 500),
        author: text(obj, "author", 120),
        homepage: text(obj, "homepage", 300),
        types,
        network,
        storage,
        settings,
        id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_metadata_extension() {
        let m = parse(
            r#"{"name":"genie-music","displayName":"Genie","version":"2.0.7","type":["metadata_provider"],
               "permissions":{"network":["www.genie.co.kr","*.genie.co.kr"],"storage":false},
               "settings":[{"key":"region","type":"string","default":"KR"}]}"#,
        )
        .unwrap();
        assert_eq!(m.id, "genie-music");
        assert!(m.provides(METADATA));
        assert_eq!(m.network, vec!["www.genie.co.kr", "*.genie.co.kr"]);
        assert_eq!(m.settings[0].label, "region");
    }

    #[test]
    fn rejects_download_signed_session_file_and_local_hosts() {
        let base = |extra: &str| {
            format!(r#"{{"name":"x","version":"1","type":["metadata_provider"]{extra}}}"#)
        };
        assert!(parse(&base(r#","signedSession":{}"#)).is_err());
        assert!(parse(&base(r#","permissions":{"file":true}"#)).is_err());
        assert!(parse(&base(r#","permissions":{"network":["127.0.0.1"]}"#)).is_err());
        assert!(parse(&base(r#","permissions":{"network":["localhost"]}"#)).is_err());
        assert!(parse(&base(
            r#","requiredRuntimeFeatures":["downloadSegments@1"]"#
        ))
        .is_err());
        let download = r#"{"name":"tidal-web","version":"1","type":["metadata_provider","download_provider"]}"#;
        assert!(parse(download).unwrap_err().contains("download_provider"));
        assert!(parse(r#"{"name":"Mayus","version":"1","type":"metadata_provider"}"#).is_err());
    }

    #[test]
    fn host_patterns() {
        assert!(valid_host_pattern("api.deezer.com"));
        assert!(valid_host_pattern("*.scdn.co"));
        assert!(!valid_host_pattern("*"));
        assert!(!valid_host_pattern("com"));
        assert!(!valid_host_pattern("192.168.1.10"));
        assert!(!valid_host_pattern("router.lan"));
        assert!(!valid_host_pattern("http://evil.com"));
    }
}
