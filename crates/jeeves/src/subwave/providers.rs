use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

/// Only fixed endpoints constructed from validated identifiers reach the network client.
pub(super) fn apple(identity: &str, country: &str) -> Option<Metadata> {
    let (kind, id) = identity.split_once('/')?;
    let country = [("country", country), ("id", id)];
    parse_apple(&apple_json("lookup", &country)?, kind, id.parse().ok()?)
}

static APPLE_LAST_REQUEST: Mutex<Option<Instant>> = Mutex::new(None);

fn apple_json(method: &str, query: &[(&str, &str)]) -> Option<Value> {
    {
        let mut last = APPLE_LAST_REQUEST.lock().unwrap();
        let now = Instant::now();
        if last.is_some_and(|last| now.duration_since(last) < Duration::from_secs(4)) {
            return None;
        }
        *last = Some(now);
    }
    let endpoint = match method {
        "lookup" => "https://itunes.apple.com/lookup",
        "search" => "https://itunes.apple.com/search",
        _ => return None,
    };
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(5)))
            .max_redirects(0)
            .build(),
    );
    let request = query
        .iter()
        .fold(agent.get(endpoint), |request, (key, value)| {
            request.query(key, value)
        });
    let mut response = request.call().ok()?;
    let body = response
        .body_mut()
        .with_config()
        .limit(128 * 1024)
        .read_to_string()
        .ok()?;
    serde_json::from_str(&body).ok()
}

pub(super) fn search(
    query: &str,
    country: &str,
    limit: i64,
) -> Option<Vec<(String, String, String)>> {
    let limit = limit.clamp(1, 6).to_string();
    let value = apple_json(
        "search",
        &[
            ("entity", "song"),
            ("media", "music"),
            ("term", query),
            ("country", country),
            ("limit", &limit),
        ],
    )?;
    let rows = value
        .get("results")?
        .as_array()?
        .iter()
        .filter_map(|item| {
            if item.get("kind")?.as_str()? != "song" {
                return None;
            }
            let track = item.get("trackId")?.as_u64()?;
            let release = item.get("collectionId")?.as_u64()?;
            let url = format!("https://music.apple.com/{country}/album/track/{release}?i={track}");
            let link = super::links::normalize(&url)?;
            Some((
                field(item, "trackName")?,
                field(item, "artistName")?,
                link.url,
            ))
        })
        .collect();
    Some(rows)
}

#[derive(Debug, Clone)]
pub(crate) struct Metadata {
    pub title: String,
    pub artist: String,
    pub release: Option<(String, String)>,
    pub genre: Option<String>,
    pub released: Option<String>,
    pub duration: Option<u64>,
}

fn field(item: &Value, key: &str) -> Option<String> {
    let cleaned = item
        .get(key)?
        .as_str()?
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(*c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(100)
        .collect::<String>();
    let cleaned = cleaned.trim();
    (!cleaned.is_empty()).then(|| cleaned.to_owned())
}

fn parse_apple(json: &Value, kind: &str, id: u64) -> Option<Metadata> {
    let item = json
        .get("results")?
        .as_array()?
        .iter()
        .find(|item| match kind {
            "track" => {
                item.get("kind").and_then(Value::as_str) == Some("song")
                    && item.get("trackId").and_then(Value::as_u64) == Some(id)
            }
            "album" => {
                item.get("collectionType").and_then(Value::as_str) == Some("Album")
                    && item.get("collectionId").and_then(Value::as_u64) == Some(id)
            }
            _ => false,
        })?;
    Some(Metadata {
        title: field(
            item,
            if kind == "track" {
                "trackName"
            } else {
                "collectionName"
            },
        )?,
        artist: field(item, "artistName")?,
        release: item
            .get("collectionId")
            .and_then(Value::as_u64)
            .zip(field(item, "collectionName"))
            .map(|(id, title)| (format!("apple:{id}"), title)),
        genre: field(item, "primaryGenreName"),
        released: field(item, "releaseDate"),
        duration: item
            .get("trackTimeMillis")
            .and_then(Value::as_u64)
            .map(|ms| ms.div_ceil(1000)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn apple_requires_exact_song_id_and_sanitizes_provider_fields() {
        let fixture = json!({"results": [
            {"kind": "podcast", "trackId": 42},
            {"kind": "song", "trackId": 42, "trackName": "A\nSong", "artistName": "Artist",
             "collectionId": 123, "collectionName": "Album", "trackTimeMillis": 172123}
        ]});
        let metadata = parse_apple(&fixture, "track", 42).unwrap();
        assert_eq!(metadata.title, "ASong");
        assert_eq!(metadata.duration, Some(173));
        assert_eq!(metadata.release.unwrap().0, "apple:123");
        assert!(parse_apple(&fixture, "track", 123).is_none());
    }
}
