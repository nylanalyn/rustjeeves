//! In-memory buffer of recent channel lines, shared by all modules through the `recent_lines`
//! host function.
//!
//! Several modules need "what was said here in the last few minutes" (bare `!tr`, `s///`
//! corrections). Keeping a copy in each module's KV cost a SQLite write per module per chat line;
//! the host already sees every line, so it keeps one bounded buffer instead. It is deliberately
//! volatile: nothing is persisted, lines older than [`MAX_AGE_SECS`] are dropped, and data erasure
//! purges a subject's lines immediately.

use jeeves_abi::{GameHighlight, RecentLine, RecentLinesRequest};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

/// Lines kept per channel.
pub const MAX_LINES_PER_CHANNEL: usize = 100;
/// Oldest line kept, in seconds.
pub const MAX_AGE_SECS: i64 = 3 * 60 * 60;
/// Channels tracked at once; the least recently active is dropped beyond this.
const MAX_CHANNELS: usize = 1_000;
/// Longest text stored for one line.
const MAX_TEXT_CHARS: usize = 500;

pub type SharedRecentLines = Arc<RecentLines>;

struct StoredHighlight {
    server: String,
    channel: String,
    timestamp: i64,
    highlight: GameHighlight,
}

#[derive(Default)]
pub struct RecentLines {
    channels: Mutex<HashMap<(String, String), VecDeque<RecentLine>>>,
    highlights: Mutex<VecDeque<StoredHighlight>>,
}

impl RecentLines {
    pub fn shared() -> SharedRecentLines {
        Arc::new(Self::default())
    }

    /// Volatile highlights: at most 512 globally, 32 per channel/source, expiring after three hours.
    pub fn exchange_highlight(
        &self,
        server: &str,
        channel: &str,
        highlight: GameHighlight,
        now: i64,
        sample: bool,
    ) -> Vec<GameHighlight> {
        let source = highlight.content.module();
        let mut entries = self.highlights.lock().unwrap();
        entries.retain(|entry| now.saturating_sub(entry.timestamp) <= MAX_AGE_SECS);
        let matching = |entry: &StoredHighlight| {
            entry.server == server
                && entry.channel == channel
                && entry.highlight.content.module() == source
        };
        if entries.iter().filter(|entry| matching(entry)).count() >= 32 {
            if let Some(index) = entries.iter().position(matching) {
                entries.remove(index);
            }
        }
        while entries.len() >= 512 {
            entries.pop_front();
        }
        let result = if sample {
            entries
                .iter()
                .filter(|entry| {
                    entry.server == server
                        && entry.channel == channel
                        && entry.highlight.content.module() != source
                })
                .map(|entry| entry.highlight.clone())
                .collect()
        } else {
            Vec::new()
        };
        entries.push_back(StoredHighlight {
            server: server.into(),
            channel: channel.into(),
            timestamp: now,
            highlight,
        });
        result
    }

    pub fn purge_highlight_module(&self, module: &str) {
        self.highlights
            .lock()
            .unwrap()
            .retain(|entry| entry.highlight.content.module() != module);
    }

    /// Record one channel line. `channel` should already be the canonical spelling.
    pub fn record(&self, server: &str, channel: &str, mut line: RecentLine) {
        line.text = line
            .text
            .chars()
            .filter(|character| !character.is_control())
            .take(MAX_TEXT_CHARS)
            .collect();
        let mut channels = self.channels.lock().unwrap();
        let key = (server.to_string(), channel.to_string());
        if !channels.contains_key(&key) && channels.len() >= MAX_CHANNELS {
            if let Some(stalest) = channels
                .iter()
                .min_by_key(|(_, lines)| lines.back().map_or(i64::MIN, |line| line.timestamp))
                .map(|(key, _)| key.clone())
            {
                channels.remove(&stalest);
            }
        }
        let lines = channels.entry(key).or_default();
        let cutoff = line.timestamp.saturating_sub(MAX_AGE_SECS);
        while lines.front().is_some_and(|old| old.timestamp < cutoff) {
            lines.pop_front();
        }
        if lines.len() >= MAX_LINES_PER_CHANNEL {
            lines.pop_front();
        }
        lines.push_back(line);
    }

    /// The newest matching lines, oldest first.
    pub fn query(&self, request: &RecentLinesRequest, now: i64) -> Vec<RecentLine> {
        let max_age = request.max_age_seconds.clamp(0, MAX_AGE_SECS);
        let limit = request.limit.min(MAX_LINES_PER_CHANNEL);
        let channels = self.channels.lock().unwrap();
        let Some(lines) = channels.get(&(request.server.clone(), request.channel.clone())) else {
            return Vec::new();
        };
        let mut selected = lines
            .iter()
            .rev()
            .filter(|line| now.saturating_sub(line.timestamp) <= max_age)
            .filter(|line| !request.exclude_commands || !line.is_command)
            .filter(|line| {
                request
                    .user_id
                    .as_deref()
                    .is_none_or(|user_id| line.user_id == user_id)
            })
            .take(limit)
            .cloned()
            .collect::<Vec<_>>();
        selected.reverse();
        selected
    }

