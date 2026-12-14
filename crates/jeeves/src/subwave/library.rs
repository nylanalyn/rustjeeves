use anyhow::Result;
use chrono::{Datelike, Days, NaiveDate, TimeZone, Utc};
use jeeves_abi::{MessagePayload, Role, SubwaveLine};
use rusqlite::{params, Connection};

use super::{enabled, line, store, value, Request, Response};
use crate::db::DbHandle;
use crate::settings::SharedSettingRegistry;

pub(crate) struct Query {
    pub server: String,
    pub channel: Option<String>,
    pub since: i64,
    pub include_ai: bool,
    pub limit: i64,
    pub view: View,
    pub profile: Option<String>,
    pub argument: String,
    pub channel_policy: &'static str,
}

#[derive(Clone, Copy)]
pub(crate) enum View {
    Overview,
    Tracks,
    Artists,
    Albums,
    Genres,
    History,
    Search,
    Favorites,
    Discovery,
    Forgotten,
    Random,
    Recommend,
    Archaeology,
    Compatibility,
    Wrapped,
    Obscurity,
    Clock,
    DeepCuts,
    Anthem,
    Evangelism,
    Drift,
    RabbitHole,
}

pub(crate) struct Row {
    pub id: i64,
    pub label: String,
    pub url: String,
    pub channel: String,
    pub shares: i64,
    pub people: i64,
}

const ELIGIBLE: &str = "WITH eligible AS (
    SELECT s.*, l.recording_id, l.url, r.title, r.kind, r.genre, a.name AS artist, rel.title AS album
    FROM subwave_submissions s
    JOIN subwave_links l ON l.id=s.link_id
    JOIN subwave_recordings r ON r.id=l.recording_id
    LEFT JOIN subwave_artists a ON a.id=r.artist_id
    LEFT JOIN subwave_releases rel ON rel.id=r.release_id
    WHERE (?2 IS NULL OR (s.server=?1 AND s.channel_key=?2)) AND s.submitted_at>=?3
      AND (?4 OR s.source='human') AND (?5 IS NULL OR s.profile_id=?5)
      AND (?2 IS NOT NULL OR coalesce(
          (SELECT value FROM module_setting_overrides WHERE module='subwave' AND key=?8
             AND scope='channel' AND server=s.server AND channel=s.channel_key),
          (SELECT value FROM module_setting_overrides WHERE module='subwave' AND key=?8
             AND scope='network' AND server=s.server AND channel=''),
          (SELECT value FROM module_setting_overrides WHERE module='subwave' AND key=?8
             AND scope='global' AND server='' AND channel=''), 'true')='true')
) ";

