//! Lectura e instalación de paquetes: un ZIP o una carpeta con `manifest.json` e `index.js`.

use crate::manifest::{self, Manifest};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_ARCHIVE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 8 * 1024 * 1024;
const MAX_INDEX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_OTHER_BYTES: u64 = 1024 * 1024;
const ALLOWED: &[&str] = &[
    "manifest.json",
    "index.js",
    "icon.png",
    "icon.jpg",
    "icon.jpeg",
    "icon.webp",
    "license",
    "license.md",
    "license.txt",
    "copying",
    "copying.lesser",
    "notice",
    "notice.md",
    "readme.md",
    "readme.txt",
];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub manifest: Manifest,
    /// SHA-256 del ZIP o, para una carpeta, de sus archivos admitidos.
    pub sha256: String,
    pub source: String,
    pub files: Vec<String>,
    pub ignored: Vec<String>,
}

pub struct Package {
    pub preview: Preview,
    files: Vec<(String, Vec<u8>)>,
}

fn limit_for(name: &str) -> u64 {
    if name == "index.js" {
        MAX_INDEX_BYTES
    } else {
        MAX_OTHER_BYTES
    }
}

fn finish(
    files: Vec<(String, Vec<u8>)>,
    ignored: Vec<String>,
    sha256: String,
    source: &str,
) -> Result<Package, String> {
    let get = |n: &str| files.iter().find(|(name, _)| name == n).map(|(_, b)| b);
    let manifest_bytes =
        get("manifest.json").ok_or("El paquete no tiene manifest.json en la raíz.")?;
    get("index.js").ok_or("El paquete no tiene index.js en la raíz.")?;
    let text = std::str::from_utf8(manifest_bytes).map_err(|_| "manifest.json no es UTF-8.")?;
    let manifest = manifest::parse(text)?;
    std::str::from_utf8(get("index.js").unwrap()).map_err(|_| "index.js no es UTF-8.")?;
    let mut names: Vec<String> = files.iter().map(|(n, _)| n.clone()).collect();
    names.sort();
    Ok(Package {
        preview: Preview {
            manifest,
            sha256,
            source: source.into(),
            files: names,
            ignored,
        },
        files,
    })
}

fn read_zip(path: &Path) -> Result<Package, String> {
    let bytes = fs::read(path).map_err(|e| format!("No se pudo leer el ZIP: {e}"))?;
    if bytes.len() as u64 > MAX_ARCHIVE_BYTES {
        return Err("El ZIP supera 32 MB.".into());
    }
    let sha256 = hex::encode(Sha256::digest(&bytes));
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|e| format!("El archivo no es un ZIP válido: {e}"))?;
    // Admite el manifiesto en la raíz o dentro de una única carpeta superior.
    let names: Vec<String> = (0..archive.len())
        .filter_map(|i| {
            archive
                .by_index(i)
                .ok()
                .and_then(|f| f.enclosed_name())
                .map(|p| p.to_string_lossy().replace('\\', "/"))
        })
        .collect();
    let prefix = if names
        .iter()
        .any(|n| n.eq_ignore_ascii_case("manifest.json"))
    {
        String::new()
    } else {
        names
            .iter()
            .find_map(|n| {
                n.strip_suffix("/manifest.json")
                    .filter(|p| !p.contains('/'))
                    .map(|p| format!("{p}/"))
            })
            .unwrap_or_default()
    };
    let (mut files, mut ignored, mut total) = (Vec::new(), Vec::new(), 0u64);
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| e.to_string())?;
        if entry.is_dir() {
            continue;
        }
        let Some(name) = entry
            .enclosed_name()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
        else {
            ignored.push(entry.name().to_string());
            continue;
        };
        let Some(relative) = name.strip_prefix(&prefix) else {
            ignored.push(name);
            continue;
        };
        let lower = relative.to_ascii_lowercase();
        if relative.contains('/') || !ALLOWED.contains(&lower.as_str()) {
            ignored.push(relative.to_string());
            continue;
        }
        let limit = limit_for(&lower);
        if entry.size() > limit {
            return Err(format!("{relative} supera el tamaño permitido."));
        }
        let mut data = Vec::new();
        entry
            .take(limit + 1)
            .read_to_end(&mut data)
            .map_err(|e| e.to_string())?;
        if data.len() as u64 > limit {
            return Err(format!("{relative} supera el tamaño permitido."));
        }
        total += data.len() as u64;
        if total > MAX_TOTAL_BYTES {
            return Err("El contenido del paquete supera 8 MB.".into());
        }
        if !files.iter().any(|(n, _)| *n == lower) {
            files.push((lower, data));
        }
    }
    finish(files, ignored, sha256, "zip")
}