    /// Erasure: drop every buffered line from this profile (by id, or by a legacy nick alias).
    pub fn purge(&self, server: &str, profile_id: &str, nicks: &[String]) {
        self.highlights
            .lock()
            .unwrap()
            .retain(|entry| entry.server != server || entry.highlight.profile_id != profile_id);
        let mut channels = self.channels.lock().unwrap();
        for ((line_server, _), lines) in channels.iter_mut() {
            if line_server != server {
                continue;
            }
            lines.retain(|line| {
                line.user_id != profile_id
                    && !nicks
                        .iter()
                        .any(|nick| nick.eq_ignore_ascii_case(&line.nick))
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fish(id: &str) -> GameHighlight {
        GameHighlight {
            profile_id: id.into(),
            display_name: "styx".into(),
            content: jeeves_abi::GameHighlightContent::Fish {
                name: "small frog".into(),
                weight: 25.57,
            },
        }
    }
    fn photo(id: &str) -> GameHighlight {
        GameHighlight {
            profile_id: id.into(),
            display_name: "photographer".into(),
            content: jeeves_abi::GameHighlightContent::Photo {
                description:
                    "Danny DeVito and Jack Black disputing ownership of a rotisserie chicken".into(),
                headline: "POULTRY POWER STRUGGLE".into(),
                publication: "The Daily Outrage".into(),
            },
        }
    }
    #[test]
    fn highlights_are_channel_network_source_scoped_and_expire() {
        let recent = RecentLines::default();
        assert!(recent
            .exchange_highlight("net", "#a", fish("f"), 100, true)
            .is_empty());
        assert!(recent
            .exchange_highlight("other", "#a", photo("p"), 101, true)
            .is_empty());
        assert!(recent
            .exchange_highlight("net", "#b", photo("p"), 101, true)
            .is_empty());
        let got = recent.exchange_highlight("net", "#a", photo("p"), 101, true);
        assert_eq!(got, vec![fish("f")]);
        assert_eq!(
            recent.exchange_highlight("net", "#a", fish("f"), 102, true),
            vec![photo("p")]
        );
        assert!(recent
            .exchange_highlight("net", "#a", photo("p"), 103 + MAX_AGE_SECS, true)
            .is_empty());
    }
    #[test]
    fn highlight_buffers_are_bounded_and_privacy_purges_apply() {
        let recent = RecentLines::default();
        for _ in 0..100 {
            recent.exchange_highlight("net", "#a", fish("f"), 100, false);
        }
        assert_eq!(recent.highlights.lock().unwrap().len(), 32);
        recent.purge("net", "f", &[]);
        assert!(recent
            .exchange_highlight("net", "#a", photo("p"), 101, true)
            .is_empty());
        recent.purge_highlight_module("exposure");
        assert!(recent.highlights.lock().unwrap().is_empty());
        for n in 0..600 {
            recent.exchange_highlight("net", &format!("#{n}"), fish("f"), 100, false);
        }
        assert_eq!(recent.highlights.lock().unwrap().len(), 512);
        recent.purge("other", "f", &[]);
        assert_eq!(recent.highlights.lock().unwrap().len(), 512);
        recent.purge("net", "f", &[]);
        assert!(recent.highlights.lock().unwrap().is_empty());
    }

    fn line(user_id: &str, text: &str, timestamp: i64, is_command: bool) -> RecentLine {
        RecentLine {
            user_id: user_id.into(),
            nick: user_id.into(),
            display: user_id.into(),
            text: text.into(),
            timestamp,
            is_command,
        }
    }

    fn request(user_id: Option<&str>, limit: usize) -> RecentLinesRequest {
        RecentLinesRequest {
            server: "net".into(),
            channel: "#c".into(),
            limit,
            max_age_seconds: MAX_AGE_SECS,
            user_id: user_id.map(str::to_string),
            exclude_commands: true,
        }
    }

    #[test]
    fn keeps_recent_lines_bounded_and_filterable() {
        let recent = RecentLines::default();
        for index in 0..(MAX_LINES_PER_CHANNEL as i64 + 5) {
            recent.record(
                "net",
                "#c",
                line("a", &format!("line {index}"), 1_000 + index, false),
            );
        }
        recent.record("net", "#c", line("b", "!tr", 2_000, true));
        recent.record("net", "#c", line("b", "bonjour", 2_001, false));

        let all = recent.query(&request(None, 3), 2_001);
        assert_eq!(
            all.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
            ["line 103", "line 104", "bonjour"]
        );
        let mine = recent.query(&request(Some("b"), 10), 2_001);
        assert_eq!(mine.len(), 1, "commands are excluded");
        assert!(recent
            .query(&request(None, 10), 2_001 + MAX_AGE_SECS + 1)
            .is_empty());
    }

    #[test]
    fn purge_removes_a_subject_everywhere_on_that_network() {
        let recent = RecentLines::default();
        recent.record("net", "#c", line("a", "mine", 1, false));
        recent.record("net", "#d", line("legacy", "old nick", 1, false));
        recent.record("other", "#c", line("a", "other network", 1, false));
        recent.purge("net", "a", &["LEGACY".into()]);
        assert!(recent.query(&request(None, 10), 1).is_empty());
        let legacy_channel = RecentLinesRequest {
            channel: "#d".into(),
            ..request(None, 10)
        };
        assert!(recent.query(&legacy_channel, 1).is_empty());
        let other = RecentLinesRequest {
            server: "other".into(),
            ..request(None, 10)
        };
        assert_eq!(recent.query(&other, 1).len(), 1);
    }
}
