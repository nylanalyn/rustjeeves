use anyhow::Result;
use jeeves_abi::{MessagePayload, Role, ScheduleSet, SubwaveLine};
use ring::rand::{SecureRandom, SystemRandom};
use rusqlite::{params, Connection, OptionalExtension, Transaction};

use crate::modules::HostCtx;

use super::{enabled, library, line, links, value, Request, Response};

pub(crate) fn migrate(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS subwave_sessions (
           server TEXT NOT NULL, channel TEXT NOT NULL,
           state TEXT NOT NULL DEFAULT 'stopped', mode TEXT NOT NULL DEFAULT 'radio',
           scope TEXT NOT NULL DEFAULT 'default', ends_at INTEGER NOT NULL DEFAULT 0,
           last_active INTEGER NOT NULL DEFAULT 0,
           PRIMARY KEY(server, channel)
         );
         CREATE TABLE IF NOT EXISTS subwave_queue (
           id INTEGER PRIMARY KEY AUTOINCREMENT, server TEXT NOT NULL, channel TEXT NOT NULL,
           profile_id TEXT NOT NULL, url TEXT NOT NULL, identity TEXT NOT NULL,
           provider TEXT NOT NULL, added_at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS subwave_queue_channel ON subwave_queue(server, channel, id);
         CREATE TABLE IF NOT EXISTS subwave_radio_history (
           id INTEGER PRIMARY KEY AUTOINCREMENT, server TEXT NOT NULL, channel TEXT NOT NULL,
           url TEXT NOT NULL, started_at INTEGER NOT NULL, ends_at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS subwave_radio_recent ON subwave_radio_history(server, channel, id);
         CREATE TABLE IF NOT EXISTS subwave_skip_votes (
           server TEXT NOT NULL, channel TEXT NOT NULL, profile_id TEXT NOT NULL,
           PRIMARY KEY(server, channel, profile_id)
         );",
    )?;
    Ok(())
}

#[derive(Clone)]
pub(crate) struct Room {
    server: String,
    channel: String,
}

pub(crate) enum Operation {
    State,
    Control(Control, i64),
    Queue,
    Add {
        link: links::Link,
        profile: String,
        now: i64,
        queue_limit: i64,
        user_limit: i64,
        cooldown: i64,
    },
    Drop(i64),
    Vote(String, i64),
    Tick {
        now: i64,
        timeout: i64,
        fallback: i64,
        max_duration: i64,
        query: library::Query,
        bucket: Bucket,
        repeat: i64,
    },
}

pub(crate) enum Control {
    Start,
    Stop,
    Pause,
    Resume,
    Skip,
    Mode(String),
    Scope(String),
}

pub(crate) enum ResultValue {
    State(Session),
    Changed(bool),
    Queue(Vec<(i64, String)>),
    Playback {
        ends_at: i64,
        url: Option<String>,
        label: Option<String>,
        duration: i64,
    },
}

#[derive(Default)]
pub(crate) struct Session {
    state: String,
    mode: String,
    scope: String,
    ends_at: i64,
    last_active: i64,
    url: Option<String>,
}

fn state(conn: &Connection, room: &Room) -> Result<Session> {
    Ok(conn.query_row(
        "SELECT state,mode,scope,ends_at,last_active,
           (SELECT url FROM subwave_radio_history WHERE server=?1 AND channel=?2 ORDER BY id DESC LIMIT 1)
         FROM subwave_sessions WHERE server=?1 AND channel=?2",
        (&room.server, &room.channel),
        |r| Ok(Session {
            state:r.get(0)?, mode:r.get(1)?, scope:r.get(2)?,
            ends_at:r.get(3)?, last_active:r.get(4)?, url:r.get(5)?,
        }),
    ).optional()?.unwrap_or_default())
}

pub(super) fn apply(conn: &mut Connection, room: Room, op: Operation) -> Result<ResultValue> {
    let key = (&room.server, &room.channel);
    Ok(match op {
        Operation::State => ResultValue::State(state(conn, &room)?),
        Operation::Queue => {
            let mut stmt = conn.prepare(
                "SELECT id,url FROM subwave_queue WHERE server=?1 AND channel=?2 ORDER BY id LIMIT 5"
            )?;
            let rows = stmt.query_map(key, |r| Ok((r.get(0)?, r.get(1)?)))?;
            ResultValue::Queue(rows.collect::<rusqlite::Result<_>>()?)
        }
        Operation::Control(control, now) => {
            let tx = conn.transaction()?;
            tx.execute(
                "INSERT OR IGNORE INTO subwave_sessions(server,channel) VALUES(?1,?2)",
                key,
            )?;
            let changed = match control {
                Control::Start => tx.execute(
                    "UPDATE subwave_sessions SET state='running', ends_at=0, last_active=?3
                     WHERE server=?1 AND channel=?2 AND state!='running'", params![key.0,key.1,now],
                )?,
                Control::Stop => tx.execute(
                    "UPDATE subwave_sessions SET state='stopped', ends_at=0
                     WHERE server=?1 AND channel=?2 AND state!='stopped'", key,
                )?,
                Control::Pause => tx.execute(
                    "UPDATE subwave_sessions SET state='paused'
                     WHERE server=?1 AND channel=?2 AND state='running'", key,
                )?,
                Control::Resume => tx.execute(
                    "UPDATE subwave_sessions SET state='running', last_active=?3
                     WHERE server=?1 AND channel=?2 AND state='paused'", params![key.0,key.1,now],
                )?,
                Control::Skip => tx.execute(
                    "UPDATE subwave_sessions SET ends_at=0, last_active=?3
                     WHERE server=?1 AND channel=?2 AND state='running'", params![key.0,key.1,now],
                )?,
                Control::Mode(mode) => tx.execute(
                    "UPDATE subwave_sessions SET mode=?3, last_active=?4 WHERE server=?1 AND channel=?2",
                    params![key.0,key.1,mode,now],
                )?,
                Control::Scope(scope) => tx.execute(
                    "UPDATE subwave_sessions SET scope=?3, last_active=?4 WHERE server=?1 AND channel=?2",
                    params![key.0,key.1,scope,now],
                )?,
            };
            if changed > 0 {
                tx.execute(
                    "DELETE FROM subwave_skip_votes WHERE server=?1 AND channel=?2",
                    key,
                )?;
            }
            tx.commit()?;
            ResultValue::Changed(changed > 0)
        }
        Operation::Add {
            link,
            profile,
            now,
            queue_limit,
            user_limit,
            cooldown,
        } => {
            let tx = conn.transaction()?;
            let changed = tx.execute(
                "INSERT INTO subwave_queue(server, channel, profile_id, url, identity, provider, added_at)
                 SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7
                 WHERE (SELECT count(*) FROM subwave_queue WHERE server=?1 AND channel=?2)< ?8
                   AND (SELECT count(*) FROM subwave_queue WHERE server=?1 AND channel=?2 AND profile_id=?3)< ?9
                   AND NOT EXISTS(SELECT 1 FROM subwave_queue WHERE server=?1 AND channel=?2
                     AND (provider=?6 AND identity=?5 OR profile_id=?3 AND added_at>?7-?10))
                   AND EXISTS(SELECT 1 FROM profiles WHERE server=?1 AND id=?3)
                   AND NOT EXISTS(SELECT 1 FROM subwave_opt_out WHERE server=?1 AND profile_id=?3)",
                params![key.0,key.1,profile,link.url,link.identity,link.provider,now,queue_limit,user_limit,cooldown],
            )? > 0;
            if changed {
                tx.execute(
                    "UPDATE subwave_sessions SET last_active=?3 WHERE server=?1 AND channel=?2",
                    params![key.0, key.1, now],
                )?;
            }
            tx.commit()?;
            ResultValue::Changed(changed)
        }
        Operation::Drop(id) => ResultValue::Changed(
            conn.execute(
                "DELETE FROM subwave_queue WHERE server=?1 AND channel=?2 AND id=?3",
                params![key.0, key.1, id],
            )? > 0,
        ),
        Operation::Vote(profile, threshold) => {
            let tx = conn.transaction()?;
            tx.execute(
                "INSERT OR IGNORE INTO subwave_skip_votes
                 SELECT ?1,?2,?3 WHERE EXISTS(SELECT 1 FROM subwave_sessions WHERE server=?1 AND channel=?2
                   AND state='running' AND ends_at>0)
                 AND EXISTS(SELECT 1 FROM profiles WHERE server=?1 AND id=?3)
                 AND NOT EXISTS(SELECT 1 FROM subwave_opt_out WHERE server=?1 AND profile_id=?3)",
                params![key.0,key.1,profile],
            )?;
            let skipped = tx.execute(
                "UPDATE subwave_sessions SET ends_at=0 WHERE server=?1 AND channel=?2 AND state='running'
                 AND ends_at>0 AND (SELECT count(*) FROM subwave_skip_votes WHERE server=?1 AND channel=?2)>=?3",
                params![key.0,key.1,threshold],
            )? > 0;
            tx.commit()?;
            ResultValue::Changed(skipped)
        }
        Operation::Tick {
            now,
            timeout,
            fallback,
            max_duration,
            mut query,
            bucket,
            repeat,
        } => {
            let tx = conn.transaction()?;
            let session = state(&tx, &room)?;
            if session.state != "running" || session.mode == "archivist" {
                return Ok(idle(0));
            }
            if session.ends_at > now {
                return Ok(idle(session.ends_at));
            }
            if timeout > 0 && now.saturating_sub(session.last_active) >= timeout {
                tx.execute("UPDATE subwave_sessions SET state='paused', ends_at=0 WHERE server=?1 AND channel=?2", key)?;
                tx.commit()?;
                return Ok(idle(0));
            }
            let queued = pop_queue(&tx, &room, max_duration)?;
            let selection = match queued {
                Some(selection) => Some(selection),
                None if session.mode == "jukebox" => None,
                None => {
                    query.channel = match session.scope.as_str() {
                        "global" => None,
                        "here" => Some(room.channel.clone()),
                        _ => query.channel,
                    };
                    let bucket = if session.mode == "discovery" {
                        Bucket::Discover
                    } else {
                        bucket
                    };
                    library::pick(
                        &tx,
                        query,
                        &room.channel,
                        max_duration,
                        bucket,
                        repeat,
                        session.mode == "after_hours",
                    )?
                }
            };
            let Some((url, label, known)) = selection else {
                return Ok(idle(now + 60));
            };
            let duration = known
                .filter(|d| *d > 0)
                .unwrap_or(fallback)
                .min(max_duration);
            let ends_at = now + duration;
            tx.execute(
                "UPDATE subwave_sessions SET ends_at=?3 WHERE server=?1 AND channel=?2",
                params![key.0, key.1, ends_at],
            )?;
            tx.execute(
                "DELETE FROM subwave_skip_votes WHERE server=?1 AND channel=?2",
                key,
            )?;
            tx.execute(
                "INSERT INTO subwave_radio_history(server,channel,url,started_at,ends_at) VALUES(?1,?2,?3,?4,?5)",
                params![key.0,key.1,url,now,ends_at],
            )?;
            tx.execute(
                "DELETE FROM subwave_radio_history WHERE server=?1 AND channel=?2 AND id NOT IN(
                  SELECT id FROM subwave_radio_history WHERE server=?1 AND channel=?2 ORDER BY id DESC LIMIT 1000)",
                key,
            )?;
            tx.commit()?;
            ResultValue::Playback {
                ends_at,
                url: Some(url),
                label: Some(label),
                duration,
            }
        }
    })
}

