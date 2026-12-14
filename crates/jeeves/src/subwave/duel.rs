use anyhow::Result;
use jeeves_abi::SubwaveLine;
use rusqlite::{params, Connection, OptionalExtension};

use super::line;

pub(crate) fn migrate(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS subwave_duels (
           server TEXT NOT NULL, channel TEXT NOT NULL, left_id INTEGER NOT NULL, right_id INTEGER NOT NULL,
           PRIMARY KEY(server, channel)
         );
         CREATE TABLE IF NOT EXISTS subwave_duel_votes (
           server TEXT NOT NULL, channel TEXT NOT NULL, profile_id TEXT NOT NULL, side INTEGER NOT NULL,
           PRIMARY KEY(server, channel, profile_id)
         );",
    )?;
    Ok(())
}

pub(crate) enum Action {
    Status,
    Start(i64, i64),
    Vote(i64, String),
    Close,
}

pub(super) fn apply(
    conn: &mut Connection,
    server: &str,
    channel: &str,
    action: Action,
) -> Result<Vec<SubwaveLine>> {
    let tx = conn.transaction()?;
    let keys = (server, channel);
    if let Action::Start(left, right) = action {
        let added = tx.execute(
            "INSERT OR IGNORE INTO subwave_duels
             SELECT ?1,?2,?3,?4 WHERE ?3<>?4 AND
             (SELECT count(DISTINCT l.recording_id) FROM subwave_submissions s
               JOIN subwave_links l ON l.id=s.link_id JOIN subwave_recordings r ON r.id=l.recording_id
               WHERE s.server=?1 AND s.channel_key=?2 AND l.recording_id IN(?3,?4) AND r.kind!='album')=2",
            params![server,channel,left,right],
        )?;
        if added == 0 {
            return Ok(vec![line(
                "duel_start_failed",
                "A duel needs two different tracks shared here and an open duel slot.",
                [],
            )]);
        }
    }
    let duel = tx
        .query_row(
            "SELECT left_id,right_id FROM subwave_duels WHERE server=?1 AND channel=?2",
            keys,
            |r| Ok([r.get::<_, i64>(0)?, r.get(1)?]),
        )
        .optional()?;
    let Some(duel) = duel else {
        return Ok(vec![line(
            "duel_empty",
            "There is no active Subwave duel here.",
            [],
        )]);
    };
    if let Action::Vote(side, profile) = &action {
        tx.execute(
            "INSERT INTO subwave_duel_votes SELECT ?1,?2,?3,?4
             WHERE EXISTS(SELECT 1 FROM profiles WHERE server=?1 AND id=?3)
               AND NOT EXISTS(SELECT 1 FROM subwave_opt_out WHERE server=?1 AND profile_id=?3)
             ON CONFLICT(server,channel,profile_id) DO UPDATE SET side=excluded.side",
            params![server, channel, profile, side],
        )?;
    }
    let mut lines = Vec::new();
    for (side, id) in [1_i64, 2].into_iter().zip(duel) {
        let row = tx
            .query_row(
                "SELECT coalesce(r.title,l.url),l.url,
               (SELECT count(*) FROM subwave_duel_votes WHERE server=?1 AND channel=?2 AND side=?4)
             FROM subwave_submissions s JOIN subwave_links l ON l.id=s.link_id
             JOIN subwave_recordings r ON r.id=l.recording_id
             WHERE s.server=?1 AND s.channel_key=?2 AND r.id=?3 ORDER BY s.id LIMIT 1",
                params![server, channel, id, side],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                },
            )
            .optional()?;
        if let Some((title, url, votes)) = row {
            lines.push(line(
                "duel_track",
                "Duel {side} · {title} · {votes} votes · {url}",
                [
                    ("side", side.to_string()),
                    ("title", title),
                    ("votes", votes.to_string()),
                    ("url", url),
                ],
            ));
        }
    }
    if matches!(action, Action::Close) || lines.len() != 2 {
        tx.execute(
            "DELETE FROM subwave_duel_votes WHERE server=?1 AND channel=?2",
            keys,
        )?;
        tx.execute(
            "DELETE FROM subwave_duels WHERE server=?1 AND channel=?2",
            keys,
        )?;
        if lines.len() != 2 {
            lines = vec![line(
                "duel_unavailable",
                "Subwave closed the duel because an entry is unavailable.",
                [],
            )];
        } else {
            lines.push(line("duel_closed", "Subwave closed voting.", []));
        }
    }
    tx.commit()?;
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn votes_are_single_profile_and_erasure_removes_the_vote() {
        let mut conn = crate::subwave::library::tests::archive_fixture();
        conn.execute(
            "UPDATE subwave_submissions SET channel_key='#main' WHERE channel_key='#closed'",
            [],
        )
        .unwrap();
        assert_eq!(
            apply(&mut conn, "net", "#main", Action::Start(1, 2))
                .unwrap()
                .len(),
            2
        );
        apply(&mut conn, "net", "#main", Action::Vote(1, "a".into())).unwrap();
        apply(&mut conn, "net", "#main", Action::Vote(2, "a".into())).unwrap();
        assert_eq!(
            crate::subwave::store::export(&conn, "net", "a")
                .unwrap()
                .duel_votes,
            [("#main".into(), 2)]
        );
        let tx = conn.transaction().unwrap();
        crate::subwave::store::erase(&tx, "net", "a").unwrap();
        tx.commit().unwrap();
        assert!(crate::subwave::store::export(&conn, "net", "a")
            .unwrap()
            .duel_votes
            .is_empty());
        assert_eq!(
            apply(&mut conn, "net", "#main", Action::Status).unwrap()[0].key,
            "subwave.duel_unavailable"
        );
    }
}
