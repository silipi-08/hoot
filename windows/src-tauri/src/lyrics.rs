//! Synced LRC lyrics lookup via LRCLIB (`lrclib.net`), cached in memory.

use std::collections::VecDeque;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

const CACHE_CAP: usize = 32;
const LRCLIB_TIMEOUT: Duration = Duration::from_secs(5);
const USER_AGENT: &str = concat!("Hoot/", env!("CARGO_PKG_VERSION"));

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct LyricLine {
    pub time: f64,
    pub text: String,
}

#[derive(Deserialize)]
struct LrclibRecord {
    #[serde(rename = "syncedLyrics")]
    synced_lyrics: Option<String>,
}

static CACHE: LazyLock<Mutex<VecDeque<(String, Vec<LyricLine>)>>> =
    LazyLock::new(|| Mutex::new(VecDeque::new()));

fn cache_key(title: &str, artist: &str, album: &str) -> String {
    format!(
        "{}|{}|{}",
        title.trim().to_ascii_lowercase(),
        artist.trim().to_ascii_lowercase(),
        album.trim().to_ascii_lowercase()
    )
}

fn cache_get(key: &str) -> Option<Vec<LyricLine>> {
    let cache = CACHE.lock().unwrap();
    cache.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
}

fn cache_put(key: String, lines: Vec<LyricLine>) {
    let mut cache = CACHE.lock().unwrap();
    if let Some(pos) = cache.iter().position(|(k, _)| k == &key) {
        cache.remove(pos);
    }
    cache.push_back((key, lines));
    while cache.len() > CACHE_CAP {
        cache.pop_front();
    }
}

fn parse_timestamp(tag: &str) -> Option<f64> {
    let (mins_str, rest) = tag.split_once(':')?;
    let mins: f64 = mins_str.trim().parse().ok()?;
    if mins < 0.0 {
        return None;
    }
    let secs: f64 = rest.trim().parse().ok()?;
    if !secs.is_finite() || secs < 0.0 || secs >= 60.0 {
        return None;
    }
    Some(mins * 60.0 + secs)
}

/// Parses standard LRC timestamps (`[mm:ss]`, `[mm:ss.xx]`, `[mm:ss.xxx]`),
/// supporting multiple timestamps per line and sorting chronologically.
pub fn parse_lrc(lrc: &str) -> Vec<LyricLine> {
    let mut out = Vec::new();
    for raw_line in lrc.lines() {
        let mut rest = raw_line.trim();
        let mut times = Vec::new();
        while let Some(after_open) = rest.strip_prefix('[') {
            let Some((tag, after_close)) = after_open.split_once(']') else {
                break;
            };
            if let Some(t) = parse_timestamp(tag) {
                times.push(t);
                rest = after_close.trim_start();
            } else {
                // Metadata tag like [ar:...] or [ti:...] — skip whole line if nothing follows
                rest = after_close.trim_start();
            }
        }
        let text = rest.trim();
        if text.is_empty() || times.is_empty() {
            continue;
        }
        for time in times {
            out.push(LyricLine {
                time,
                text: text.to_string(),
            });
        }
    }
    out.sort_by(|a, b| a.time.total_cmp(&b.time));
    out
}

async fn fetch_lrclib(title: &str, artist: &str, album: &str, duration: f64) -> Vec<LyricLine> {
    let Ok(client) = reqwest::Client::builder()
        .timeout(LRCLIB_TIMEOUT)
        .user_agent(USER_AGENT)
        .build()
    else {
        return Vec::new();
    };

    let mut params: Vec<(&str, String)> = vec![("track_name", title.trim().to_string())];
    if !artist.trim().is_empty() {
        params.push(("artist_name", artist.trim().to_string()));
    }
    if !album.trim().is_empty() {
        params.push(("album_name", album.trim().to_string()));
    }
    if duration.is_finite() && duration > 0.0 {
        params.push(("duration", duration.round().to_string()));
    }

    if let Ok(resp) = client.get("https://lrclib.net/api/get").query(&params).send().await {
        if resp.status().is_success() {
            if let Ok(rec) = resp.json::<LrclibRecord>().await {
                if let Some(lrc) = rec.synced_lyrics.as_deref() {
                    let lines = parse_lrc(lrc);
                    if !lines.is_empty() {
                        return lines;
                    }
                }
            }
        }
    }

    let mut search_params = vec![("track_name", title.trim().to_string())];
    if !artist.trim().is_empty() {
        search_params.push(("artist_name", artist.trim().to_string()));
    }
    if let Ok(resp) = client
        .get("https://lrclib.net/api/search")
        .query(&search_params)
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(list) = resp.json::<Vec<LrclibRecord>>().await {
                for rec in list {
                    if let Some(lrc) = rec.synced_lyrics.as_deref() {
                        let lines = parse_lrc(lrc);
                        if !lines.is_empty() {
                            return lines;
                        }
                    }
                }
            }
        }
    }

    Vec::new()
}

/// Returns synced LRC lines for the current track from LRCLIB (or empty if none).
#[tauri::command]
pub async fn spotify_lyrics(
    title: String,
    artist: String,
    album: String,
    duration: f64,
) -> Vec<LyricLine> {
    if title.trim().is_empty() {
        return Vec::new();
    }
    let key = cache_key(&title, &artist, &album);
    if let Some(cached) = cache_get(&key) {
        return cached;
    }
    let lines = fetch_lrclib(&title, &artist, &album, duration).await;
    cache_put(key, lines.clone());
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_timestamps_multi_tags_and_sorts() {
        let sample = "\
[ar:Daft Punk]
[00:10.50][00:40.00] Around the world
[00:05.125] First line
[00:15]   
[00:20] Simple second
";
        let lines = parse_lrc(sample);
        assert_eq!(
            lines,
            vec![
                LyricLine { time: 5.125, text: "First line".into() },
                LyricLine { time: 10.5, text: "Around the world".into() },
                LyricLine { time: 20.0, text: "Simple second".into() },
                LyricLine { time: 40.0, text: "Around the world".into() },
            ]
        );
    }

    #[test]
    fn skips_invalid_timestamps_and_empty_lines() {
        assert_eq!(parse_lrc("[99:99.00] bad\nplain text\n[01:02.5]  ok  "), vec![
            LyricLine { time: 62.5, text: "ok".into() }
        ]);
    }
}
