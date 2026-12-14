//! Host-owned SQLite and network services for the Subwave WASM module.

mod duel;
mod library;
mod links;
mod providers;
mod radio;
pub(crate) mod store;

use std::collections::HashMap;
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::Result;
use chrono::{TimeZone, Timelike};
use jeeves_abi::{Event, EventEnvelope, SubwaveLine};
use rusqlite::Connection;

use crate::db::DbHandle;
use crate::log_bus::LogBus;
use crate::settings::SharedSettingRegistry;

use links::Link;
pub(crate) use providers::Metadata;

#[derive(Debug)]
pub(crate) struct Submission {
    server: String,
    channel: String,
    channel_key: String,
    profile_id: String,
    timestamp: i64,
    local_hour: i64,
    local_date: String,
    source: &'static str,
    event_id: Option<String>,
    link: Link,
}

pub(crate) enum Request {
    Duel(String, String, duel::Action),
    Radio(radio::Room, Box<radio::Operation>),
    Insert(Submission),
    Enrich(String, Metadata),
    Query(library::Query),
    Change {
        server: String,
        channel: String,
        profile: String,
        change: library::Change,
    },
}

pub(crate) enum Response {
    Duel(Vec<SubwaveLine>),
    Radio(radio::ResultValue),
    Inserted(bool),
    Enriched,
    Rows(Vec<library::Row>),
    Changed(bool),
}

pub(crate) fn apply(conn: &mut Connection, request: Request) -> Result<Response> {
    match request {
        Request::Duel(server, channel, action) => Ok(Response::Duel(duel::apply(
            conn, &server, &channel, action,
        )?)),
        Request::Radio(room, op) => Ok(Response::Radio(radio::apply(conn, room, *op)?)),
        Request::Insert(submission) => Ok(Response::Inserted(store::insert(conn, &submission)?)),
        Request::Enrich(identity, metadata) => {
            store::enrich(conn, &identity, metadata)?;
            Ok(Response::Enriched)
        }
        Request::Query(query) => Ok(Response::Rows(library::rows(conn, query)?)),
        Request::Change {
            server,
            channel,
            profile,
            change,
        } => Ok(Response::Changed(library::change(
            conn, &server, &channel, &profile, change,
        )?)),
    }
}

fn value(
    settings: &SharedSettingRegistry,
    server: &str,
    channel: &str,
    key: &str,
) -> Option<String> {
    settings
        .lock()
        .unwrap()
        .effective("subwave", key, Some(server), Some(channel))
}

fn enabled(settings: &SharedSettingRegistry, server: &str, channel: &str, key: &str) -> bool {
    value(settings, server, channel, key).as_deref() == Some("true")
}

