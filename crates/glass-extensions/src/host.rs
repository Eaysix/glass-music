//! Operaciones nativas que el preludio JavaScript expone a las extensiones.
//! Cada operación recibe y devuelve JSON; no hay acceso a archivos ni a procesos.

use crate::manifest::Manifest;
use crate::policy::{check_url, public_ip, NetworkPolicy};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use hmac::{Hmac, Mac};
use serde::Serialize;
use serde_json::{json, Map, Value};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read},
    net::{SocketAddr, ToSocketAddrs},
    path::PathBuf,
    time::{Duration, Instant},
};

const MAX_REQUESTS: usize = 48;
const MAX_REDIRECTS: usize = 5;
const MAX_REQUEST_BODY: usize = 2 * 1024 * 1024;
const MAX_LOGS: usize = 400;
const MAX_LOG_CHARS: usize = 2_000;
const MAX_STORAGE_BYTES: usize = 1024 * 1024;
const BLOCKED_HEADERS: &[&str] = &[
    "host",
    "cookie",
    "content-length",
    "connection",
    "transfer-encoding",
];

#[derive(Debug, Clone, Serialize)]
pub struct LogEntry {
    pub level: String,
    pub message: String,
}

pub struct HostState {
    manifest: Manifest,
    policy: NetworkPolicy,
    agent: ureq::Agent,
    storage_file: Option<PathBuf>,
    storage: Option<Map<String, Value>>,
    pub logs: Vec<LogEntry>,
    pub deadline: Instant,
    pub max_response_bytes: usize,
    requests: usize,
}

fn bytes_of(value: &Value) -> Result<Vec<u8>, String> {
    match value {
        Value::String(s) => Ok(s.as_bytes().to_vec()),
        Value::Array(items) => items
            .iter()
            .map(|v| {
                v.as_u64()
                    .filter(|n| *n <= 255)
                    .map(|n| n as u8)
                    .ok_or_else(|| "Se esperaban bytes (0-255).".to_string())
            })
            .collect(),
        Value::Null => Ok(Vec::new()),
        _ => Err("Se esperaba texto o bytes.".into()),
    }
}

fn encode(bytes: Vec<u8>, output: &str) -> Value {
    match output {
        "base64" => json!(B64.encode(bytes)),
        "bytes" => json!(bytes),
        _ => json!(hex::encode(bytes)),
    }
}

