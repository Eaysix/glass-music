//! Convierte las respuestas de las extensiones (formato Mornye/SpotiFLAC y variantes)
//! en candidatos que Glass Music muestra antes de aplicar nada.

use serde::Serialize;
use serde_json::Value;

const MAX_RESULTS: usize = 25;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetadataCandidate {
    pub provider_id: String,
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    /// Segundos; 0 si se desconoce.
    pub duration: f64,
    pub cover_url: Option<String>,
    pub release_date: String,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub isrc: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricsCandidate {
    pub provider_id: String,
    pub title: String,
    pub artist: String,
    pub synced: Option<String>,
    pub plain: Option<String>,
    pub instrumental: bool,
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        Value::Object(o) => o.get("name").map(text).unwrap_or_default(),
        Value::Array(items) => items
            .iter()
            .map(text)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        _ => String::new(),
    }
}

fn first(item: &Value, keys: &[&str]) -> String {
    keys.iter()
        .map(|k| text(&item[*k]))
        .find(|s| !s.is_empty())
        .map(|s| s.chars().take(500).collect())
        .unwrap_or_default()
}

fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .filter(|n: &f64| n.is_finite() && *n > 0.0)
}

fn cover(item: &Value) -> Option<String> {
    let mut candidates = vec![
        item["cover_url"].clone(),
        item["coverUrl"].clone(),
        item["cover"].clone(),
        item["artwork"].clone(),
        item["image"].clone(),
        item["thumbnail"].clone(),
        item["images"].clone(),
        item["album"]["cover_url"].clone(),
    ];
    if let Some(list) = item["images"].as_array() {
        candidates.extend(list.iter().map(|i| {
            if i.is_object() {
                i["url"].clone()
            } else {
                i.clone()
            }
        }));
    }
    candidates
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .find(|s| s.starts_with("https://") && s.len() <= 2_000)
        .map(String::from)
}

fn list(value: &Value) -> Vec<&Value> {
    if let Some(items) = value.as_array() {
        return items.iter().collect();
    }
    for key in ["tracks", "items", "results", "data"] {
        match &value[key] {
            Value::Array(items) => return items.iter().collect(),
            Value::Object(_) if value[key]["items"].is_array() => {
                return value[key]["items"].as_array().unwrap().iter().collect()
            }
            _ => {}
        }
    }
    Vec::new()
}

pub fn metadata(value: &Value, provider: &str) -> Vec<MetadataCandidate> {
    let single = value.is_object()
        && (value.get("name").is_some() || value.get("title").is_some())
        && list(value).is_empty();
    let items = if single { vec![value] } else { list(value) };
    items
        .into_iter()
        .filter(|item| item.is_object())
        .filter_map(|item| {
            let title = first(item, &["name", "title", "track_name", "trackName"]);
            if title.is_empty() {
                return None;
            }
            let duration = number(&item["duration_ms"])
                .or_else(|| number(&item["durationMs"]))
                .map(|ms| ms / 1000.0)
                .or_else(|| number(&item["duration_sec"]).or_else(|| number(&item["duration"])))
                .unwrap_or(0.0);
            let album = if item["album"].is_object() {
                text(&item["album"]["name"])
            } else {
                first(item, &["album_name", "albumName", "album"])
            };
            Some(MetadataCandidate {
                provider_id: provider.to_string(),
                id: first(item, &["id", "spotify_id", "track_id"]),
                artist: first(item, &["artists", "artist", "artist_name", "artistName"]),
                album_artist: first(item, &["album_artist", "albumArtist"]),
                cover_url: cover(item),
                release_date: first(item, &["release_date", "releaseDate", "date", "year"]),
                track_number: number(&item["track_number"])
                    .or_else(|| number(&item["trackNumber"]))
                    .map(|n| n as u32),
                disc_number: number(&item["disc_number"])
                    .or_else(|| number(&item["discNumber"]))
                    .map(|n| n as u32),
                isrc: first(item, &["isrc"]),
                title,
                album,
                duration,
            })
        })
        .take(MAX_RESULTS)
        .collect()
}

fn time(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .filter(|n: &f64| n.is_finite() && *n >= 0.0)
}

fn lrc_time(ms: f64) -> String {
    let total = (ms / 10.0).round() as u64;
    format!(
        "[{:02}:{:02}.{:02}]",
        total / 6000,
        (total / 100) % 60,
        total % 100
    )
}

fn looks_synced(text: &str) -> bool {
    text.lines()
        .filter(|l| l.trim_start().starts_with('['))
        .take(3)
        .any(|l| {
            let b = l.trim_start().as_bytes();
            b.len() > 6 && b[1].is_ascii_digit() && b[2].is_ascii_digit() && b[3] == b':'
        })
}