pub(super) fn rows(conn: &Connection, q: Query) -> Result<Vec<Row>> {
    let label = "coalesce(artist || ' — ' || title, title, url)";
    let track = format!(
        "SELECT recording_id, {label}, min(url), '', count(*), count(DISTINCT profile_id)
         FROM eligible WHERE "
    );
    let order = " GROUP BY recording_id ORDER BY count(*) DESC, count(DISTINCT profile_id) DESC, recording_id";
    let sql = match q.view {
        View::Overview => "SELECT 0, '', '', '', count(*), count(DISTINCT recording_id) FROM eligible WHERE ?6 > 0 AND ?7=''".into(),
        View::Tracks => format!("{track}kind!='album' AND ?7=''{order} LIMIT ?6"),
        View::Artists => ranking("artist"),
        View::Albums => ranking("album"),
        View::Genres => ranking("genre"),
        View::History => format!(
            "SELECT id, {label}, url, CASE WHEN server=?1 THEN channel ELSE server || ':' || channel END, 0, 0 FROM eligible
             WHERE ?7='' ORDER BY submitted_at DESC, id DESC LIMIT ?6"
        ),
        View::Search => format!(
            "{track}instr(lower(coalesce(title,'') || ' ' || coalesce(artist,'') || ' ' ||
             coalesce(album,'') || ' ' || url), lower(?7))>0{order} LIMIT ?6"
        ),
        View::Favorites => format!(
            "{track}recording_id IN (SELECT recording_id FROM subwave_reactions
             WHERE server=?1 AND profile_id=?7 AND kind='favorite'){order} LIMIT ?6"
        ),
        View::Discovery => format!(
            "{track}kind!='album' AND NOT EXISTS (SELECT 1 FROM eligible own
             WHERE own.profile_id=?7 AND own.recording_id=eligible.recording_id)
             GROUP BY recording_id ORDER BY count(DISTINCT profile_id) DESC, recording_id LIMIT ?6"
        ),
        View::Forgotten => format!(
            "{track}kind!='album' AND ?7='' GROUP BY recording_id
             ORDER BY (count(*)>1) DESC, max(submitted_at) ASC, count(*) DESC, recording_id LIMIT ?6"
        ),
        View::Random => format!("{track}kind!='album' AND ?7='' GROUP BY recording_id ORDER BY random() LIMIT ?6"),
        View::Recommend => format!(
            "{track}kind!='album' AND NOT EXISTS (SELECT 1 FROM eligible own
             WHERE own.profile_id=?7 AND own.recording_id=eligible.recording_id)
             GROUP BY recording_id ORDER BY
             max(artist IN (SELECT artist FROM eligible WHERE profile_id=?7)) DESC,
             max(genre IN (SELECT genre FROM eligible WHERE profile_id=?7)) DESC,
             count(DISTINCT profile_id) DESC, recording_id LIMIT ?6"
        ),
        View::Archaeology => format!(
            "SELECT id, {label}, url, channel, 0, 0 FROM eligible WHERE substr(local_date,6)=substr(?7,6)
             AND local_date<?7 ORDER BY local_date DESC, id DESC LIMIT ?6"
        ),
        View::Compatibility => "
             SELECT 0,'','', '', count(*) FILTER (WHERE both=2), count(*) FROM (
               SELECT recording_id,count(DISTINCT profile_id) AS both FROM eligible
               WHERE profile_id IN (json_extract(?7,'$[0]'),json_extract(?7,'$[1]'))
               GROUP BY recording_id LIMIT ?6 * 100000
             )".into(),
        View::Wrapped => "
             SELECT 0,coalesce((SELECT artist FROM eligible WHERE artist IS NOT NULL
               GROUP BY artist ORDER BY count(*) DESC,artist LIMIT 1),'unknown'),'', '',
               count(*),count(DISTINCT recording_id) FROM eligible WHERE ?6>0 AND ?7=''".into(),
        View::Obscurity => "
             SELECT 0,'','', '', count(*) FILTER (WHERE people=1),count(*) FROM (
               SELECT recording_id,count(DISTINCT profile_id) AS people FROM eligible GROUP BY recording_id
               HAVING sum(profile_id=?7)>0 LIMIT ?6 * 100000
             )".into(),
        View::Clock => "
             SELECT 0,printf('%02d:00',local_hour),'','',count(*),count(DISTINCT profile_id)
             FROM eligible WHERE ?7='' GROUP BY local_hour ORDER BY count(*) DESC,local_hour LIMIT ?6".into(),
        View::DeepCuts => format!(
            "{track}kind!='album' AND artist IS NOT NULL AND ?7='' GROUP BY recording_id
             ORDER BY (SELECT count(DISTINCT e.profile_id) FROM eligible e WHERE e.artist=eligible.artist) DESC,
               count(*) ASC,recording_id LIMIT ?6"
        ),
        View::Anthem => format!("{track}kind!='album' AND ?7='' GROUP BY recording_id
            ORDER BY count(DISTINCT profile_id) DESC,count(*) DESC,recording_id LIMIT ?6"),
        View::Evangelism => "
             SELECT 0, artist, '', '', count(*),count(DISTINCT profile_id) FROM eligible e
             WHERE artist IS NOT NULL AND profile_id<>?7 AND
               (SELECT first.profile_id FROM eligible first WHERE first.artist=e.artist
                ORDER BY submitted_at,id LIMIT 1)=?7
             GROUP BY artist ORDER BY count(DISTINCT profile_id) DESC,artist LIMIT ?6".into(),
        View::Drift => "
             SELECT 0,artist,'','',count(*) FILTER(WHERE submitted_at>=cast(?7 AS integer)),
               count(*) FILTER(WHERE submitted_at<cast(?7 AS integer))
             FROM eligible WHERE artist IS NOT NULL GROUP BY artist
             ORDER BY abs(count(*) FILTER(WHERE submitted_at>=cast(?7 AS integer)) -
               count(*) FILTER(WHERE submitted_at<cast(?7 AS integer))) DESC,artist LIMIT ?6".into(),
        View::RabbitHole => "
             SELECT 0,artist,'','',count(*),count(DISTINCT profile_id) FROM eligible
             WHERE artist IS NOT NULL AND lower(artist)<>lower(?7)
               AND profile_id IN(SELECT profile_id FROM eligible WHERE lower(artist)=lower(?7))
             GROUP BY artist ORDER BY count(DISTINCT profile_id) DESC,artist LIMIT ?6".into(),
    };
    let mut stmt = conn.prepare(&(ELIGIBLE.to_owned() + &sql))?;
    let result = stmt.query_map(
        params![
            q.server,
            q.channel,
            q.since,
            q.include_ai,
            q.profile,
            q.limit,
            q.argument,
            q.channel_policy
        ],
        |r| {
            Ok(Row {
                id: r.get(0)?,
                label: r.get(1)?,
                url: r.get(2)?,
                channel: r.get(3)?,
                shares: r.get(4)?,
                people: r.get(5)?,
            })
        },
    )?;
    Ok(result.collect::<rusqlite::Result<_>>()?)
}

