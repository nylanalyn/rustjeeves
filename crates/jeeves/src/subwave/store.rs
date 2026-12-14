use anyhow::Result;
use jeeves_abi::{SubwaveProfileData, SubwaveQueueExport, SubwaveReactionExport, SubwaveShare};
use rusqlite::{params, Connection, OptionalExtension, Transaction};

use super::{Metadata, Submission};

pub(crate) fn migrate(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS subwave_artists (
            id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE COLLATE NOCASE
        );
        CREATE TABLE IF NOT EXISTS subwave_releases (
            id INTEGER PRIMARY KEY, provider_key TEXT NOT NULL UNIQUE, title TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS subwave_recordings (
            id INTEGER PRIMARY KEY,
            kind TEXT NOT NULL,
            title TEXT,
            title_override INTEGER NOT NULL DEFAULT 0,
            artist_id INTEGER REFERENCES subwave_artists(id),
            release_id INTEGER REFERENCES subwave_releases(id),
            genre TEXT,
            released TEXT,
            duration_seconds INTEGER
        );
        CREATE TABLE IF NOT EXISTS subwave_links (
            id INTEGER PRIMARY KEY,
            recording_id INTEGER NOT NULL REFERENCES subwave_recordings(id),
            provider TEXT NOT NULL,
            identity TEXT NOT NULL,
            url TEXT NOT NULL,
            UNIQUE(provider, identity)
        );
        CREATE TABLE IF NOT EXISTS subwave_submissions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            link_id INTEGER NOT NULL REFERENCES subwave_links(id),
            server TEXT NOT NULL,
            channel TEXT NOT NULL,
            channel_key TEXT NOT NULL,
            profile_id TEXT NOT NULL,
            submitted_at INTEGER NOT NULL,
            local_hour INTEGER NOT NULL,
            local_date TEXT NOT NULL,
            original_url TEXT NOT NULL,
            source TEXT NOT NULL CHECK(source IN ('human', 'ai')),
            event_id TEXT,
            UNIQUE(server, channel_key, event_id, link_id)
        );
        CREATE INDEX IF NOT EXISTS subwave_by_channel
            ON subwave_submissions(server, channel_key, submitted_at);
        CREATE INDEX IF NOT EXISTS subwave_by_owner
            ON subwave_submissions(server, profile_id, submitted_at);
        CREATE INDEX IF NOT EXISTS subwave_by_link ON subwave_submissions(link_id);
        CREATE TABLE IF NOT EXISTS subwave_reactions (
            server TEXT NOT NULL,
            profile_id TEXT NOT NULL,
            recording_id INTEGER NOT NULL REFERENCES subwave_recordings(id) ON DELETE CASCADE,
            kind TEXT NOT NULL CHECK(kind IN ('favorite', 'like')),
            channel TEXT NOT NULL,
            PRIMARY KEY(server, profile_id, recording_id, kind)
        );
        CREATE TABLE IF NOT EXISTS subwave_opt_out (
            server TEXT NOT NULL, profile_id TEXT NOT NULL, PRIMARY KEY(server, profile_id)
        );",
    )?;
    super::radio::migrate(conn)?;
    super::duel::migrate(conn)?;
    Ok(())
}

pub(super) fn insert(conn: &mut Connection, share: &Submission) -> Result<bool> {
    let tx = conn.transaction()?;
    let allowed: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM profiles WHERE server=?1 AND id=?2)
            AND NOT EXISTS(SELECT 1 FROM subwave_opt_out WHERE server=?1 AND profile_id=?2)
            AND NOT EXISTS(SELECT 1 FROM ignored_profiles WHERE server=?1 AND profile_id=?2)",
        (&share.server, &share.profile_id),
        |row| row.get(0),
    )?;
    if !allowed {
        return Ok(false);
    }
    tx.execute(
        "INSERT INTO subwave_recordings(kind) SELECT ?3 WHERE NOT EXISTS(
             SELECT 1 FROM subwave_links WHERE provider=?1 AND identity=?2)",
        params![share.link.provider, share.link.identity, share.link.kind],
    )?;
    tx.execute(
        "INSERT INTO subwave_links(recording_id, provider, identity, url)
         VALUES(last_insert_rowid(), ?1, ?2, ?3) ON CONFLICT(provider, identity) DO NOTHING",
        params![share.link.provider, share.link.identity, share.link.url],
    )?;
    let changed = tx.execute(
        "INSERT INTO subwave_submissions(
             link_id, server, channel, channel_key, profile_id, submitted_at, original_url, source, event_id, local_hour, local_date
         ) SELECT id, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12 FROM subwave_links
             WHERE provider=?1 AND identity=?2
         ON CONFLICT(server, channel_key, event_id, link_id) DO NOTHING",
        params![
            share.link.provider,
            share.link.identity,
            share.server,
            share.channel,
            share.channel_key,
            share.profile_id,
            share.timestamp,
            share.link.original,
            share.source,
            share.event_id,
            share.local_hour,
            share.local_date
        ],
    )?;
    tx.commit()?;
    Ok(changed != 0)
}