pub(super) type Selection = (String, String, Option<i64>);

fn pop_queue(tx: &Transaction<'_>, room: &Room, max_duration: i64) -> Result<Option<Selection>> {
    tx.execute(
        "DELETE FROM subwave_queue WHERE server=?1 AND channel=?2 AND EXISTS(
           SELECT 1 FROM subwave_links l JOIN subwave_recordings r ON r.id=l.recording_id
           WHERE l.provider=subwave_queue.provider AND l.identity=subwave_queue.identity
           AND r.duration_seconds>?3)",
        params![room.server, room.channel, max_duration],
    )?;
    let row = tx.query_row(
        "SELECT q.id,q.url,coalesce(a.name || ' — ' || r.title,r.title,q.provider),r.duration_seconds
         FROM subwave_queue q
         LEFT JOIN subwave_links l ON l.provider=q.provider AND l.identity=q.identity
         LEFT JOIN subwave_recordings r ON r.id=l.recording_id
         LEFT JOIN subwave_artists a ON a.id=r.artist_id
         WHERE q.server=?1 AND q.channel=?2 AND coalesce(r.duration_seconds,0)<=?3
         ORDER BY q.id LIMIT 1",
        params![room.server,room.channel,max_duration],
        |r| Ok((r.get::<_,i64>(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
    ).optional()?;
    if let Some((id, url, label, duration)) = row {
        tx.execute("DELETE FROM subwave_queue WHERE id=?1", [id])?;
        Ok(Some((url, label, duration)))
    } else {
        Ok(None)
    }
}

fn idle(ends_at: i64) -> ResultValue {
    ResultValue::Playback {
        ends_at,
        url: None,
        label: None,
        duration: 0,
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Bucket {
    Favorites,
    Discover,
    Forgotten,
    Wildcard,
}

fn bucket(weights: [u32; 4], roll: u32) -> Bucket {
    let mut offset = roll % weights.iter().sum::<u32>().max(1);
    for (weight, bucket) in weights.into_iter().zip([
        Bucket::Favorites,
        Bucket::Discover,
        Bucket::Forgotten,
        Bucket::Wildcard,
    ]) {
        if offset < weight {
            return bucket;
        }
        offset -= weight;
    }
    Bucket::Wildcard
}

fn number(ctx: &HostCtx, room: &Room, key: &str, fallback: i64) -> i64 {
    value(&ctx.settings, &room.server, &room.channel, key)
        .and_then(|v| v.parse().ok())
        .unwrap_or(fallback)
}

fn allowed(ctx: &HostCtx, room: &Room) -> bool {
    enabled(&ctx.settings, &room.server, &room.channel, "radio")
}

fn request(ctx: &HostCtx, room: &Room, op: Operation) -> Result<ResultValue> {
    let Response::Radio(result) = ctx
        .db
        .subwave_blocking(Request::Radio(room.clone(), Box::new(op)))?
    else {
        unreachable!()
    };
    Ok(result)
}

fn job_id(room: &Room) -> String {
    let digest = ring::digest::digest(
        &ring::digest::SHA256,
        format!("{}\0{}", room.server, room.channel).as_bytes(),
    );
    format!(
        "radio:{}",
        digest.as_ref()[..16]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    )
}

fn schedule(ctx: &HostCtx, room: &Room, due: i64) -> Result<()> {
    ctx.scheduler.set_blocking(
        "subwave",
        ScheduleSet {
            id: job_id(room),
            server: room.server.clone(),
            channel: room.channel.clone(),
            owner_profile_id: None,
            due_at: due,
            payload: uuid::Uuid::new_v4().to_string(),
        },
    )
}

pub(super) fn timer(
    ctx: &HostCtx,
    server: String,
    channel: String,
    id: &str,
    now: i64,
) -> Result<Vec<SubwaveLine>> {
    let room = Room { server, channel };
    if id != job_id(&room) {
        return Ok(Vec::new());
    }
    let ResultValue::State(state) = request(ctx, &room, Operation::State)? else {
        unreachable!()
    };
    if state.state != "running" || state.mode == "archivist" {
        return Ok(Vec::new());
    }
    // Persist a recovery wake before changing playback. A replacement is considered distinct
    // by the scheduler even if its due time equals the previous wake's due time.
    if !allowed(ctx, &room) || crate::members::list(&room.server, &room.channel).is_empty() {
        schedule(ctx, &room, now + 60)?;
        return Ok(Vec::new());
    }
    schedule(ctx, &room, now + 60)?;
    let mut bytes = [0; 4];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| anyhow::anyhow!("radio entropy unavailable"))?;
    let weights = [
        "weight_favorites",
        "weight_discovery",
        "weight_forgotten",
        "weight_wildcard",
    ]
    .into_iter()
    .zip([40, 25, 20, 15])
    .map(|(key, fallback)| number(ctx, &room, key, fallback) as u32)
    .collect::<Vec<_>>();
    let mut query = library::query_defaults(&ctx.db, &ctx.settings, &room.server, &room.channel);
    query.include_ai = enabled(&ctx.settings, &room.server, &room.channel, "ai_radio");
    query.channel_policy = "global_radio";
    let ResultValue::Playback {
        ends_at,
        url,
        label,
        duration,
    } = request(
        ctx,
        &room,
        Operation::Tick {
            now,
            query,
            repeat: number(ctx, &room, "repeat_window", 10),
            timeout: number(ctx, &room, "idle_seconds", 0),
            fallback: number(ctx, &room, "fallback_duration", 210),
            max_duration: number(ctx, &room, "max_duration", 1200),
            bucket: bucket(
                [weights[0], weights[1], weights[2], weights[3]],
                u32::from_le_bytes(bytes),
            ),
        },
    )?
    else {
        unreachable!()
    };
    if ends_at == 0 {
        ctx.scheduler.cancel_blocking("subwave", &job_id(&room))?;
    } else if ends_at != now + 60 {
        schedule(ctx, &room, ends_at.max(now + 2))?;
    }
    if let (Some(url), Some(label)) = (url, label) {
        Ok(vec![line(
            "playing",
            "Subwave is playing {title} ({duration}) · {url}",
            [
                ("title", label),
                ("duration", duration_text(duration)),
                ("url", url),
            ],
        )])
    } else {
        Ok(Vec::new())
    }
}

fn duration_text(seconds: i64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

pub(super) fn command(
    ctx: &HostCtx,
    server: String,
    channel: String,
    msg: &MessagePayload,
    now: i64,
) -> Result<Vec<SubwaveLine>> {
    let room = Room { server, channel };
    let args = msg.text.split_whitespace().skip(1).collect::<Vec<_>>();
    let admin = msg.role.is_some_and(|role| role.satisfies(Role::Admin));
    if !allowed(ctx, &room) && !(admin && matches!(args.as_slice(), ["stop" | "pause"])) {
        return Ok(vec![line(
            "radio_disabled",
            "Subwave radio is disabled in this channel.",
            [],
        )]);
    }
    let mut wake = false;
    let mut cancel = false;
    let op = match args.as_slice() {
        [] | ["now"] => Operation::State,
        ["queue"] => Operation::Queue,
        ["queue", "remove", id] if admin => {
            let Ok(id) = id.parse() else {
                return Ok(vec![usage()]);
            };
            Operation::Drop(id)
        }
        ["queue", input @ ..] if !input.is_empty() && !msg.user_id.is_empty() => {
            let phrase = input.join(" ");
            if phrase.len() > 768 || phrase.chars().any(char::is_control) {
                return Ok(vec![usage()]);
            }
            let direct = links::normalize(&phrase);
            let link = if direct.as_ref().is_some_and(|link| link.kind == "track") {
                direct
            } else {
                let mut query =
                    library::query_defaults(&ctx.db, &ctx.settings, &room.server, &room.channel);
                query.channel_policy = "global_radio";
                query.include_ai = enabled(&ctx.settings, &room.server, &room.channel, "ai_radio");
                query.view = library::View::Search;
                query.limit = 2;
                query.argument = direct.as_ref().map_or(phrase, |l| l.url.clone());
                let ResultValue::State(session) = request(ctx, &room, Operation::State)? else {
                    unreachable!()
                };
                match session.scope.as_str() {
                    "global" => query.channel = None,
                    "here" => query.channel = Some(room.channel.clone()),
                    _ => {}
                }
                let Response::Rows(rows) = ctx.db.subwave_blocking(Request::Query(query))? else {
                    unreachable!()
                };
                match rows.as_slice() {
                    [row] => links::normalize(&row.url).filter(|link| link.kind != "album"),
                    _ => None,
                }
            };
            let Some(link) = link else {
                return Ok(vec![line("queue_link", "Queue a direct track URL or a unique archive match. Use !music search to narrow the results.", [])]);
            };
            if !enabled(&ctx.settings, &room.server, &room.channel, link.provider) {
                return Ok(vec![line(
                    "queue_provider",
                    "That track provider is disabled here.",
                    [],
                )]);
            }
            wake = true;
            Operation::Add {
                link,
                profile: msg.user_id.clone(),
                now,
                queue_limit: number(ctx, &room, "queue_limit", 30),
                user_limit: number(ctx, &room, "user_queue_limit", 4),
                cooldown: number(ctx, &room, "queue_cooldown", 10),
            }
        }
        ["start" | "resume" | "skip"] if admin => {
            wake = true;
            Operation::Control(
                match args[0] {
                    "start" => Control::Start,
                    "resume" => Control::Resume,
                    _ => Control::Skip,
                },
                now,
            )
        }
        ["stop" | "pause"] if admin => {
            cancel = true;
            Operation::Control(
                if args[0] == "stop" {
                    Control::Stop
                } else {
                    Control::Pause
                },
                now,
            )
        }
        ["mode", mode @ ("archivist" | "radio" | "discovery" | "jukebox" | "after_hours")]
            if admin =>
        {
            wake = true;
            Operation::Control(Control::Mode((*mode).into()), now)
        }
        ["scope", scope @ ("here" | "global" | "default")] if admin => {
            Operation::Control(Control::Scope((*scope).into()), now)
        }
        ["skip"] if !msg.user_id.is_empty() => {
            let threshold = number(ctx, &room, "skip_votes", 3);
            if threshold == 0 {
                return Ok(vec![usage()]);
            }
            let ResultValue::Changed(skipped) =
                request(ctx, &room, Operation::Vote(msg.user_id.clone(), threshold))?
            else {
                unreachable!()
            };
            if skipped {
                schedule(ctx, &room, now + 2)?;
            }
            return Ok(vec![if skipped {
                line("skip_voted", "Skip vote passed.", [])
            } else {
                line(
                    "skip_vote",
                    "Skip needs {count} distinct votes while a track is playing.",
                    [("count", threshold.to_string())],
                )
            }]);
        }
        _ => return Ok(vec![usage()]),
    };
    if wake {
        schedule(ctx, &room, now + 2)?;
    }
    let result = request(ctx, &room, op)?;
    if cancel {
        ctx.scheduler.cancel_blocking("subwave", &job_id(&room))?;
    }
    Ok(match result {
        ResultValue::State(state) => {
            if state.state == "running" && state.ends_at > now {
                vec![line(
                    "now",
                    "Subwave is on air in {mode} mode · {remaining} remaining · {url}",
                    [
                        ("mode", state.mode),
                        ("remaining", duration_text(state.ends_at - now)),
                        ("url", state.url.unwrap_or_default()),
                    ],
                )]
            } else {
                vec![line(
                    "radio_state",
                    "Subwave radio is {state}.",
                    [(
                        "state",
                        if state.state.is_empty() {
                            "stopped".into()
                        } else {
                            state.state
                        },
                    )],
                )]
            }
        }
        ResultValue::Queue(queue) if queue.is_empty() => {
            vec![line("queue_empty", "The Subwave queue is empty.", [])]
        }
        ResultValue::Queue(queue) => queue
            .into_iter()
            .map(|(id, url)| {
                line(
                    "queue_row",
                    "Queue #{id} · {url}",
                    [("id", id.to_string()), ("url", url)],
                )
            })
            .collect(),
        ResultValue::Changed(true) => {
            vec![line("radio_updated", "Subwave radio saved the change.", [])]
        }
        ResultValue::Changed(false) => vec![line(
            "radio_unchanged",
            "Subwave radio found no matching change or the queue limit was reached.",
            [],
        )],
        _ => unreachable!(),
    })
}

fn usage() -> SubwaveLine {
    line("radio_usage", "Use !radio now, queue, queue <track URL>, or skip. Operators can start, stop, pause, resume, set mode/scope, and remove queue entries.",[])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights_partition_the_roll() {
        let weights = [40, 25, 20, 15];
        assert_eq!(bucket(weights, 39), Bucket::Favorites);
        assert_eq!(bucket(weights, 40), Bucket::Discover);
        assert_eq!(bucket(weights, 65), Bucket::Forgotten);
        assert_eq!(bucket(weights, 85), Bucket::Wildcard);
        assert_eq!(bucket([0, 0, 0, 0], 123), Bucket::Wildcard);
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;
    use crate::subwave::library::tests::{archive_fixture, query};

    #[test]
    fn overdue_playback_advances_once_and_never_inflates_shares() {
        let mut conn = archive_fixture();
        let room = Room {
            server: "net".into(),
            channel: "#music".into(),
        };
        apply(
            &mut conn,
            room.clone(),
            Operation::Control(Control::Start, 100),
        )
        .unwrap();
        let tick = |now| Operation::Tick {
            now,
            timeout: 0,
            fallback: 210,
            max_duration: 180,
            query: library::Query {
                channel_policy: "global_radio",
                ..query()
            },
            bucket: Bucket::Favorites,
            repeat: 5,
        };
        let ResultValue::Playback {
            ends_at,
            url: Some(first),
            ..
        } = apply(&mut conn, room.clone(), tick(100)).unwrap()
        else {
            panic!("first selection");
        };
        assert!((220..=280).contains(&ends_at));
        let ResultValue::Playback {
            url: Some(second),
            ends_at,
            ..
        } = apply(&mut conn, room.clone(), tick(800)).unwrap()
        else {
            panic!("recovered selection");
        };
        assert_ne!(first, second);
        assert!(ends_at > 800);
        let ResultValue::Playback { url: None, .. } = apply(&mut conn, room, tick(800)).unwrap()
        else {
            panic!("duplicate timer announced another song");
        };
        let submissions: i64 = conn
            .query_row("SELECT count(*) FROM subwave_submissions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(submissions, 4);
    }
}