fn ranking(dimension: &str) -> String {
    format!(
        "SELECT 0, {dimension}, '', '', count(*), count(DISTINCT profile_id)
         FROM eligible WHERE {dimension} IS NOT NULL AND ?7='' GROUP BY {dimension}
         ORDER BY count(*) DESC, count(DISTINCT profile_id) DESC, {dimension} LIMIT ?6"
    )
}

pub(crate) enum Change {
    OptOut(bool),
    Forget,
    React {
        recording: i64,
        kind: &'static str,
        add: bool,
    },
    Remove(i64),
    Merge {
        from: i64,
        into: i64,
    },
    Correct {
        recording: i64,
        title: String,
    },
}

pub(super) fn change(
    conn: &mut Connection,
    server: &str,
    channel: &str,
    profile: &str,
    change: Change,
) -> Result<bool> {
    let tx = conn.transaction()?;
    let changed = match change {
        Change::OptOut(true) => {
            tx.execute("INSERT OR IGNORE INTO subwave_opt_out VALUES(?1, ?2)", (server, profile))?;
            true
        }
        Change::OptOut(false) => {
            tx.execute("DELETE FROM subwave_opt_out WHERE server=?1 AND profile_id=?2", (server, profile))?;
            true
        }
        Change::Forget => {
            store::erase(&tx, server, profile)?;
            tx.execute("INSERT OR IGNORE INTO subwave_opt_out VALUES(?1, ?2)", (server, profile))?;
            true
        }
        Change::React { recording, kind, add: false } =>
            tx.execute(
                "DELETE FROM subwave_reactions WHERE server=?1 AND profile_id=?2 AND recording_id=?3 AND kind=?4",
                params![server, profile, recording, kind],
            )? > 0,
        Change::React { recording, kind, add: true } => {
            tx.execute(
                "INSERT OR IGNORE INTO subwave_reactions
                 SELECT ?1, ?2, ?3, ?4, ?5 WHERE EXISTS(
                    SELECT 1 FROM subwave_submissions s JOIN subwave_links l ON l.id=s.link_id
                    WHERE s.server=?1 AND s.channel_key=?5 AND l.recording_id=?3)
                 AND EXISTS(SELECT 1 FROM profiles WHERE server=?1 AND id=?2)
                 AND NOT EXISTS(SELECT 1 FROM subwave_opt_out WHERE server=?1 AND profile_id=?2)",
                params![server, profile, recording, kind, channel],
            )? > 0
        }
        Change::Remove(id) => {
            let changed = tx.execute("DELETE FROM subwave_submissions WHERE server=?1 AND channel_key=?2 AND id=?3",
                (server, channel, id))? > 0;
            if changed { store::remove_orphans(&tx)?; }
            changed
        }
        Change::Correct { recording, title } => tx.execute(
            "UPDATE subwave_recordings SET title=?2, title_override=1 WHERE id=?1
             AND NOT EXISTS(SELECT 1 FROM subwave_links l JOIN subwave_submissions s ON s.link_id=l.id
                            WHERE l.recording_id=?1 AND s.server<>?3)
             AND EXISTS(SELECT 1 FROM subwave_links l JOIN subwave_submissions s ON s.link_id=l.id
                        WHERE l.recording_id=?1 AND s.server=?3)",
            params![recording, title, server],
        )? > 0,
        Change::Merge { from, into } => {
            let mergeable: bool = tx.query_row(
                "SELECT ?2<>?3 AND EXISTS(SELECT 1 FROM subwave_recordings a
                  JOIN subwave_recordings b ON a.kind=b.kind WHERE a.id=?2 AND b.id=?3)
                 AND (SELECT count(DISTINCT l.recording_id) FROM subwave_links l
                   JOIN subwave_submissions s ON s.link_id=l.id WHERE l.recording_id IN (?2,?3)
                   AND s.server=?1)=2
                 AND NOT EXISTS(SELECT 1 FROM subwave_links l JOIN subwave_submissions s ON s.link_id=l.id
                   WHERE l.recording_id IN (?2,?3) AND s.server<>?1)",
                params![server, from, into], |row| row.get(0),
            )?;
            if mergeable {
                tx.execute("UPDATE subwave_links SET recording_id=?2 WHERE recording_id=?1", (from, into))?;
                tx.execute("UPDATE OR IGNORE subwave_reactions SET recording_id=?2 WHERE recording_id=?1", (from, into))?;
                store::remove_orphans(&tx)?;
            }
            mergeable
        }
    };
    tx.commit()?;
    Ok(changed)
}