fn clean(text: Option<String>) -> Option<String> {
    text.map(|s| {
        s.replace("\r\n", "\n")
            .trim()
            .chars()
            .take(200_000)
            .collect::<String>()
    })
    .filter(|s| !s.is_empty())
}

pub fn lyrics(value: &Value, provider: &str, title: &str, artist: &str) -> Option<LyricsCandidate> {
    let (mut synced, mut plain, mut instrumental) = (None, None, false);
    match value {
        Value::String(s) if looks_synced(s) => synced = Some(s.clone()),
        Value::String(s) => plain = Some(s.clone()),
        Value::Object(_) => {
            instrumental = value["instrumental"].as_bool().unwrap_or(false);
            synced = ["syncedLyrics", "synced_lyrics", "lrc", "synced"]
                .iter()
                .find_map(|k| value[*k].as_str().map(String::from));
            plain = ["plainLyrics", "plain_lyrics", "lyrics", "text", "plain"]
                .iter()
                .find_map(|k| value[*k].as_str().map(String::from));
            if let Some(p) = plain
                .clone()
                .filter(|p| synced.is_none() && looks_synced(p))
            {
                synced = Some(p);
                plain = None;
            }
            if synced.is_none() {
                if let Some(lines) = value["lines"].as_array() {
                    let built: Vec<String> = lines
                        .iter()
                        .filter_map(|l| {
                            let words = first(l, &["words", "text", "line"]);
                            let ms = time(&l["startTimeMs"])
                                .or_else(|| time(&l["start_time_ms"]))
                                .or_else(|| time(&l["time"]).map(|s| s * 1000.0));
                            ms.map(|ms| format!("{} {words}", lrc_time(ms)))
                        })
                        .collect();
                    if !built.is_empty() {
                        synced = Some(built.join("\n"));
                    }
                }
            }
        }
        _ => return None,
    }
    let (synced, plain) = (clean(synced), clean(plain));
    if synced.is_none() && plain.is_none() && !instrumental {
        return None;
    }
    Some(LyricsCandidate {
        provider_id: provider.into(),
        title: Some(first(value, &["title", "trackName", "name"]))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| title.into()),
        artist: Some(first(value, &["artist", "artistName", "artists"]))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| artist.into()),
        synced,
        plain,
        instrumental,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_mornye_track_shape() {
        let v = json!({"tracks":[{"id":"1","name":"Song","artists":"A, B","album_name":"Al",
            "duration_ms":201000,"cover_url":"https://i.scdn.co/x.jpg","release_date":"2020-01-01",
            "track_number":3,"isrc":"US123"}], "total": 1});
        let r = metadata(&v, "spotify-web");
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].title, "Song");
        assert_eq!(r[0].artist, "A, B");
        assert_eq!(r[0].duration, 201.0);
        assert_eq!(r[0].track_number, Some(3));
        assert_eq!(r[0].cover_url.as_deref(), Some("https://i.scdn.co/x.jpg"));
    }

    #[test]
    fn reads_arrays_objects_and_rejects_insecure_covers() {
        let v = json!([{"title":"T","artist":[{"name":"X"},{"name":"Y"}],"album":{"name":"Z"},
            "duration":180,"cover":"http://insecure/x.jpg"}, {"nothing":true}]);
        let r = metadata(&v, "p");
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].artist, "X, Y");
        assert_eq!(r[0].album, "Z");
        assert_eq!(r[0].duration, 180.0);
        assert_eq!(r[0].cover_url, None);
    }

    #[test]
    fn lyrics_variants() {
        let synced = lyrics(&json!("[00:01.00] hola\n[00:02.00] mundo"), "p", "t", "a").unwrap();
        assert!(synced.synced.is_some() && synced.plain.is_none());
        let plain = lyrics(&json!({"plainLyrics":"hola\nmundo"}), "p", "t", "a").unwrap();
        assert_eq!(plain.plain.as_deref(), Some("hola\nmundo"));
        let lines = lyrics(&json!({"lines":[{"startTimeMs":1500,"words":"uno"},{"startTimeMs":62000,"words":"dos"}]}), "p", "t", "a").unwrap();
        assert_eq!(
            lines.synced.as_deref(),
            Some("[00:01.50] uno\n[01:02.00] dos")
        );
        assert!(lyrics(&json!({}), "p", "t", "a").is_none());
        assert!(lyrics(&Value::Null, "p", "t", "a").is_none());
    }
}
