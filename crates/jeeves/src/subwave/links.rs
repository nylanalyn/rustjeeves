use std::collections::HashSet;

use url::Url;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Link {
    pub provider: &'static str,
    pub identity: String,
    pub original: String,
    pub url: String,
    pub kind: &'static str,
}

pub(super) fn extract(text: &str, limit: usize) -> Vec<Link> {
    let mut seen = HashSet::new();
    text.split_whitespace()
        .take(128)
        .filter_map(|token| normalize(token.trim_matches(|ch: char| "<>[](){}\"',.!".contains(ch))))
        .filter(|link| seen.insert((link.provider, link.identity.clone())))
        .take(limit)
        .collect()
}

fn safe_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment.len() <= 150
        && segment
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
}

pub(super) fn normalize(original: &str) -> Option<Link> {
    if original.len() > 768 || original.chars().any(char::is_control) {
        return None;
    }
    let mut url = Url::parse(original).ok()?;
    if !matches!(url.scheme(), "https" | "http")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let host = url.host_str()?.to_owned();
    let segments = url
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    let query = |key| {
        url.query_pairs()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.into_owned())
    };
    let (provider, identity, kind, canonical) = match host.as_str() {
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" | "youtu.be" => {
            let id = match segments.as_slice() {
                [id] if host == "youtu.be" => (*id).to_string(),
                ["watch"] => query("v")?,
                ["shorts" | "live" | "embed", id] => (*id).to_string(),
                _ => return None,
            };
            if id.len() != 11 || !safe_segment(&id) {
                return None;
            }
            (
                "youtube",
                id.clone(),
                "video",
                format!("https://www.youtube.com/watch?v={id}"),
            )
        }
        "open.spotify.com" => {
            let (kind, id) = match segments.as_slice() {
                [kind @ ("track" | "album"), id] => (*kind, *id),
                [locale, kind @ ("track" | "album"), id]
                    if locale.strip_prefix("intl-").is_some_and(safe_segment) =>
                {
                    (*kind, *id)
                }
                _ => return None,
            };
            if id.len() != 22 || !id.bytes().all(|c| c.is_ascii_alphanumeric()) {
                return None;
            }
            (
                "spotify",
                format!("{kind}/{id}"),
                kind,
                format!("https://open.spotify.com/{kind}/{id}"),
            )
        }
        "music.apple.com" => {
            let [country, path_kind @ ("album" | "song"), slug, album] = segments.as_slice() else {
                return None;
            };
            if country.len() != 2
                || !country.bytes().all(|c| c.is_ascii_alphabetic())
                || !numeric(album)
                || slug.len() > 150
            {
                return None;
            }
            let base = format!("https://music.apple.com/{country}/{path_kind}/{slug}/{album}");
            if *path_kind == "song" {
                ("apple", format!("track/{album}"), "track", base)
            } else {
                match query("i") {
                    Some(track) if numeric(&track) => (
                        "apple",
                        format!("track/{track}"),
                        "track",
                        format!("{base}?i={track}"),
                    ),
                    None => ("apple", format!("album/{album}"), "album", base),
                    _ => return None,
                }
            }
        }
        "deezer.com" | "www.deezer.com" => {
            let (kind, id) = match segments.as_slice() {
                [kind @ ("track" | "album"), id] | [_, kind @ ("track" | "album"), id] => {
                    (*kind, *id)
                }
                _ => return None,
            };
            if !numeric(id) {
                return None;
            }
            (
                "deezer",
                format!("{kind}/{id}"),
                kind,
                format!("https://www.deezer.com/{kind}/{id}"),
            )
        }
        "soundcloud.com" | "www.soundcloud.com" => {
            let [artist, track] = segments.as_slice() else {
                return None;
            };
            if query("secret_token").is_some()
                || !safe_segment(artist)
                || !safe_segment(track)
                || matches!(
                    *track,
                    "tracks" | "sets" | "albums" | "reposts" | "likes" | "popular-tracks"
                )
                || matches!(
                    *artist,
                    "discover" | "search" | "charts" | "you" | "terms" | "pages"
                )
            {
                return None;
            }
            let path = format!("{artist}/{track}");
            (
                "soundcloud",
                path.clone(),
                "track",
                format!("https://soundcloud.com/{path}"),
            )
        }
        _ if host.strip_suffix(".bandcamp.com").is_some_and(safe_segment) => {
            let [kind @ ("track" | "album"), slug] = segments.as_slice() else {
                return None;
            };
            if !safe_segment(slug) {
                return None;
            }
            let canonical = format!("https://{host}/{kind}/{slug}");
            ("bandcamp", canonical.clone(), *kind, canonical)
        }
        _ => return None,
    };
    let kind = match kind {
        "album" => "album",
        "video" => "video",
        _ => "track",
    };
    // Never retain fragments. Most share parameters are stripped from the playable URL.
    url.set_fragment(None);
    Some(Link {
        provider,
        identity,
        original: url.into(),
        url: canonical,
        kind,
    })
}

fn numeric(value: &str) -> bool {
    !value.is_empty() && value.len() <= 18 && value.bytes().all(|c| c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_are_deduplicated_within_a_message() {
        let links = extract(
            "(https://youtu.be/dQw4w9WgXcQ?si=track), https://music.youtube.com/watch?v=dQw4w9WgXcQ&list=ignored",
            4,
        );
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].url, "https://www.youtube.com/watch?v=dQw4w9WgXcQ");
        assert!(links[0].original.contains("?si=track"));
    }

    #[test]
    fn preserves_required_ids_and_excludes_playlists_and_unsafe_hosts() {
        let apple = normalize("https://music.apple.com/gb/album/song/123?i=456&uo=4").unwrap();
        assert_eq!(apple.identity, "track/456");
        assert!(apple.url.ends_with("123?i=456"));
        assert_eq!(
            normalize("https://band.bandcamp.com/album/record")
                .unwrap()
                .kind,
            "album"
        );
        for url in [
            "https://www.youtube.com.evil.example/watch?v=dQw4w9WgXcQ",
            "https://user@youtu.be/dQw4w9WgXcQ",
            "https://youtu.be:3000/dQw4w9WgXcQ",
            "https://www.youtube.com/playlist?list=ABC",
            "https://soundcloud.com/artist/sets/mix",
            "https://foo.bar.bandcamp.com/track/name",
            "https://bandcamp.com/track/name",
        ] {
            assert!(normalize(url).is_none(), "{url}");
        }
    }
}