pub(super) fn command(
    db: &DbHandle,
    settings: &SharedSettingRegistry,
    server: &str,
    channel: &str,
    msg: &MessagePayload,
    now: i64,
) -> Result<Vec<SubwaveLine>> {
    let words = msg.text.split_whitespace().skip(1).collect::<Vec<_>>();
    let mut action = words
        .first()
        .map_or(String::new(), |word| word.to_ascii_lowercase());
    let args = if is_filter(&action) {
        action.clear();
        words.as_slice()
    } else {
        words.get(1..).unwrap_or_default()
    };
    let profile = &msg.user_id;
    if action == "provider" {
        if profile.is_empty() {
            return Ok(vec![line(
                "identity",
                "Subwave needs a resolved user profile.",
                [],
            )]);
        }
        if !super::allow_command(settings, server, channel, profile, "provider") {
            return Ok(vec![line(
                "cooldown",
                "Give Subwave a moment before trying that again.",
                [],
            )]);
        }
        return provider_search(settings, server, channel, args);
    }
    let admin = msg.role.is_some_and(|role| role.satisfies(Role::Admin));
    if action == "duel" {
        use super::duel::Action;
        let duel = match args {
            [] => Some(Action::Status),
            ["start", left, right] if admin => left
                .parse()
                .ok()
                .zip(right.parse().ok())
                .map(|(left, right)| Action::Start(left, right)),
            ["vote", side @ ("1" | "2")] if !profile.is_empty() => {
                if !super::allow_command(settings, server, channel, profile, "write") {
                    return Ok(vec![line(
                        "cooldown",
                        "Give Subwave a moment before trying that again.",
                        [],
                    )]);
                }
                Some(Action::Vote(
                    if *side == "1" { 1 } else { 2 },
                    profile.clone(),
                ))
            }
            ["close"] if admin => Some(Action::Close),
            _ => None,
        };
        let Some(duel) = duel else {
            return Ok(vec![line("duel_usage", "Use !music duel or !music duel vote 1|2. Operators can start a duel with two recording IDs or close voting.",[])]);
        };
        let Response::Duel(lines) =
            db.subwave_blocking(Request::Duel(server.into(), channel.into(), duel))?
        else {
            unreachable!()
        };
        return Ok(lines);
    }
    let change = match (action.as_str(), args) {
        ("privacy", ["off"]) => Some(Change::OptOut(true)),
        ("privacy", ["on"]) => Some(Change::OptOut(false)),
        ("forget", ["confirm"]) => Some(Change::Forget),
        (kind @ ("favorite" | "like"), [verb @ ("add" | "remove"), id]) => {
            id.parse().ok().map(|recording| Change::React {
                recording,
                kind: if kind == "favorite" {
                    "favorite"
                } else {
                    "like"
                },
                add: *verb == "add",
            })
        }
        ("remove", [id]) if admin => id.parse().ok().map(Change::Remove),
        ("merge", [from, into]) if msg.role == Some(Role::SuperAdmin) => from
            .parse()
            .ok()
            .zip(into.parse().ok())
            .map(|(from, into)| Change::Merge { from, into }),
        ("correct", [id, title @ ..]) if msg.role == Some(Role::SuperAdmin) => {
            let title = title.join(" ");
            id.parse()
                .ok()
                .filter(|_| {
                    !title.is_empty() && title.len() <= 150 && !title.chars().any(char::is_control)
                })
                .map(|recording| Change::Correct { recording, title })
        }
        _ => None,
    };
    if let Some(change) = change {
        if profile.is_empty()
            && !matches!(
                change,
                Change::Remove(_) | Change::Correct { .. } | Change::Merge { .. }
            )
        {
            return Ok(vec![line(
                "identity",
                "Subwave needs a resolved user profile.",
                [],
            )]);
        }
        if !profile.is_empty()
            && !matches!(change, Change::Forget | Change::OptOut(_))
            && !super::allow_command(settings, server, channel, profile, "write")
        {
            return Ok(vec![line(
                "cooldown",
                "Give Subwave a moment before trying that again.",
                [],
            )]);
        }
        let Response::Changed(changed) = db.subwave_blocking(Request::Change {
            server: server.into(),
            channel: channel.into(),
            profile: profile.clone(),
            change,
        })?
        else {
            unreachable!()
        };
        return Ok(vec![if changed {
            line("updated", "Subwave saved the change.", [])
        } else {
            line(
                "unchanged",
                "Subwave found no matching change in this scope.",
                [],
            )
        }]);
    }

    let view = match action.as_str() {
        "" => View::Overview,
        "tracks" => View::Tracks,
        "artists" | "taste" => View::Artists,
        "albums" => View::Albums,
        "genres" => View::Genres,
        "history" => View::History,
        "search" => View::Search,
        "favorite" if args.is_empty() => View::Favorites,
        "discovery" => View::Discovery,
        "forgotten" => View::Forgotten,
        "random" => View::Random,
        "recommend" => View::Recommend,
        "archaeology" => View::Archaeology,
        "compat" => View::Compatibility,
        "wrapped" => View::Wrapped,
        "obscurity" => View::Obscurity,
        "clock" => View::Clock,
        "deepcuts" => View::DeepCuts,
        "anthem" => View::Anthem,
        "evangelism" => View::Evangelism,
        "drift" => View::Drift,
        "rabbit" => View::RabbitHole,
        "island" => View::Favorites,
        _ => return Ok(vec![line("usage",
            "Use !music tracks, artists, albums, genres, history, search, taste, favorite, discovery, forgotten, random, recommend, privacy on|off, or forget confirm.", [])]),
    };
    let mut query = query_defaults(db, settings, server, channel);
    query.view = view;
    let mut filters = args;
    if action == "taste" {
        let who = if let Some(name) = args.first().filter(|word| !is_filter(word)) {
            filters = &args[1..];
            *name
        } else {
            msg.nick.as_str()
        };
        let Some(found) = db.profile_get_blocking(server, who)? else {
            return Ok(vec![line(
                "unknown_profile",
                "Subwave could not find that profile here.",
                [],
            )]);
        };
        query.profile = Some(found.id);
    }
    if matches!(view, View::Search | View::RabbitHole) {
        query.argument = args.join(" ");
        filters = &[];
        if query.argument.is_empty() || query.argument.len() > 150 {
            return Ok(vec![line("search_usage", "Use !music search <words>.", [])]);
        }
    }
    if matches!(view, View::Favorites | View::Discovery | View::Recommend) {
        if profile.is_empty() {
            return Ok(vec![line(
                "identity",
                "Subwave needs a resolved user profile.",
                [],
            )]);
        }
        query.argument = profile.clone();
    }
    if matches!(view, View::Random | View::Recommend) {
        query.limit = 1;
    }
    if matches!(
        view,
        View::Discovery | View::Recommend | View::Forgotten | View::Random
    ) {
        query.include_ai = enabled(settings, server, channel, "ai_recommendations");
    }
    if matches!(view, View::Obscurity | View::Evangelism | View::Drift) && profile.is_empty() {
        return Ok(vec![line(
            "identity",
            "Subwave needs a resolved user profile.",
            [],
        )]);
    }
    query.argument = match view {
        View::Archaeology => Utc
            .timestamp_opt(now, 0)
            .single()
            .map(|time| {
                time.with_timezone(&timezone(settings, server, channel))
                    .date_naive()
                    .to_string()
            })
            .unwrap_or_default(),
        View::Obscurity | View::Evangelism => profile.clone(),
        View::Drift => {
            query.profile = Some(profile.clone());
            query.since = now.saturating_sub(60 * 86_400);
            now.saturating_sub(30 * 86_400).to_string()
        }
        View::Wrapped => {
            let mut period = "month";
            while filters
                .first()
                .is_some_and(|word| matches!(*word, "me" | "month" | "year"))
            {
                if filters[0] == "me" {
                    if profile.is_empty() {
                        return Ok(vec![line(
                            "identity",
                            "Subwave needs a resolved user profile.",
                            [],
                        )]);
                    }
                    query.profile = Some(profile.clone());
                } else {
                    period = filters[0];
                }
                filters = &filters[1..];
            }
            query.since = since(now, &timezone(settings, server, channel), period);
            String::new()
        }
        View::Compatibility => {
            let [left, right, tail @ ..] = args else {
                return Ok(vec![line(
                    "compat_usage",
                    "Use !music compat <nick> <nick> [scope] [window].",
                    [],
                )]);
            };
            let Some((left, right)) = db
                .profile_get_blocking(server, left)?
                .zip(db.profile_get_blocking(server, right)?)
            else {
                return Ok(vec![line(
                    "unknown_profile",
                    "Subwave could not find that profile here.",
                    [],
                )]);
            };
            if left.id == right.id {
                return Ok(vec![line(
                    "compat_distinct",
                    "Choose two different profiles for comparison.",
                    [],
                )]);
            }
            filters = tail;
            serde_json::to_string(&[left.id, right.id])?
        }
        _ => query.argument,
    };
    if matches!(view, View::Anthem) {
        query.limit = 1;
    }
    for filter in filters {
        match *filter {
            "here" => query.channel = Some(channel.into()),
            "global" => query.channel = None,
            "all" | "today" | "week" | "month" | "year" => {
                query.since = since(now, &timezone(settings, server, channel), filter)
            }
            named if named.starts_with('#') || named.starts_with('&') => {
                let named = db.irc_casefold(server, named);
                if named != channel && !enabled(settings, server, &named, "global_stats") {
                    return Ok(vec![line(
                        "hidden",
                        "That channel keeps its archive local.",
                        [],
                    )]);
                }
                query.channel = Some(named);
            }
            _ => {
                return Ok(vec![line(
                    "filters",
                    "Use here, global, or a channel name with today, week, month, year, or all.",
                    [],
                )])
            }
        }
    }
    let scope = query
        .channel
        .clone()
        .unwrap_or_else(|| "global archive".into());
    let Response::Rows(rows) = db.subwave_blocking(Request::Query(query))? else {
        unreachable!()
    };
    if matches!(view, View::Overview) {
        let row = &rows[0];
        return Ok(vec![line(
            "overview",
            "Subwave in {scope} · shares {shares} · recordings {recordings}.",
            [
                ("shares", row.shares.to_string()),
                ("recordings", row.people.to_string()),
                ("scope", scope),
            ],
        )]);
    }
    if matches!(view, View::Compatibility | View::Obscurity) {
        let row = &rows[0];
        return Ok(vec![if matches!(view, View::Compatibility) {
            line(
                "compat",
                "{shared} of {total} distinct recordings were shared by both profiles in {scope}.",
                [
                    ("shared", row.shares.to_string()),
                    ("total", row.people.to_string()),
                    ("scope", scope),
                ],
            )
        } else {
            line(
                "obscurity",
                "{shared} of your {total} recordings were shared only by you in {scope}.",
                [
                    ("shared", row.shares.to_string()),
                    ("total", row.people.to_string()),
                    ("scope", scope),
                ],
            )
        }]);
    }
    if matches!(view, View::Wrapped) {
        let row = &rows[0];
        return Ok(vec![line("wrapped", "Subwave Wrapped · {scope} · {shares} shares across {tracks} recordings · top credited artist: {artist}.",
            [("scope",scope),("shares",row.shares.to_string()),("tracks",row.people.to_string()),("artist",row.label.clone())])]);
    }
    if rows.is_empty() {
        return Ok(vec![line(
            "empty",
            "Subwave found no matching shares in {scope}.",
            [("scope", scope)],
        )]);
    }
    Ok(rows
        .into_iter()
        .map(|row| match view {
            View::History | View::Archaeology => line(
                "history_row",
                "Share #{id} in {channel} · {title} · {url}",
                [
                    ("id", row.id.to_string()),
                    ("channel", row.channel),
                    ("title", row.label),
                    ("url", row.url),
                ],
            ),
            View::Artists | View::Albums | View::Genres | View::Clock | View::Evangelism | View::RabbitHole => line(
                "rank_row",
                "{title} · shares {shares} · contributors {people}",
                [
                    ("title", row.label),
                    ("shares", row.shares.to_string()),
                    ("people", row.people.to_string()),
                ],
            ),
            View::Drift => line("drift", "{artist} · {recent} shares in the last 30 days · {previous} in the preceding 30 days",
                [("artist",row.label),("recent",row.shares.to_string()),("previous",row.people.to_string())]),
            _ => line(
                "recording_row",
                "Recording #{id} · {title} · shares {shares} · contributors {people} · {url}",
                [
                    ("id", row.id.to_string()),
                    ("title", row.label),
                    ("shares", row.shares.to_string()),
                    ("people", row.people.to_string()),
                    ("url", row.url),
                ],
            ),
        })
        .collect())
}