pub(crate) fn handle(
    ctx: &crate::modules::HostCtx,
    env: EventEnvelope,
    now: i64,
) -> Result<Vec<SubwaveLine>> {
    let db = &ctx.db;
    let settings = &ctx.settings;
    let log = &ctx.log;
    let msg = match env.event {
        Event::Message(msg) => msg,
        Event::Timer { id, channel, .. } => {
            return radio::timer(ctx, env.server, channel, &id, now)
        }
        _ => return Ok(Vec::new()),
    };
    let server = env.server;
    let channel = db.irc_casefold(&server, &msg.target);
    let text = msg.text.trim();
    let command = text
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if matches!(command.as_str(), "!music" | "!radio") {
        if msg.is_private {
            return Ok(vec![line(
                "channel_only",
                "Use Subwave commands in a channel.",
                [],
            )]);
        }
        if !enabled(settings, &server, &channel, "commands") {
            return Ok(Vec::new());
        }
        if command == "!radio" {
            return radio::command(ctx, server, channel, &msg, now);
        }
        return library::command(db, settings, &server, &channel, &msg, now);
    }
    if msg.is_private
        || msg.is_action
        || text.starts_with('!')
        || msg.user_id.is_empty()
        || !enabled(settings, &server, &channel, "enabled")
        || !text.contains("://")
    {
        return Ok(Vec::new());
    }
    let limit = value(settings, &server, &channel, "links_per_message")
        .and_then(|value| value.parse().ok())
        .unwrap_or(3);
    let ai_accounts = value(settings, &server, &channel, "ai_accounts").unwrap_or_default();
    let source = if msg.tags.iter().any(|(key, account)| {
        key == "account"
            && account.as_ref().is_some_and(|account| {
                account != "*"
                    && ai_accounts.split(',').map(str::trim).any(|name| {
                        !name.is_empty()
                            && db.irc_casefold(&server, name) == db.irc_casefold(&server, account)
                    })
            })
    }) {
        "ai"
    } else {
        "human"
    };
    let event_id = msg
        .tags
        .iter()
        .find(|(key, _)| key == "msgid")
        .and_then(|(_, value)| value.as_ref())
        .filter(|value| !value.is_empty() && value.len() <= 128)
        .cloned();
    let timestamp = msg
        .tags
        .iter()
        .find(|(key, _)| key == "time")
        .and_then(|(_, value)| value.as_deref())
        .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
        .map_or(now, |time| time.timestamp().min(now));
    let local = library::timezone(settings, &server, &channel)
        .timestamp_opt(timestamp, 0)
        .single();
    let local_hour = local.as_ref().map_or(0, |local| i64::from(local.hour()));
    let local_date = local.map_or_else(String::new, |local| local.date_naive().to_string());
    let mut saved = 0;
    for link in links::extract(text, limit) {
        if !enabled(settings, &server, &channel, link.provider) {
            continue;
        }
        let share = Submission {
            server: server.clone(),
            channel: msg.target.clone(),
            channel_key: channel.clone(),
            profile_id: msg.user_id.clone(),
            timestamp,
            local_hour,
            local_date: local_date.clone(),
            source,
            event_id: event_id.clone(),
            link,
        };
        if share.link.provider == "youtube" {
            enqueue(Job {
                db: db.clone(),
                settings: settings.clone(),
                log: log.clone(),
                task: Task::Youtube(Box::new(share)),
            });
            continue;
        }
        let apple = (share.link.provider == "apple"
            && enabled(settings, &server, &channel, "apple_lookup"))
        .then(|| (share.link.identity.clone(), apple_country(&share.link)));
        if let Response::Inserted(true) = db.subwave_blocking(Request::Insert(share))? {
            saved += 1;
            if let Some((identity, country)) = apple {
                enqueue(Job {
                    db: db.clone(),
                    settings: settings.clone(),
                    log: log.clone(),
                    task: Task::Apple { identity, country },
                });
            }
        }
    }
    if saved > 0 && enabled(settings, &server, &channel, "acknowledge") {
        Ok(vec![line(
            "saved",
            "Subwave archived the music links · count {count}.",
            [("count", saved.to_string())],
        )])
    } else {
        Ok(Vec::new())
    }
}

fn apple_country(link: &Link) -> String {
    link.url
        .trim_start_matches("https://music.apple.com/")
        .split('/')
        .next()
        .unwrap_or("us")
        .into()
}

pub(super) fn line<const N: usize>(
    key: &str,
    default: &str,
    vars: [(&str, String); N],
) -> SubwaveLine {
    SubwaveLine {
        key: format!("subwave.{key}"),
        default: default.into(),
        vars: vars
            .into_iter()
            .map(|(key, value)| (key.into(), value))
            .collect(),
    }
}

enum Task {
    Youtube(Box<Submission>),
    Apple { identity: String, country: String },
}

struct Job {
    db: DbHandle,
    settings: SharedSettingRegistry,
    log: LogBus,
    task: Task,
}

fn enqueue(job: Job) {
    static WORKER: OnceLock<mpsc::SyncSender<Job>> = OnceLock::new();
    let worker = WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel(32);
        std::thread::spawn(move || provider_worker(rx));
        tx
    });
    if let Err(mpsc::TrySendError::Full(job)) = worker.try_send(job) {
        static LAST_QUEUE_LOG: Mutex<Option<Instant>> = Mutex::new(None);
        let mut last = LAST_QUEUE_LOG.lock().unwrap();
        if last.is_none_or(|when| when.elapsed() >= Duration::from_secs(30)) {
            *last = Some(Instant::now());
            job.log
                .info("subwave", "metadata queue full; deferred link omitted");
        }
    }
}

