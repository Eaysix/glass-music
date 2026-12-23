//! Talks to a model already running on this PC. Loopback only: nothing leaves the computer.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    time::Duration,
};
type Result<T> = std::result::Result<T, String>;
// Default local ports. All of them offer the same OpenAI-compatible routes.
const SERVERS: [(u16, &str); 5] = [
    (11434, "Ollama"),
    (1234, "LM Studio"),
    (8080, "llama.cpp"),
    (1337, "Jan"),
    (5001, "KoboldCpp"),
];
const LIMIT: u64 = 4 * 1024 * 1024;
#[derive(Serialize, Deserialize)]
pub struct LocalAI {
    port: u16,
    program: String,
    model: String,
}
fn request(port: u16, method: &str, path: &str, body: &str, wait: Duration) -> Result<String> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_millis(600))
        .map_err(|_| "El programa de tu IA local no responde.".to_string())?;
    let fail = |_| "Tu IA local tardó demasiado o cerró la conexión.".to_string();
    stream.set_read_timeout(Some(wait)).map_err(fail)?;
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .map_err(fail)?;
    // HTTP/1.0 makes the server close the connection at the end of the answer.
    let head = format!("{method} {path} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nAccept: application/json\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    stream.write_all(head.as_bytes()).map_err(fail)?;
    stream.write_all(body.as_bytes()).map_err(fail)?;
    let mut raw = Vec::new();
    stream.take(LIMIT).read_to_end(&mut raw).map_err(fail)?;
    parse(&raw)
}
fn parse(raw: &[u8]) -> Result<String> {
    let invalid = || "Tu IA local respondió algo inesperado.".to_string();
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(invalid)?;
    let head = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .ok_or_else(invalid)?;
    let mut body = &raw[split + 4..];
    let mut joined = Vec::new();
    if head
        .lines()
        .any(|line| line.starts_with("transfer-encoding:") && line.contains("chunked"))
    {
        loop {
            let end = body
                .windows(2)
                .position(|w| w == b"\r\n")
                .ok_or_else(invalid)?;
            let size = std::str::from_utf8(&body[..end])
                .ok()
                .and_then(|line| line.split(';').next())
                .and_then(|size| usize::from_str_radix(size.trim(), 16).ok())
                .ok_or_else(invalid)?;
            if size == 0 {
                break;
            }
            let from = end + 2;
            let to = from.checked_add(size).ok_or_else(invalid)?;
            joined.extend_from_slice(body.get(from..to).ok_or_else(invalid)?);
            body = body.get(to + 2..).ok_or_else(invalid)?;
        }
        body = &joined;
    }
    if !(200..300).contains(&status) {
        let detail: String = String::from_utf8_lossy(body).chars().take(200).collect();
        return Err(format!(
            "Tu IA local respondió con error {status}. {detail}"
        ));
    }
    String::from_utf8(body.to_vec()).map_err(|_| invalid())
}
fn gemma(models: &Value) -> Option<String> {
    models["data"]
        .as_array()?
        .iter()
        .filter_map(|model| model["id"].as_str())
        .find(|id| id.to_lowercase().contains("gemma") && !id.to_lowercase().contains("embed"))
        .map(str::to_owned)
}
#[tauri::command]
pub async fn ai_find() -> Result<Option<LocalAI>> {
    tauri::async_runtime::spawn_blocking(|| {
        SERVERS.iter().find_map(|(port, program)| {
            let body = request(*port, "GET", "/v1/models", "", Duration::from_secs(3)).ok()?;
            let model = gemma(&serde_json::from_str(&body).ok()?)?;
            Some(LocalAI {
                port: *port,
                program: (*program).into(),
                model,
            })
        })
    })
    .await
    .map_err(|e| e.to_string())
}
#[tauri::command]
pub async fn ai_ask(ai: LocalAI, system: String, user: String, schema: Value) -> Result<String> {
    if !SERVERS.iter().any(|(port, _)| *port == ai.port) {
        return Err("Puerto de IA local no permitido.".into());
    }
    if system.len() + user.len() > 100_000 {
        return Err("Demasiado texto para una sola consulta.".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let mut body = json!({
            "model": ai.model,
            "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}],
            "temperature": 0,
            "stream": false,
            "response_format": {"type": "json_schema", "json_schema": {"name": "songs", "strict": true, "schema": schema}},
        });
        if ai.port == 11434 {
            body["reasoning_effort"] = json!("none");
        }
        // The first answer can take minutes while the model loads into memory.
        let answer = request(
            ai.port,
            "POST",
            "/v1/chat/completions",
            &body.to_string(),
            Duration::from_secs(300),
        )?;
        let answer: Value = serde_json::from_str(&answer).map_err(|e| e.to_string())?;
        answer["choices"][0]["message"]["content"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "Tu IA local no devolvió texto.".into())
    })
    .await
    .map_err(|e| e.to_string())?
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    #[test]
    fn talks_to_a_local_server_and_reads_both_body_formats() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut seen = Vec::new();
            let mut buffer = [0u8; 1024];
            while !seen.ends_with(b"{\"a\":1}") {
                let count = stream.read(&mut buffer).unwrap();
                seen.extend_from_slice(&buffer[..count]);
            }
            stream
                .write_all(
                    b"HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n{\"ok\":true}",
                )
                .unwrap();
            String::from_utf8(seen).unwrap()
        });
        let wait = Duration::from_secs(5);
        let body = request(port, "POST", "/v1/x", "{\"a\":1}", wait).unwrap();
        assert_eq!(body, "{\"ok\":true}");
        assert!(server
            .join()
            .unwrap()
            .starts_with("POST /v1/x HTTP/1.0\r\n"));
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n";
        assert_eq!(parse(chunked).unwrap(), "abcde");
        assert!(parse(b"HTTP/1.1 500 Error\r\n\r\nmal").is_err());
        assert!(parse(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nff\r\nabc").is_err());
        assert!(parse(b"basura").is_err());
    }
    #[test]
    fn chooses_gemma_and_ignores_embedding_models() {
        let models =
            json!({"data": [{"id": "llama3"}, {"id": "embeddinggemma"}, {"id": "gemma4:e4b"}]});
        assert_eq!(gemma(&models).as_deref(), Some("gemma4:e4b"));
        assert_eq!(gemma(&json!({"data": []})), None);
    }
}