fn read_folder(path: &Path) -> Result<Package, String> {
    let (mut files, mut ignored, mut total) = (Vec::new(), Vec::new(), 0u64);
    let entries = fs::read_dir(path).map_err(|e| format!("No se pudo leer la carpeta: {e}"))?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let lower = name.to_ascii_lowercase();
        let meta = fs::symlink_metadata(entry.path()).map_err(|e| e.to_string())?;
        if !meta.is_file() || !ALLOWED.contains(&lower.as_str()) {
            ignored.push(name);
            continue;
        }
        if meta.len() > limit_for(&lower) {
            return Err(format!("{name} supera el tamaño permitido."));
        }
        let data = fs::read(entry.path()).map_err(|e| e.to_string())?;
        total += data.len() as u64;
        if total > MAX_TOTAL_BYTES {
            return Err("El contenido de la carpeta supera 8 MB.".into());
        }
        files.push((lower, data));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut hasher = Sha256::new();
    for (name, data) in &files {
        hasher.update(name.as_bytes());
        hasher.update([0]);
        hasher.update((data.len() as u64).to_le_bytes());
        hasher.update(data);
    }
    ignored.sort();
    finish(files, ignored, hex::encode(hasher.finalize()), "folder")
}

pub fn read(path: &Path) -> Result<Package, String> {
    let meta = fs::metadata(path).map_err(|e| format!("No se encontró el paquete: {e}"))?;
    if meta.is_dir() {
        read_folder(path)
    } else {
        read_zip(path)
    }
}

/// Instala en `<root>/<id>`, reemplazando una versión anterior de forma atómica.
pub fn install(root: &Path, path: &Path, expected_sha256: &str) -> Result<Manifest, String> {
    let package = read(path)?;
    if !package
        .preview
        .sha256
        .eq_ignore_ascii_case(expected_sha256.trim())
    {
        return Err(
            "El paquete cambió desde que lo revisaste. Vuelve a abrirlo antes de instalar.".into(),
        );
    }
    let id = package.preview.manifest.id.clone();
    fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let staging: PathBuf = root.join(format!(".staging-{id}-{stamp}"));
    fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
    let written = (|| -> Result<(), String> {
        for (name, data) in &package.files {
            fs::write(staging.join(name), data).map_err(|e| e.to_string())?;
        }
        fs::write(staging.join(".sha256"), &package.preview.sha256).map_err(|e| e.to_string())
    })();
    if let Err(e) = written {
        let _ = fs::remove_dir_all(&staging);
        return Err(e);
    }
    let target = root.join(&id);
    let old = root.join(format!(".old-{id}-{stamp}"));
    if target.exists() {
        fs::rename(&target, &old).map_err(|e| {
            let _ = fs::remove_dir_all(&staging);
            format!("No se pudo reemplazar la versión instalada: {e}")
        })?;
    }
    if let Err(e) = fs::rename(&staging, &target) {
        if old.exists() {
            let _ = fs::rename(&old, &target);
        }
        let _ = fs::remove_dir_all(&staging);
        return Err(format!("No se pudo instalar la extensión: {e}"));
    }
    let _ = fs::remove_dir_all(&old);
    Ok(package.preview.manifest)
}