fn is_filter(word: &str) -> bool {
    word.starts_with(['#', '&'])
        || matches!(
            word,
            "here" | "global" | "all" | "today" | "week" | "month" | "year"
        )
}

fn provider_search(
    settings: &SharedSettingRegistry,
    server: &str,
    channel: &str,
    args: &[&str],
) -> Result<Vec<SubwaveLine>> {
    if !enabled(settings, server, channel, "apple_search") {
        return Ok(vec![line(
            "provider_disabled",
            "External discovery is disabled here.",
            [],
        )]);
    }
    let phrase = args.join(" ");
    if phrase.is_empty() || phrase.len() > 150 || phrase.chars().any(char::is_control) {
        return Ok(vec![line(
            "provider_usage",
            "Use !music provider <artist or song>.",
            [],
        )]);
    }
    let country = value(settings, server, channel, "apple_storefront")
        .filter(|v| v.len() == 2 && v.bytes().all(|byte| byte.is_ascii_alphabetic()))
        .unwrap_or_else(|| "us".into())
        .to_ascii_lowercase();
    let limit = value(settings, server, channel, "result_limit")
        .and_then(|v| v.parse().ok())
        .unwrap_or(3);
    let Some(items) = super::providers::search(&phrase, &country, limit) else {
        return Ok(vec![line(
            "provider_busy",
            "The external catalog is unavailable or busy. Try again shortly.",
            [],
        )]);
    };
    if items.is_empty() {
        return Ok(vec![line(
            "provider_empty",
            "The external catalog returned no matching songs.",
            [],
        )]);
    }
    Ok(items
        .into_iter()
        .map(|(title, artist, url)| {
            line(
                "provider_row",
                "External catalog · {artist} — {title} · {url}",
                [("artist", artist), ("title", title), ("url", url)],
            )
        })
        .collect())
}