fn provider_worker(rx: mpsc::Receiver<Job>) {
    let mut apple_requests = HashMap::new();
    let mut last_apple: Option<Instant> = None;
    let mut last_youtube: Option<Instant> = None;
    while let Ok(job) = rx.recv() {
        let result = match job.task {
            Task::Apple { identity, country } => {
                apple_requests
                    .retain(|_, sent: &mut Instant| sent.elapsed() < Duration::from_secs(600));
                if apple_requests.contains_key(&(identity.clone(), country.clone())) {
                    continue;
                }
                throttle(&mut last_apple, Duration::from_secs(4));
                apple_requests.insert((identity.clone(), country.clone()), Instant::now());
                providers::apple(&identity, &country).map_or(Ok(Response::Enriched), |metadata| {
                    job.db.subwave_blocking(Request::Enrich(identity, metadata))
                })
            }
            Task::Youtube(share) => (|| {
                if !enabled(&job.settings, &share.server, &share.channel_key, "enabled")
                    || !enabled(&job.settings, &share.server, &share.channel_key, "youtube")
                {
                    return Ok(Response::Inserted(false));
                }
                let key = job.db.config_get_blocking(crate::youtube::API_KEY_CONFIG)?;
                throttle(&mut last_youtube, Duration::from_secs(1));
                let lookup = crate::youtube::lookup(
                    std::slice::from_ref(&share.link.identity),
                    key.as_deref(),
                );
                if lookup.results.iter().any(|video| video.is_music)
                    && enabled(&job.settings, &share.server, &share.channel_key, "enabled")
                    && enabled(&job.settings, &share.server, &share.channel_key, "youtube")
                {
                    job.db.subwave_blocking(Request::Insert(*share))
                } else {
                    Ok(Response::Inserted(false))
                }
            })(),
        };
        if result.is_err() {
            job.log.error("subwave", "metadata write failed");
        }
    }
}

fn throttle(last: &mut Option<Instant>, interval: Duration) {
    if let Some(last) = last {
        std::thread::sleep(interval.saturating_sub(last.elapsed()));
    }
    *last = Some(Instant::now());
}

pub(crate) fn admin(
    ctx: &crate::modules::HostCtx,
    request: jeeves_abi::ModuleAdminCommandRequest,
    now: i64,
) -> Result<Vec<SubwaveLine>> {
    let mut words = request.args.split_whitespace();
    let Some(channel) = words
        .next()
        .filter(|name| name.starts_with(['#', '&']) && name.len() <= 100)
    else {
        return Ok(vec![line(
            "admin_usage",
            "Use subwave <server> <#channel> music|radio|providers [args].",
            [],
        )]);
    };
    let channel = ctx.db.irc_casefold(&request.server, channel);
    let command = words.next().unwrap_or("music");
    if command == "providers" {
        let key = ctx.db.config_get_blocking(crate::youtube::API_KEY_CONFIG)?;
        let youtube_ready = enabled(&ctx.settings, &request.server, &channel, "youtube")
            && crate::youtube::configured(key.as_deref());
        let apple_lookup = enabled(&ctx.settings, &request.server, &channel, "apple_lookup");
        return Ok(vec![line(
            "providers",
            "YouTube classification configured: {youtube}. iTunes enrichment enabled: {apple}.",
            [
                ("youtube", youtube_ready.to_string()),
                ("apple", apple_lookup.to_string()),
            ],
        )]);
    }
    let msg = jeeves_abi::MessagePayload {
        target: channel.clone(),
        text: format!("!{command} {}", words.collect::<Vec<_>>().join(" ")),
        role: Some(jeeves_abi::Role::SuperAdmin),
        ..Default::default()
    };
    match command {
        "radio" => radio::command(ctx, request.server, channel, &msg, now),
        "music" => library::command(&ctx.db, &ctx.settings, &request.server, &channel, &msg, now),
        _ => Ok(vec![line(
            "admin_usage",
            "Use subwave <server> <#channel> music|radio|providers [args].",
            [],
        )]),
    }
}

fn allow_command(
    settings: &SharedSettingRegistry,
    server: &str,
    channel: &str,
    profile: &str,
    action: &'static str,
) -> bool {
    type RecentCommands = HashMap<(String, String, &'static str), Instant>;
    static COOLDOWNS: OnceLock<Mutex<RecentCommands>> = OnceLock::new();
    let seconds = value(settings, server, channel, "command_cooldown")
        .and_then(|v| v.parse().ok())
        .unwrap_or(5);
    if seconds == 0 {
        return true;
    }
    let mut seen = COOLDOWNS.get_or_init(Mutex::default).lock().unwrap();
    let now = Instant::now();
    seen.retain(|_, when| now.duration_since(*when) < Duration::from_secs(120));
    let key = (server.to_owned(), profile.to_owned(), action);
    if seen
        .get(&key)
        .is_some_and(|when| now.duration_since(*when) < Duration::from_secs(seconds))
    {
        return false;
    }
    if seen.len() >= 4096 {
        return false;
    }
    seen.insert(key, now);
    true
}