pub(super) fn enrich(conn: &mut Connection, identity: &str, metadata: Metadata) -> Result<()> {
    let tx = conn.transaction()?;
    let Some(recording): Option<i64> = tx
        .query_row(
            "SELECT recording_id FROM subwave_links WHERE provider='apple' AND identity=?1",
            [identity],
            |r| r.get(0),
        )
        .optional()?
    else {
        return Ok(());
    };
    tx.execute(
        "INSERT INTO subwave_artists(name) VALUES (?1) ON CONFLICT(name) DO NOTHING",
        [&metadata.artist],
    )?;
    if let Some((key, title)) = &metadata.release {
        tx.execute(
            "INSERT INTO subwave_releases(provider_key, title) VALUES (?1, ?2)
             ON CONFLICT(provider_key) DO UPDATE SET title=excluded.title",
            (key, title),
        )?;
    }
    tx.execute(
        "UPDATE subwave_recordings
         SET title=CASE WHEN title_override THEN title ELSE ?2 END, artist_id=(SELECT id FROM subwave_artists WHERE name=?3),
             release_id=(SELECT id FROM subwave_releases WHERE provider_key=?4),
             genre=?5, released=?6, duration_seconds=?7
         WHERE id=?1",
        params![
            recording,
            metadata.title,
            metadata.artist,
            metadata.release.as_ref().map(|r| &r.0),
            metadata.genre,
            metadata.released,
            metadata.duration.and_then(|seconds| i64::try_from(seconds).ok())
        ],
    )?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn export(
    conn: &Connection,
    server: &str,
    profile_id: &str,
) -> Result<SubwaveProfileData> {
    let mut stmt = conn.prepare(
        "SELECT s.channel, s.submitted_at, s.original_url, l.url, s.source
         FROM subwave_submissions s JOIN subwave_links l ON l.id=s.link_id
         WHERE s.server=?1 AND s.profile_id=?2 ORDER BY s.submitted_at, s.id",
    )?;
    let rows = stmt.query_map((server, profile_id), |row| {
        Ok(SubwaveShare {
            channel: row.get(0)?,
            timestamp: row.get(1)?,
            original_url: row.get(2)?,
            normalized_url: row.get(3)?,
            source: row.get(4)?,
        })
    })?;
    let shares = rows.collect::<rusqlite::Result<_>>()?;
    let mut stmt = conn.prepare(
        "SELECT recording_id,kind,channel FROM subwave_reactions WHERE server=?1 AND profile_id=?2 ORDER BY recording_id,kind",
    )?;
    let reactions = stmt
        .query_map((server, profile_id), |r| {
            Ok(SubwaveReactionExport {
                recording_id: r.get(0)?,
                kind: r.get(1)?,
                channel: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut stmt = conn.prepare(
        "SELECT channel,url,added_at FROM subwave_queue WHERE server=?1 AND profile_id=?2 ORDER BY id",
    )?;
    let queue = stmt
        .query_map((server, profile_id), |r| {
            Ok(SubwaveQueueExport {
                channel: r.get(0)?,
                url: r.get(1)?,
                added_at: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let opted_out = conn.query_row(
        "SELECT exists(SELECT 1 FROM subwave_opt_out WHERE server=?1 AND profile_id=?2)",
        (server, profile_id),
        |r| r.get(0),
    )?;
    let mut stmt = conn.prepare(
        "SELECT channel,side FROM subwave_duel_votes WHERE server=?1 AND profile_id=?2 ORDER BY channel",
    )?;
    let duel_votes = stmt
        .query_map((server, profile_id), |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut stmt = conn.prepare(
        "SELECT channel FROM subwave_skip_votes WHERE server=?1 AND profile_id=?2 ORDER BY channel",
    )?;
    let skip_votes = stmt
        .query_map((server, profile_id), |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(SubwaveProfileData {
        shares,
        reactions,
        queue,
        opted_out,
        duel_votes,
        skip_votes,
    })
}

pub(crate) fn erase(tx: &Transaction<'_>, server: &str, profile_id: &str) -> Result<()> {
    tx.execute(
        "DELETE FROM subwave_submissions WHERE server=?1 AND profile_id=?2",
        (server, profile_id),
    )?;
    tx.execute(
        "DELETE FROM subwave_reactions WHERE server=?1 AND profile_id=?2",
        (server, profile_id),
    )?;
    tx.execute(
        "DELETE FROM subwave_opt_out WHERE server=?1 AND profile_id=?2",
        (server, profile_id),
    )?;
    for table in ["subwave_queue", "subwave_skip_votes", "subwave_duel_votes"] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE server=?1 AND profile_id=?2"),
            (server, profile_id),
        )?;
    }
    remove_orphans(tx)
}

pub(super) fn remove_orphans(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch(
        "DELETE FROM subwave_reactions WHERE NOT EXISTS(
             SELECT 1 FROM subwave_links l JOIN subwave_submissions s ON s.link_id=l.id
             WHERE l.recording_id=subwave_reactions.recording_id AND s.server=subwave_reactions.server);
         DELETE FROM subwave_links WHERE NOT EXISTS(
             SELECT 1 FROM subwave_submissions WHERE link_id=subwave_links.id);
         DELETE FROM subwave_recordings WHERE NOT EXISTS(
             SELECT 1 FROM subwave_links WHERE recording_id=subwave_recordings.id);
         DELETE FROM subwave_artists WHERE NOT EXISTS(
             SELECT 1 FROM subwave_recordings WHERE artist_id=subwave_artists.id);
         DELETE FROM subwave_releases WHERE NOT EXISTS(
             SELECT 1 FROM subwave_recordings WHERE release_id=subwave_releases.id);",
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subwave::links::normalize;

    #[test]
    fn migration_ingest_replay_and_profile_erasure_preserve_other_shares() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys=ON;
             CREATE TABLE profiles(server TEXT, id TEXT);
             CREATE TABLE ignored_profiles(server TEXT, profile_id TEXT);
             INSERT INTO profiles VALUES ('irc', 'p1'), ('irc', 'p2'), ('other', 'p1');",
        )
        .unwrap();
        migrate(&conn).unwrap();
        migrate(&conn).unwrap();
        let mut share = Submission {
            server: "irc".into(),
            channel: "#Music".into(),
            channel_key: "#music".into(),
            profile_id: "p1".into(),
            timestamp: 100,
            local_hour: 0,
            local_date: "2026-01-01".into(),
            source: "human",
            event_id: Some("test-message".into()),
            link: normalize("https://music.apple.com/us/album/song/123?i=456&uo=4").unwrap(),
        };
        assert!(insert(&mut conn, &share).unwrap());
        assert!(!insert(&mut conn, &share).unwrap());
        share.event_id = None;
        assert!(insert(&mut conn, &share).unwrap());
        share.profile_id = "p2".into();
        share.source = "ai";
        assert!(insert(&mut conn, &share).unwrap());
        share.profile_id = "p1".into();
        share.server = "other".into();
        assert!(insert(&mut conn, &share).unwrap());
        let count: i64 = conn
            .query_row("SELECT count(*) FROM subwave_recordings", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);
        let tx = conn.transaction().unwrap();
        erase(&tx, "irc", "p1").unwrap();
        erase(&tx, "irc", "p1").unwrap();
        tx.commit().unwrap();
        assert!(export(&conn, "irc", "p1").unwrap().is_empty());
        assert_eq!(export(&conn, "irc", "p2").unwrap().shares[0].source, "ai");
        assert_eq!(
            export(&conn, "other", "p1").unwrap().shares[0].channel,
            "#Music"
        );
    }
}