pub(super) fn query_defaults(
    db: &DbHandle,
    settings: &SharedSettingRegistry,
    server: &str,
    channel: &str,
) -> Query {
    let scope = value(settings, server, channel, "scope");
    let hub = value(settings, server, channel, "hub").unwrap_or_else(|| "#music".into());
    let global = scope.as_deref() == Some("global")
        || (scope.as_deref() != Some("here") && db.irc_casefold(server, &hub) == channel);
    Query {
        server: server.into(),
        channel: (!global).then(|| channel.into()),
        since: 0,
        include_ai: enabled(settings, server, channel, "ai_stats"),
        limit: value(settings, server, channel, "result_limit")
            .and_then(|v| v.parse().ok())
            .unwrap_or(3),
        view: View::Overview,
        profile: None,
        argument: String::new(),
        channel_policy: "global_stats",
    }
}

pub(super) fn timezone(
    settings: &SharedSettingRegistry,
    server: &str,
    channel: &str,
) -> chrono_tz::Tz {
    value(settings, server, channel, "timezone")
        .and_then(|v| v.parse().ok())
        .unwrap_or(chrono_tz::UTC)
}

fn since(now: i64, tz: &chrono_tz::Tz, window: &str) -> i64 {
    let Some(now) = Utc.timestamp_opt(now, 0).single() else {
        return 0;
    };
    let date = now.with_timezone(tz).date_naive();
    let start = match window {
        "today" => Some(date),
        "week" => date.checked_sub_days(Days::new(date.weekday().num_days_from_monday().into())),
        "month" => NaiveDate::from_ymd_opt(date.year(), date.month(), 1),
        "year" => NaiveDate::from_ymd_opt(date.year(), 1, 1),
        _ => None,
    };
    start
        .and_then(|date| {
            (0..=3).find_map(|hour| {
                tz.from_local_datetime(&date.and_hms_opt(hour, 0, 0)?)
                    .earliest()
            })
        })
        .map_or(0, |date| date.timestamp())
}