impl HostState {
    pub fn new(
        manifest: Manifest,
        storage_file: Option<PathBuf>,
        policy: NetworkPolicy,
        timeout: Duration,
        max_response_bytes: usize,
    ) -> Self {
        let allow_local = policy.allow_loopback_http;
        let resolver = move |netloc: &str| -> io::Result<Vec<SocketAddr>> {
            let addrs: Vec<SocketAddr> = netloc
                .to_socket_addrs()?
                .filter(|a| public_ip(a.ip()) || (allow_local && a.ip().is_loopback()))
                .collect();
            if addrs.is_empty() {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "el dominio apunta a una red local o no existe",
                ))
            } else {
                Ok(addrs)
            }
        };
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(Duration::from_secs(8))
            .resolver(resolver)
            .user_agent("GlassMusic-Extensions/1")
            .build();
        Self {
            manifest,
            policy,
            agent,
            storage_file,
            storage: None,
            logs: Vec::new(),
            deadline: Instant::now() + timeout,
            max_response_bytes,
            requests: 0,
        }
    }

    pub fn call(&mut self, op: &str, args: Value) -> Result<Value, String> {
        match op {
            "http" => self.http(&args),
            "log" => {
                if self.logs.len() < MAX_LOGS {
                    self.logs.push(LogEntry {
                        level: args["level"]
                            .as_str()
                            .unwrap_or("info")
                            .chars()
                            .take(8)
                            .collect(),
                        message: args["message"]
                            .as_str()
                            .unwrap_or_default()
                            .chars()
                            .take(MAX_LOG_CHARS)
                            .collect(),
                    });
                }
                Ok(Value::Null)
            }
            "storage.get" => {
                let key = args["key"].as_str().unwrap_or_default().to_string();
                Ok(self.storage()?.get(&key).cloned().unwrap_or(Value::Null))
            }
            "storage.set" => {
                let key = args["key"].as_str().unwrap_or_default().to_string();
                if key.is_empty() || key.len() > 200 {
                    return Err("Clave de almacenamiento inválida.".into());
                }
                self.storage()?.insert(key, args["value"].clone());
                self.save_storage()?;
                Ok(json!(true))
            }
            "storage.remove" => {
                let key = args["key"].as_str().unwrap_or_default().to_string();
                let removed = self.storage()?.remove(&key).is_some();
                if removed {
                    self.save_storage()?;
                }
                Ok(json!(removed))
            }
            "hash" => hash(&args),
            "sleep" => {
                let ms = args["ms"].as_u64().unwrap_or(0).min(5_000);
                let wait = Duration::from_millis(ms)
                    .min(self.deadline.saturating_duration_since(Instant::now()));
                std::thread::sleep(wait);
                Ok(Value::Null)
            }
            _ => Err(format!("Operación no disponible: {op}")),
        }
    }

    fn storage(&mut self) -> Result<&mut Map<String, Value>, String> {
        let Some(path) = &self.storage_file else {
            return Err("La extensión no declaró permiso de almacenamiento.".into());
        };
        if self.storage.is_none() {
            let loaded = fs::read_to_string(path)
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            self.storage = Some(loaded);
        }
        Ok(self.storage.as_mut().unwrap())
    }

    fn save_storage(&mut self) -> Result<(), String> {
        let (Some(path), Some(map)) = (&self.storage_file, &self.storage) else {
            return Ok(());
        };
        let text = serde_json::to_string(map).map_err(|e| e.to_string())?;
        if text.len() > MAX_STORAGE_BYTES {
            return Err("El almacenamiento de la extensión supera 1 MB.".into());
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, text).map_err(|e| e.to_string())?;
        fs::rename(&tmp, path).map_err(|e| e.to_string())
    }

    fn http(&mut self, args: &Value) -> Result<Value, String> {
        self.requests += 1;
        if self.requests > MAX_REQUESTS {
            return Err(format!(
                "La extensión superó {MAX_REQUESTS} peticiones en una sola acción."
            ));
        }
        let mut url = args["url"].as_str().unwrap_or_default().to_string();
        let mut method = args["method"]
            .as_str()
            .unwrap_or("GET")
            .to_ascii_uppercase();
        if !matches!(
            method.as_str(),
            "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD"
        ) {
            return Err(format!("Método HTTP no permitido: {method}"));
        }
        let mut body = match (&args["bodyBase64"], &args["body"]) {
            (Value::String(b), _) => Some(B64.decode(b).map_err(|_| "Cuerpo base64 inválido.")?),
            (_, Value::String(s)) => Some(s.as_bytes().to_vec()),
            _ => None,
        };
        if body.as_ref().is_some_and(|b| b.len() > MAX_REQUEST_BODY) {
            return Err("El cuerpo de la petición supera 2 MB.".into());
        }
        let headers: Vec<(String, String)> = args["headers"]
            .as_object()
            .map(|h| {
                h.iter()
                    .filter_map(|(k, v)| {
                        let value = match v {
                            Value::String(s) => s.clone(),
                            Value::Number(n) => n.to_string(),
                            Value::Bool(b) => b.to_string(),
                            _ => return None,
                        };
                        let name = k.trim();
                        (!name.is_empty()
                            && !BLOCKED_HEADERS.contains(&name.to_ascii_lowercase().as_str())
                            && !value.contains(['\r', '\n']))
                        .then(|| (name.to_string(), value))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let binary = args["binary"].as_bool().unwrap_or(false);

        for _ in 0..=MAX_REDIRECTS {
            let parsed = check_url(&url, &self.manifest.network, &self.policy)?;
            let remaining = self.deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("La extensión superó el tiempo máximo.".into());
            }
            let mut request = self
                .agent
                .request(&method, parsed.as_str())
                .timeout(remaining.min(Duration::from_secs(20)));
            for (name, value) in &headers {
                request = request.set(name, value);
            }
            let result = match &body {
                Some(bytes) if method != "GET" && method != "HEAD" => request.send_bytes(bytes),
                _ => request.call(),
            };
            let response = match result {
                Ok(r) => r,
                Err(ureq::Error::Status(_, r)) => r,
                Err(ureq::Error::Transport(e)) => {
                    return Ok(json!({"statusCode": 0, "status": 0, "ok": false,
                        "error": e.to_string(), "headers": {}, "body": "", "url": url}))
                }
            };
            let status = response.status();
            if (300..400).contains(&status) && status != 304 {
                if let Some(location) = response.header("location") {
                    url = parsed
                        .join(location)
                        .map_err(|_| "Redirección inválida.")?
                        .to_string();
                    if status == 303 || ((status == 301 || status == 302) && method == "POST") {
                        method = "GET".into();
                        body = None;
                    }
                    continue;
                }
            }
            let mut response_headers = Map::new();
            for name in response.headers_names() {
                if let Some(value) = response.header(&name) {
                    response_headers.insert(name.to_ascii_lowercase(), json!(value));
                }
            }
            let mut bytes = Vec::new();
            response
                .into_reader()
                .take(self.max_response_bytes as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| format!("No se pudo leer la respuesta: {e}"))?;
            if bytes.len() > self.max_response_bytes {
                return Err(format!(
                    "La respuesta supera {} MB.",
                    self.max_response_bytes / (1024 * 1024)
                ));
            }
            let mut out = json!({
                "statusCode": status,
                "status": status,
                "ok": (200..300).contains(&status),
                "url": url,
                "headers": response_headers,
                "body": String::from_utf8_lossy(&bytes),
            });
            if binary {
                out["bodyBase64"] = json!(B64.encode(&bytes));
            }
            return Ok(out);
        }
        Err("Demasiadas redirecciones.".into())
    }

    /// Descarga binaria para portadas, con los mismos permisos de red.
    pub fn download(&mut self, url: &str) -> Result<Vec<u8>, String> {
        let response = self.http(&json!({"url": url, "binary": true}))?;
        if response["ok"] != json!(true) {
            return Err(match response["error"].as_str() {
                Some(e) => format!("No se pudo descargar la portada: {e}"),
                None => format!(
                    "No se pudo descargar la portada (HTTP {}).",
                    response["statusCode"]
                ),
            });
        }
        B64.decode(response["bodyBase64"].as_str().unwrap_or_default())
            .map_err(|e| e.to_string())
    }
}

fn hash(args: &Value) -> Result<Value, String> {
    let data = bytes_of(&args["data"])?;
    let output = args["output"].as_str().unwrap_or("hex");
    let alg = args["alg"].as_str().unwrap_or_default();
    let digest = match (&args["key"], alg) {
        (Value::Null, "sha256") => Sha256::digest(&data).to_vec(),
        (Value::Null, "sha1") => Sha1::digest(&data).to_vec(),
        (Value::Null, "md5") => md5::Md5::digest(&data).to_vec(),
        (key, "sha256") => {
            let mut mac =
                Hmac::<Sha256>::new_from_slice(&bytes_of(key)?).map_err(|e| e.to_string())?;
            mac.update(&data);
            mac.finalize().into_bytes().to_vec()
        }
        (key, "sha1") => {
            let mut mac =
                Hmac::<Sha1>::new_from_slice(&bytes_of(key)?).map_err(|e| e.to_string())?;
            mac.update(&data);
            mac.finalize().into_bytes().to_vec()
        }
        _ => return Err(format!("Algoritmo no disponible: {alg}")),
    };
    Ok(encode(digest, output))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_match_known_vectors() {
        let v = hash(&json!({"alg":"sha256","data":"abc"})).unwrap();
        assert_eq!(
            v,
            json!("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
        let v = hash(&json!({"alg":"md5","data":""})).unwrap();
        assert_eq!(v, json!("d41d8cd98f00b204e9800998ecf8427e"));
        let v = hash(
            &json!({"alg":"sha1","key":"key","data":"The quick brown fox jumps over the lazy dog"}),
        )
        .unwrap();
        assert_eq!(v, json!("de7c9b85b8b78aa6bc8a7a36f70a90701c9db4d9"));
        let v = hash(&json!({"alg":"sha256","data":[97,98,99],"output":"bytes"})).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 32);
    }
}
