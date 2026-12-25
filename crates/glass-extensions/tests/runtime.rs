use glass_extensions::{
    manifest,
    policy::NetworkPolicy,
    runtime::{Invocation, Limits},
    Manager, TrackQuery,
};
use serde_json::{json, Value};
use std::{
    io::{Read, Write},
    net::TcpListener,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

/// Servidor HTTP mínimo en 127.0.0.1 que responde a cada ruta con un JSON fijo.
fn serve(routes: Vec<(&'static str, u16, &'static str)>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut data = Vec::new();
            let mut buf = [0u8; 8192];
            // Lee las cabeceras y el cuerpo completo antes de responder.
            loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                data.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&data).to_string();
                if let Some(end) = text.find("\r\n\r\n") {
                    let length = text[..end]
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    if data.len() >= end + 4 + length {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let request = String::from_utf8_lossy(&data).to_string();
            let line = request.lines().next().unwrap_or_default().to_string();
            log.lock().unwrap().push(request.clone());
            let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
            let (status, body) = routes
                .iter()
                .find(|(p, _, _)| path.starts_with(p))
                .map(|(_, s, b)| (*s, b.to_string()))
                .unwrap_or((404, "{}".into()));
            let extra = if status == 302 {
                "Location: /final\r\n"
            } else {
                ""
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (base, seen)
}

fn test_manifest(extra_types: &str) -> manifest::Manifest {
    manifest::parse(&format!(
        r#"{{"name":"fake","version":"1.0.0","type":[{extra_types}],
            "permissions":{{"network":["api.example.com"],"storage":true}},
            "settings":[{{"key":"region","default":"MX"}}]}}"#
    ))
    .unwrap()
}

fn run(
    source: &str,
    method: &str,
    args: Vec<Value>,
    storage: Option<&Path>,
) -> Result<Option<Value>, String> {
    let manifest = test_manifest(r#""metadata_provider""#);
    Invocation {
        manifest: &manifest,
        source,
        settings: json!({"region": "MX"}),
        storage_file: storage.map(|p| p.join("storage.json")),
        policy: NetworkPolicy {
            allow_loopback_http: true,
        },
        limits: Limits {
            timeout: Duration::from_secs(5),
            ..Limits::default()
        },
    }
    .call(method, args)
    .map(|o| o.value)
}

#[test]
fn calls_methods_with_settings_and_helpers() {
    let source = r#"
        let region = null;
        registerExtension({
          initialize(config) { region = config.region; },
          searchTracks(q, limit) {
            const u = new URL("https://x.test/a?b=1");
            u.searchParams.set("q", q);
            return { tracks: [{ name: q, artists: region, duration_ms: limit * 1000,
              extra: [btoa("hi"), atob("aGk="), utils.sha256("abc").slice(0, 8),
                      Math.round(matching.compareStrings("Hello!", "hello") * 100),
                      new TextDecoder().decode(new TextEncoder().encode("ñ")), u.search] }] };
          }
        });"#;
    let value = run(
        source,
        "searchTracks",
        vec![json!("Canción"), json!(10)],
        None,
    )
    .unwrap()
    .unwrap();
    let track = &value["tracks"][0];
    assert_eq!(track["name"], "Canción");
    assert_eq!(track["artists"], "MX");
    assert_eq!(track["duration_ms"], 10000);
    assert_eq!(
        track["extra"],
        json!(["aGk=", "hi", "ba7816bf", 100, "ñ", "?b=1&q=Canci%C3%B3n"])
    );
}

#[test]
fn missing_methods_errors_and_async_are_reported() {
    let ok = "registerExtension({ getTrack() { return 1; } });";
    assert_eq!(run(ok, "searchTracks", vec![], None).unwrap(), None);
    let throws = "registerExtension({ getTrack() { throw new Error('falló aquí'); } });";
    assert!(run(throws, "getTrack", vec![], None)
        .unwrap_err()
        .contains("falló aquí"));
    let asynchronous = "registerExtension({ async getTrack() { return 1; } });";
    assert!(run(asynchronous, "getTrack", vec![], None)
        .unwrap_err()
        .contains("asíncronas"));
    assert!(run("syntax error (", "getTrack", vec![], None)
        .unwrap_err()
        .contains("Al cargar"));
    assert!(run("1 + 1", "getTrack", vec![], None)
        .unwrap_err()
        .contains("registerExtension"));
}

#[test]
fn infinite_loops_and_memory_bombs_are_stopped() {
    let manifest = test_manifest(r#""metadata_provider""#);
    let invoke = |source: &str| {
        Invocation {
            manifest: &manifest,
            source,
            settings: json!({}),
            storage_file: None,
            policy: NetworkPolicy::default(),
            limits: Limits {
                timeout: Duration::from_millis(500),
                memory_bytes: 16 * 1024 * 1024,
                ..Limits::default()
            },
        }
        .call("getTrack", vec![])
    };
    let started = std::time::Instant::now();
    let err = invoke("registerExtension({ getTrack() { for (;;) {} } });").unwrap_err();
    assert!(err.contains("tiempo"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(3));
    let err = invoke(
        "registerExtension({ getTrack() { const a = []; for (;;) a.push('x'.repeat(1e5)); } });",
    )
    .unwrap_err();
    assert!(!err.is_empty());
}

#[test]
fn network_is_limited_to_declared_hosts_and_https() {
    let source = r#"
        registerExtension({ getTrack(url) { const r = http.get(url, {}); return r.error || r.statusCode; } });"#;
    let manifest = test_manifest(r#""metadata_provider""#);
    let strict = |url: &str| {
        Invocation {
            manifest: &manifest,
            source,
            settings: json!({}),
            storage_file: None,
            policy: NetworkPolicy::default(),
            limits: Limits::default(),
        }
        .call("getTrack", vec![json!(url)])
    };
    assert!(strict("https://evil.example.org/")
        .unwrap_err()
        .contains("evil.example.org"));
    assert!(strict("http://api.example.com/")
        .unwrap_err()
        .contains("HTTPS"));
    assert!(strict("https://127.0.0.1/").unwrap_err().contains("IP"));
    assert!(strict("file:///C:/Windows/win.ini").is_err());
}

#[test]
fn http_roundtrip_redirects_and_headers() {
    let (base, seen) = serve(vec![
        ("/redirect", 302, ""),
        ("/final", 200, r#"{"ok":1}"#),
        ("/missing", 404, r#"{"e":1}"#),
    ]);
    let source = r#"
        registerExtension({ getTrack(base) {
          const a = http.get(base + "/redirect", { "X-Test": "1", Cookie: "secret=1" });
          const b = fetch(base + "/missing");
          const c = http.post(base + "/final", { hello: "mundo" }, { "Content-Type": "application/json" });
          return [a.statusCode, JSON.parse(a.body).ok, a.headers["content-type"], b.ok, b.status, c.statusCode];
        } });"#;
    let value = run(source, "getTrack", vec![json!(base)], None)
        .unwrap()
        .unwrap();
    assert_eq!(value, json!([200, 1, "application/json", false, 404, 200]));
    let requests = seen.lock().unwrap().join("\n").to_lowercase();
    assert!(requests.contains("x-test: 1"));
    assert!(
        !requests.contains("secret=1"),
        "Cookie headers must be dropped"
    );
    assert!(requests.contains(r#"{"hello":"mundo"}"#));
}

#[test]
fn storage_persists_between_calls() {
    let dir = tempfile::tempdir().unwrap();
    let source = r#"registerExtension({ getTrack() {
        const n = (storage.get("n") || 0) + 1; storage.set("n", n); return n; } });"#;
    assert_eq!(
        run(source, "getTrack", vec![], Some(dir.path())).unwrap(),
        Some(json!(1))
    );
    assert_eq!(
        run(source, "getTrack", vec![], Some(dir.path())).unwrap(),
        Some(json!(2))
    );
    let no_storage = run(source, "getTrack", vec![], None).unwrap_err();
    assert!(no_storage.contains("almacenamiento"));
}

fn write_extension(dir: &Path, id: &str, types: &str, source: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("manifest.json"),
        format!(r#"{{"name":"{id}","displayName":"{id}","version":"1.0.0","type":[{types}],
            "permissions":{{"network":["api.example.com"]}},"settings":[{{"key":"token","default":"abc"}}]}}"#),
    )
    .unwrap();
    std::fs::write(dir.join("index.js"), source).unwrap();
    std::fs::write(dir.join("evil.exe"), "MZ").unwrap();
}

#[test]
fn manager_installs_disabled_and_searches_enabled_providers() {
    let tmp = tempfile::tempdir().unwrap();
    let source_dir = tmp.path().join("src-ext");
    write_extension(
        &source_dir,
        "fake-meta",
        r#""metadata_provider","lyrics_provider""#,
        r#"registerExtension({
            searchTracks(q) { return { tracks: [
              { name: "Otra", artists: "X", duration_ms: 1000 },
              { name: "Luz", artists: "Ana", album_name: "Mar", duration_ms: 200000, cover_url: "https://api.example.com/c.jpg" } ] }; },
            fetchLyrics(title, artist) { return { syncedLyrics: "[00:01.00] " + title + " de " + artist }; }
        });"#,
    );
    let broken_dir = tmp.path().join("broken");
    write_extension(
        &broken_dir,
        "fake-broken",
        r#""metadata_provider""#,
        "registerExtension({ searchTracks() { throw new Error('caído'); } });",
    );

    let manager = Manager::new(tmp.path().join("extensions"), tmp.path().join("data"));
    let preview = manager.inspect(&source_dir).unwrap();
    assert_eq!(preview.manifest.id, "fake-meta");
    assert_eq!(preview.ignored, vec!["evil.exe"]);
    assert!(manager.install(&source_dir, "bad-hash").is_err());
    let installed = manager.install(&source_dir, &preview.sha256).unwrap();
    assert!(!installed.enabled, "new extensions start disabled");
    assert!(!tmp.path().join("extensions/fake-meta/evil.exe").exists());
    let broken = manager.inspect(&broken_dir).unwrap();
    manager.install(&broken_dir, &broken.sha256).unwrap();

    let query = TrackQuery {
        title: "Luz".into(),
        artist: "Ana".into(),
        album: String::new(),
        duration: 200.0,
    };
    assert!(manager
        .search_metadata(&query, None)
        .unwrap_err()
        .contains("activadas"));
    manager.set_enabled("fake-meta", true).unwrap();
    manager.set_enabled("fake-broken", true).unwrap();

    let search = manager.search_metadata(&query, None).unwrap();
    assert_eq!(search.results[0].title, "Luz", "best match first");
    assert_eq!(search.results[0].album, "Mar");
    assert_eq!(search.errors.len(), 1);
    assert_eq!(search.errors[0].provider_id, "fake-broken");

    let lyrics = manager.search_lyrics(&query, None).unwrap();
    assert_eq!(
        lyrics.results[0].synced.as_deref(),
        Some("[00:01.00] Luz de Ana")
    );

    let saved = manager
        .save_settings(
            "fake-meta",
            serde_json::from_value(json!({"token":"xyz","unknown":1})).unwrap(),
        )
        .unwrap();
    assert_eq!(saved.get("token"), Some(&json!("xyz")));
    assert!(saved.get("unknown").is_none());

    manager.remove("fake-meta").unwrap();
    assert!(!tmp.path().join("extensions/fake-meta").exists());
    assert_eq!(manager.list().extensions.len(), 1);
    assert!(manager.remove("../escape").is_err());
}

#[test]
fn zip_packages_with_top_folder_are_accepted() {
    let tmp = tempfile::tempdir().unwrap();
    let zip_path = tmp.path().join("ext.zip");
    {
        let file = std::fs::File::create(&zip_path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("genie/manifest.json", options).unwrap();
        zip.write_all(br#"{"name":"genie","version":"1","type":"metadata_provider"}"#)
            .unwrap();
        zip.start_file("genie/index.js", options).unwrap();
        zip.write_all(b"registerExtension({});").unwrap();
        zip.start_file("genie/../../escape.js", options).unwrap();
        zip.write_all(b"x").unwrap();
        zip.finish().unwrap();
    }
    let manager = Manager::new(tmp.path().join("extensions"), tmp.path().join("data"));
    let preview = manager.inspect(&zip_path).unwrap();
    assert_eq!(preview.files, vec!["index.js", "manifest.json"]);
    manager.install(&zip_path, &preview.sha256).unwrap();
    assert!(tmp.path().join("extensions/genie/index.js").exists());
    assert!(!tmp.path().join("escape.js").exists());
}