pub(super) fn pick(
    conn: &Connection,
    query: Query,
    channel: &str,
    max_duration: i64,
    bucket: super::radio::Bucket,
    repeat: i64,
    after_hours: bool,
) -> Result<Option<super::radio::Selection>> {
    use super::radio::Bucket;
    use rusqlite::OptionalExtension;
    let order = match bucket {
        Bucket::Favorites => "favorites DESC, people DESC, shares DESC",
        Bucket::Discover => "plays ASC, people ASC, last_share DESC",
        Bucket::Forgotten => "(shares>1) DESC, last_share ASC, shares DESC",
        Bucket::Wildcard => "random()",
    };
    let sql = format!(
        "{ELIGIBLE}
        , recent AS (SELECT url FROM subwave_radio_history
          WHERE server=?1 AND channel=?6 ORDER BY id DESC LIMIT ?7)
        , played AS (SELECT DISTINCT l.recording_id FROM recent JOIN subwave_links l ON l.url=recent.url)
        , played_artists AS (SELECT DISTINCT r.artist_id FROM played JOIN subwave_recordings r ON r.id=played.recording_id
                             WHERE r.artist_id IS NOT NULL)
        , played_contributors AS (SELECT DISTINCT e.profile_id FROM eligible e JOIN played p ON p.recording_id=e.recording_id)
        , all_plays AS (SELECT url,count(*) as plays FROM subwave_radio_history
          WHERE server=?1 AND channel=?6 GROUP BY url)
        SELECT min(e.url),coalesce(e.artist || ' — ' || e.title,e.title,'Archived music'),
               r.duration_seconds,
               count(DISTINCT e.profile_id) AS people, count(*) AS shares,
               max(e.submitted_at) AS last_share, coalesce(sum(p.plays),0) AS plays,
               (SELECT count(*) FROM subwave_reactions f WHERE f.recording_id=e.recording_id
                 AND EXISTS(SELECT 1 FROM eligible origin WHERE origin.server=f.server
                     AND origin.channel_key=f.channel AND origin.recording_id=f.recording_id)) AS favorites,
               sum(CASE WHEN e.local_hour BETWEEN 0 AND 5
                 THEN 1 ELSE 0 END) AS nighttime
        FROM eligible e JOIN subwave_recordings r ON r.id=e.recording_id
        LEFT JOIN all_plays p ON p.url=e.url
        WHERE e.kind!='album' AND coalesce(r.duration_seconds,0)<=?9
          AND NOT EXISTS(SELECT 1 FROM played WHERE played.recording_id=e.recording_id)
        GROUP BY e.recording_id
        ORDER BY coalesce(max(r.artist_id IN (SELECT artist_id FROM played_artists)),0),
                 max(e.profile_id IN (SELECT profile_id FROM played_contributors)),
                 (CASE WHEN ?10 THEN nighttime ELSE 0 END) DESC, {order}, e.recording_id
        LIMIT 1"
    );
    let selection = conn
        .query_row(
            &sql,
            params![
                query.server,
                query.channel,
                query.since,
                query.include_ai,
                query.profile,
                channel,
                repeat,
                query.channel_policy,
                max_duration,
                after_hours
            ],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    // A small archive can exhaust the no-repeat window. Use the least recent eligible option.
    if selection.is_none() && repeat > 0 {
        return pick(
            conn,
            query,
            channel,
            max_duration,
            Bucket::Discover,
            0,
            after_hours,
        );
    }
    Ok(selection)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(crate) fn archive_fixture() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE profiles(server TEXT, id TEXT);
             CREATE TABLE ignored_profiles(server TEXT, profile_id TEXT);
             CREATE TABLE module_setting_overrides(module TEXT,key TEXT,scope TEXT,server TEXT,channel TEXT,value TEXT);
             INSERT INTO profiles VALUES ('net','a'),('net','b'),('other','c');",
        ).unwrap();
        store::migrate(&conn).unwrap();
        conn.execute_batch(
            "INSERT INTO subwave_artists VALUES (1,'Artist'), (2,'Other');
             INSERT INTO subwave_recordings(id,kind,title,artist_id,genre,duration_seconds)
               VALUES (1,'track','One',1,'Rock',120),(2,'track','Two',1,'Rock',180),(3,'track','Three',2,'Jazz',NULL);
             INSERT INTO subwave_links VALUES
               (1,1,'apple','track/1','https://music.apple.com/us/album/one/1?i=1'),
               (2,2,'apple','track/2','https://music.apple.com/us/album/one/1?i=2'),
               (3,3,'apple','track/3','https://music.apple.com/us/album/three/3?i=3');
             INSERT INTO subwave_submissions
               (link_id,server,channel,channel_key,profile_id,submitted_at,local_hour,local_date,original_url,source)
               VALUES
               (1,'net','#main','#main','a',100,1,'2025-12-13','one','human'),
               (2,'net','#closed','#closed','b',200,12,'2025-12-13','two','human'),
               (1,'net','#music','#music','b',300,10,'2025-12-13','one','ai'),
               (3,'other','#listen','#listen','c',400,10,'2025-12-13','three','human');
             INSERT INTO module_setting_overrides VALUES
               ('subwave','global_stats','channel','net','#closed','false'),
               ('subwave','global_radio','channel','net','#closed','false');",
        ).unwrap();
        conn
    }

    pub(crate) fn query() -> Query {
        Query {
            server: "net".into(),
            channel: None,
            since: 0,
            include_ai: false,
            limit: 3,
            view: View::Tracks,
            profile: None,
            argument: String::new(),
            channel_policy: "global_stats",
        }
    }

    #[test]
    fn global_scope_filters_excluded_channels_ai_and_windows() {
        let conn = archive_fixture();
        let tracks = rows(&conn, query()).unwrap();
        assert_eq!(tracks.iter().map(|row| row.id).collect::<Vec<_>>(), [1, 3]);
        let tracks = rows(
            &conn,
            Query {
                include_ai: true,
                ..query()
            },
        )
        .unwrap();
        assert_eq!((tracks[0].shares, tracks[0].people), (2, 2));
        let tracks = rows(
            &conn,
            Query {
                since: 350,
                ..query()
            },
        )
        .unwrap();
        assert_eq!(tracks[0].id, 3);
        let tracks = rows(
            &conn,
            Query {
                channel: Some("#closed".into()),
                ..query()
            },
        )
        .unwrap();
        assert_eq!(tracks[0].id, 2);
        let recommendations = rows(
            &conn,
            Query {
                view: View::Recommend,
                argument: "a".into(),
                ..query()
            },
        )
        .unwrap();
        assert_eq!(recommendations[0].id, 3);
    }

    #[test]
    fn all_library_views_are_executable() {
        let conn = archive_fixture();
        for (view, argument) in [
            (View::Overview, ""),
            (View::Artists, ""),
            (View::Albums, ""),
            (View::Genres, ""),
            (View::History, ""),
            (View::Search, "one"),
            (View::Favorites, "a"),
            (View::Discovery, "a"),
            (View::Forgotten, ""),
            (View::Random, ""),
            (View::Archaeology, "2026-12-13"),
            (View::Compatibility, r#"["a","b"]"#),
            (View::Wrapped, ""),
            (View::Obscurity, "a"),
            (View::Clock, ""),
            (View::DeepCuts, ""),
            (View::Anthem, ""),
            (View::Evangelism, "a"),
            (View::Drift, "200"),
            (View::RabbitHole, "artist"),
        ] {
            rows(
                &conn,
                Query {
                    view,
                    argument: argument.into(),
                    ..query()
                },
            )
            .unwrap();
        }
    }
}
