//! Host functions exposed to every module — the "base" capability API. Each takes a single JSON
//! string argument and returns a string (empty for void operations). Defined with extism's
//! `host_fn!` macro, which handles the WASM memory marshalling.

use super::{default_irc_color, HostCtx};
use crate::action::{ChannelMode, Control, TransportAction};
use extism::host_fn;
use jeeves_abi::{
    AchievementOptOutRequest, AchievementPublicRequest, AchievementsGetRequest, AiChatRequest,
    AnimalImageRequest, AwardStatsRequest, Category, Channel, ChannelOperator,
    ChannelOperatorAction, ChannelOperatorMode, CommandInfo, CryptoQuoteRequest, DictionaryQuery,
    EconomyBalanceRequest, EconomyBalanceResponse, EconomyTransactionRequest, GeoQuery,
    GifSearchRequest, ImageGenStatusRequest, ImageGenSubmitRequest, IrcCasefold, KvGet, KvList,
    KvSet, Level, LocalTimeQuery, LogReq, MoneyConvertRequest, ProfileClear, ProfileKey,
    ProfileUpdate, RandomBytesRequest, RandomBytesResponse, RecentLinesRequest, ScheduleCancel,
    ScheduleList, ScheduleSet, SearchQuery, SendMessage, SendNotice, ServerQuery, SettingGet,
    ThemeReq, TranslateQuery, WeatherQuery, WikipediaQuery, WikiquoteQuery, YoutubeLookup,
    YoutubeSearch,
};

const ECONOMY_MODULE: &str = "gacha";

host_fn!(pub award_stats(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("award_stats")?;
    let req: AwardStatsRequest = serde_json::from_str(&input)?;
    let catalogs = ctx.achievements.lock().unwrap().iter().map(|(name, manifest)| (name.clone(), manifest.clone())).collect::<Vec<_>>();
    let manifest = catalogs.iter().find(|(name, _)| name == &ctx.module).map(|(_, manifest)| manifest.clone())
        .ok_or_else(|| anyhow::anyhow!("module '{}' has no achievement manifest", ctx.module))?;
    let response = ctx.db.achievement_award_blocking(&ctx.module, manifest, catalogs, req.clone(), now_secs())?;
    if !response.unlocked.is_empty() || !response.prestige.is_empty() {
        let completion = response.unlocked.iter().any(|unlock| unlock.module == "meta" && unlock.id == "whole_shooting_match");
        let unlocks = response.unlocked.iter().map(|u| u.name.clone()).collect::<Vec<_>>();
        let prestige = response.prestige.iter().map(|p| {
            let numeral = roman_rank(p.rank);
            if numeral.is_empty() { p.name.clone() } else { format!("{} {numeral}", p.name) }
        }).collect();
        queue_achievement_announcement(ctx.clone(), &req, unlocks, prestige, completion);
    }
    Ok(serde_json::to_string(&response)?)
});

host_fn!(pub game_participation(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("game_participation")?;
    let req: jeeves_abi::GameParticipationRequest = serde_json::from_str(&input)?;
    if req.profile_id.is_empty() || !req.channel.starts_with('#') { return Ok(String::new()); }
    let settings = ctx.settings.lock().unwrap();
    let channel = settings.effective("gacha", "allowance_channel", Some(&req.server), None).unwrap_or_else(|| "#games".into());
    let amount = settings.effective("gacha", "allowance_brass", Some(&req.server), None).and_then(|v| v.parse::<u64>().ok()).unwrap_or(50).min(1000);
    if amount == 0 || ctx.db.irc_casefold(&req.server, &channel) != ctx.db.irc_casefold(&req.server, &req.channel) { return Ok(String::new()); }
    let now = now_secs();
    let day = now.div_euclid(86400);
    ctx.db.allowance_blocking(Some((EconomyTransactionRequest {
        server: req.server, profile_id: req.profile_id, amount,
        event_id: format!("participation:{day}"), reason: "Daily participation allowance".into(),
    }, day)), now)?;
    Ok(String::new())
});

host_fn!(pub economy_balance(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let (db, req) = {
        let ctx = ctx.lock().unwrap();
        ctx.require("economy_balance")?;
        let req: EconomyBalanceRequest = serde_json::from_str(&input)?;
        (ctx.db.clone(), req)
    };
    if req.server.trim().is_empty() || req.profile_id.trim().is_empty() {
        return Err(anyhow::anyhow!("economy balance requires server and profile"));
    }
    let value = db
        .kv_get_blocking(
            ECONOMY_MODULE,
            &format!("economy:balance:{}:{}", req.server, req.profile_id),
        )?
        .unwrap_or_else(|| "0".into());
    let balance = value
        .parse::<u64>()
        .map_err(|_| anyhow::anyhow!("stored economy balance is malformed"))?;
    Ok(serde_json::to_string(&EconomyBalanceResponse { balance })?)
});

host_fn!(pub economy_award(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let (db, req) = {
        let ctx = ctx.lock().unwrap();
        ctx.require("economy_award")?;
        let req: EconomyTransactionRequest = serde_json::from_str(&input)?;
        (ctx.db.clone(), req)
    };
    if req.amount == 0 {
        return Err(anyhow::anyhow!("economy award must be positive"));
    }
    Ok(serde_json::to_string(&db.economy_change_blocking(req, false)?)?)
});

host_fn!(pub economy_spend(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let (db, req) = {
        let ctx = ctx.lock().unwrap();
        ctx.require("economy_spend")?;
        let req: EconomyTransactionRequest = serde_json::from_str(&input)?;
        (ctx.db.clone(), req)
    };
    if req.amount == 0 {
        return Err(anyhow::anyhow!("economy spend must be positive"));
    }
    Ok(serde_json::to_string(&db.economy_change_blocking(req, true)?)?)
});

host_fn!(pub achievement_optout(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    // Clone the db out of the lock before the blocking call, mirroring web_search/translate, so we
    // don't hold the HostCtx mutex across the DB-actor round-trip.
    let (db, req) = {
        let ctx = ctx.lock().unwrap();
        ctx.require("achievement_optout")?;
        let req: AchievementOptOutRequest = serde_json::from_str(&input)?;
        (ctx.db.clone(), req)
    };
    db.achievement_opt_out_blocking(&req.server, &req.profile_id, req.opt_out)?;
    Ok(String::new())
});

host_fn!(pub achievement_public(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let (db, req) = {
        let ctx = ctx.lock().unwrap();
        ctx.require("achievement_public")?;
        let req: AchievementPublicRequest = serde_json::from_str(&input)?;
        (ctx.db.clone(), req)
    };
    db.achievement_public_blocking(&req.server, &req.profile_id, req.public)?;
    Ok(String::new())
});

fn queue_achievement_announcement(
    ctx: HostCtx,
    req: &AwardStatsRequest,
    unlocks: Vec<String>,
    prestige: Vec<String>,
    completion: bool,
) {
    let key = format!("{}\0{}\0{}", req.server, req.profile_id, req.target);
    let first = {
        let mut queue = ctx.achievement_announcements.lock().unwrap();
        let entry =
            queue
                .entry(key.clone())
                .or_insert_with(|| super::PendingAchievementAnnouncement {
                    server: req.server.clone(),
                    target: req.target.clone(),
                    display_name: req.display_name.clone(),
                    unlocks: Vec::new(),
                    prestige: Vec::new(),
                    completion: false,
                });
        let first = entry.unlocks.is_empty() && entry.prestige.is_empty();
        entry.unlocks.extend(unlocks);
        entry.prestige.extend(prestige);
        entry.completion |= completion;
        first
    };
    if !first {
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(3));
        let Some(mut pending) = ctx.achievement_announcements.lock().unwrap().remove(&key) else {
            return;
        };
        let (theme_key, default, names, suffix) = announcement_text(&mut pending);
        let text = ctx.theme.lock().unwrap().resolve(
            "achievements",
            theme_key,
            &[default.into()],
            &[
                ("user".into(), pending.display_name),
                ("achievements".into(), names),
                ("more".into(), suffix),
            ],
        );
        let text = decorate_module_output(&ctx, &pending.server, &pending.target, text);
        dispatch_action(
            &ctx,
            &pending.server,
            TransportAction::Privmsg {
                target: pending.target,
                text,
            },
        );
    });
}

fn announcement_text(
    pending: &mut super::PendingAchievementAnnouncement,
) -> (&'static str, &'static str, String, String) {
    let only_prestige = pending.unlocks.is_empty() && !pending.prestige.is_empty();
    let mut names = std::mem::take(&mut pending.unlocks);
    names.append(&mut pending.prestige);
    let extra = names.len().saturating_sub(3);
    names.truncate(3);
    let suffix = if extra == 0 {
        String::new()
    } else {
        format!(" and {extra} more")
    };
    let (theme_key, default) = if pending.completion {
        (
            "completion",
            "{user} completed the required achievement catalog: {achievements}{more}!",
        )
    } else if only_prestige {
        ("prestige", "{user} attained {achievements}{more}.")
    } else {
        ("unlock", "{user} unlocked {achievements}{more}.")
    };
    (theme_key, default, names.join(", "), suffix)
}

fn roman_rank(rank: u64) -> String {
    if rank <= 1 {
        return String::new();
    }
    let mut value = rank.min(3_999);
    let mut out = String::new();
    for (number, numeral) in [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ] {
        while value >= number {
            value -= number;
            out.push_str(numeral);
        }
    }
    out
}

host_fn!(pub achievements_get(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("achievements_get")?;
    let req: AchievementsGetRequest = serde_json::from_str(&input)?;
    let (server, profile_id, filter) = match req {
        AchievementsGetRequest::Profile { server, profile_id } => (server, profile_id, None),
        AchievementsGetRequest::Catalog { server, profile_id, module } =>
            (server, profile_id.ok_or_else(|| anyhow::anyhow!("catalog progress requires profile_id"))?, module),
    };
    let manifests = ctx.achievements.lock().unwrap().iter()
        .filter(|(name, _)| filter.as_ref().is_none_or(|wanted| wanted == *name))
        .map(|(name, manifest)| (name.clone(), manifest.clone())).collect();
    Ok(serde_json::to_string(&ctx.db.achievements_get_blocking(&server, &profile_id, manifests)?)?)
});

host_fn!(pub achievement_board(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let (db, manifests) = {
        let ctx = ctx.lock().unwrap();
        ctx.require("achievements_get")?;
        let manifests = ctx.achievements.lock().unwrap().iter()
            .map(|(name, manifest)| (name.clone(), manifest.clone())).collect::<Vec<_>>();
        (ctx.db.clone(), manifests)
    };
    let req: jeeves_abi::AchievementBoardRequest = serde_json::from_str(&input)?;
    Ok(serde_json::to_string(&db.achievement_board_blocking(req, manifests)?)?)
});

host_fn!(pub cosmetic_grant(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let (db, module) = {
        let ctx = ctx.lock().unwrap();
        ctx.require("cosmetics")?;
        (ctx.db.clone(), ctx.module.clone())
    };
    let req: jeeves_abi::CosmeticGrantRequest = serde_json::from_str(&input)?;
    Ok(serde_json::to_string(&db.cosmetic_grant_blocking(&module, req, now_secs())?)?)
});

host_fn!(pub cosmetic_list(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let db = {
        let ctx = ctx.lock().unwrap();
        ctx.require("cosmetics")?;
        ctx.db.clone()
    };
    let req: jeeves_abi::CosmeticListRequest = serde_json::from_str(&input)?;
    Ok(serde_json::to_string(&db.cosmetic_list_blocking(&req.server, &req.profile_id)?)?)
});

host_fn!(pub cosmetic_wear(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let db = {
        let ctx = ctx.lock().unwrap();
        ctx.require("cosmetics")?;
        ctx.db.clone()
    };
    let req: jeeves_abi::CosmeticWearRequest = serde_json::from_str(&input)?;
    Ok(serde_json::to_string(&db.cosmetic_wear_blocking(&req.server, &req.profile_id, req.kind, req.id)?)?)
});

host_fn!(pub cosmetics_worn(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let db = {
        let ctx = ctx.lock().unwrap();
        ctx.require("cosmetics_read")?;
        ctx.db.clone()
    };
    let req: jeeves_abi::CosmeticsWornRequest = serde_json::from_str(&input)?;
    Ok(serde_json::to_string(&db.cosmetics_worn_blocking(&req.server, req.profile_ids)?)?)
});

fn now_secs() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Send an action to a named server's live IRC actor, logging if the server is unknown/offline.
fn dispatch_action(ctx: &HostCtx, server: &str, action: TransportAction) {
    let registry = ctx.registry.lock().unwrap();
    match registry.get(server) {
        Some(tx) => {
            if tx.try_send(action).is_err() {
                ctx.log.error(
                    "modules",
                    format!("{}: action dropped for '{server}'", ctx.module),
                );
            }
        }
        None => ctx.log.error(
            "modules",
            format!("{}: unknown/disconnected server '{server}'", ctx.module),
        ),
    }
}

/// Prefix module output with a readable label. IRC clients that support mIRC colors render the
/// label in the configured color; clients that do not still show a plain `[Module]` prefix.
fn decorate_module_output(ctx: &HostCtx, server: &str, target: &str, text: String) -> String {
    let channel = is_channel_target(target).then_some(target);
    let color = ctx
        .settings
        .lock()
        .unwrap()
        .effective(&ctx.module, "irc_color", Some(server), channel)
        .unwrap_or_else(|| default_irc_color(&ctx.module).into());
    format_module_output(&ctx.module, &color, text)
}

fn is_channel_target(target: &str) -> bool {
    matches!(target.as_bytes().first(), Some(b'#' | b'&' | b'+' | b'!'))
}

fn format_module_output(module: &str, color: &str, text: String) -> String {
    let Some(color) = irc_color_code(color) else {
        return text;
    };
    format!("\u{3}{color}[{}]\u{f} {text}", module_label(module))
}

fn irc_color_code(name: &str) -> Option<&'static str> {
    Some(match name {
        "white" => "00",
        "black" => "01",
        "blue" => "12",
        "green" => "03",
        "red" => "04",
        "maroon" => "05",
        "purple" => "06",
        "orange" => "07",
        "yellow" => "08",
        "light_green" => "09",
        "teal" => "10",
        "light_cyan" => "11",
        "light_blue" => "12",
        "pink" => "13",
        "gray" => "14",
        "light_gray" => "15",
        _ => return None,
    })
}

fn module_label(module: &str) -> String {
    match module {
        "ai" => "AI".into(),
        "youtube" => "YouTube".into(),
        _ => module
            .split(['_', '-'])
            .map(|word| {
                let mut chars = word.chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().chain(chars).collect(),
                    None => String::new(),
                }
            })
            .collect::<Vec<String>>()
            .join(" "),
    }
}

host_fn!(pub send_message(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("send_message")?;
    let req: SendMessage = serde_json::from_str(&input)?;
    if super::capture(&req.text) {
        return Ok(String::new());
    }
    let text = decorate_module_output(&ctx, &req.server, &req.target, req.text);
    dispatch_action(&ctx, &req.server, TransportAction::Privmsg { target: req.target, text });
    Ok(String::new())
});

host_fn!(pub send_notice(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("send_notice")?;
    let req: SendNotice = serde_json::from_str(&input)?;
    if super::capture(&req.text) {
        return Ok(String::new());
    }
    let text = decorate_module_output(&ctx, &req.server, &req.target, req.text);
    dispatch_action(&ctx, &req.server, TransportAction::Notice { target: req.target, text });
    Ok(String::new())
});

host_fn!(pub join(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("join")?;
    let req: Channel = serde_json::from_str(&input)?;
    dispatch_action(&ctx, &req.server, TransportAction::Join(req.channel));
    Ok(String::new())
});

host_fn!(pub part(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("part")?;
    let req: Channel = serde_json::from_str(&input)?;
    dispatch_action(&ctx, &req.server, TransportAction::Part(req.channel));
    Ok(String::new())
});

host_fn!(pub channel_operator(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("channel_operator")?;
    let req: ChannelOperator = serde_json::from_str(&input)?;
    validate_channel_operator(&req)?;
    let action = match req.action {
        ChannelOperatorAction::Mode { mode, adding, target } => TransportAction::ChannelMode {
            channel: req.channel,
            mode: match mode {
                ChannelOperatorMode::Ban => ChannelMode::Ban,
                ChannelOperatorMode::Op => ChannelMode::Op,
                ChannelOperatorMode::Halfop => ChannelMode::Halfop,
                ChannelOperatorMode::Voice => ChannelMode::Voice,
            },
            adding,
            target,
        },
        ChannelOperatorAction::Kick { nick, reason } => TransportAction::Kick {
            channel: req.channel,
            nick,
            reason,
        },
        ChannelOperatorAction::Topic { topic } => TransportAction::Topic {
            channel: req.channel,
            topic,
        },
    };
    dispatch_action(&ctx, &req.server, action);
    Ok(String::new())
});

fn validate_channel_operator(req: &ChannelOperator) -> anyhow::Result<()> {
    if !valid_irc_token(&req.channel, 100)
        || !matches!(req.channel.as_bytes().first(), Some(b'#' | b'&'))
    {
        anyhow::bail!("operator action requires a valid channel");
    }
    match &req.action {
        ChannelOperatorAction::Mode { target, .. } if !valid_irc_token(target, 200) => {
            anyhow::bail!("operator mode target is invalid")
        }
        ChannelOperatorAction::Kick { nick, reason } => {
            if !valid_irc_token(nick, 100) || !valid_irc_text(reason, 300) {
                anyhow::bail!("operator kick input is invalid");
            }
        }
        ChannelOperatorAction::Topic { topic } if !valid_irc_text(topic, 390) => {
            anyhow::bail!("operator topic is invalid")
        }
        _ => {}
    }
    Ok(())
}

fn valid_irc_token(value: &str, max_bytes: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_bytes
        && value
            .chars()
            .all(|ch| !ch.is_control() && !ch.is_whitespace())
}

fn valid_irc_text(value: &str, max_bytes: usize) -> bool {
    value.len() <= max_bytes
        && value
            .chars()
            .all(|ch| ch != '\r' && ch != '\n' && !ch.is_control())
}

host_fn!(pub kv_get(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("kv_get")?;
    let req: KvGet = serde_json::from_str(&input)?;
    let value = ctx.db.kv_get_blocking(&ctx.module, &req.key)?;
    Ok(value.unwrap_or_default())
});

host_fn!(pub kv_list(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("kv_list")?;
    let req: KvList = serde_json::from_str(&input)?;
    Ok(serde_json::to_string(&ctx.db.kv_list_module_prefix_blocking(
        &ctx.module,
        req.prefix.as_deref().unwrap_or(""),
    )?)?)
});

host_fn!(pub recent_lines(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("recent_lines")?;
    let req: RecentLinesRequest = serde_json::from_str(&input)?;
    Ok(serde_json::to_string(&ctx.recent.query(&req, now_secs()))?)
});

host_fn!(pub kv_set(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("kv_set")?;
    let req: KvSet = serde_json::from_str(&input)?;
    ctx.db.kv_set_blocking(&ctx.module, &req.key, &req.value)?;
    Ok(String::new())
});

host_fn!(pub setting_get(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("setting_get")?;
    let req: SettingGet = serde_json::from_str(&input)?;
    let value = ctx.settings
        .lock()
        .unwrap()
        .effective(
            &ctx.module,
            &req.key,
            req.server.as_deref(),
            req.channel.as_deref(),
        )
        .ok_or_else(|| anyhow::anyhow!("unknown setting '{}.{}'", ctx.module, req.key));
    value
});

host_fn!(pub schedule_set(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("schedule")?;
    let request: ScheduleSet = serde_json::from_str(&input)?;
    ctx.scheduler.set_blocking(&ctx.module, request)?;
    Ok(String::new())
});

host_fn!(pub schedule_cancel(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("schedule")?;
    let request: ScheduleCancel = serde_json::from_str(&input)?;
    Ok(ctx.scheduler.cancel_blocking(&ctx.module, &request.id)?.to_string())
});

host_fn!(pub schedule_list(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("schedule")?;
    let request: ScheduleList = serde_json::from_str(&input)?;
    let jobs = ctx.scheduler.list_blocking(
        &ctx.module,
        request.server.as_deref(),
        request.channel.as_deref(),
    )?;
    Ok(serde_json::to_string(&jobs)?)
});

host_fn!(pub log(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("log")?;
    let req: LogReq = serde_json::from_str(&input)?;
    ctx.log.log(req.level, req.category, ctx.module.clone(), req.message);
    Ok(String::new())
});

host_fn!(pub profile_ensure(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("profile_ensure")?;
    let key: ProfileKey = serde_json::from_str(&input)?;
    ctx.db.profile_ensure_blocking(&key.server, &key.nick, now_secs())?;
    Ok(String::new())
});

host_fn!(pub profile_get(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("profile_get")?;
    let key: ProfileKey = serde_json::from_str(&input)?;
    match ctx.db.profile_get_blocking(&key.server, &key.nick)? {
        Some(p) => Ok(serde_json::to_string(&p)?),
        None => Ok(String::new()),
    }
});

host_fn!(pub profile_set(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("profile_set")?;
    let upd: ProfileUpdate = serde_json::from_str(&input)?;
    ctx.db.profile_set_blocking(upd)?;
    Ok(String::new())
});

host_fn!(pub profile_clear(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("profile_clear")?;
    let req: ProfileClear = serde_json::from_str(&input)?;
    ctx.db.profile_clear_blocking(&req.server, &req.nick, &req.field)?;
    Ok(String::new())
});

host_fn!(pub geocode(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    ctx.lock().unwrap().require("geocode")?;
    let req: GeoQuery = serde_json::from_str(&input)?;
    match crate::geo::geocode(&req.query) {
        Some(r) => Ok(serde_json::to_string(&r)?),
        None => Ok(String::new()),
    }
});

host_fn!(pub weather(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    ctx.lock().unwrap().require("weather")?;
    let req: WeatherQuery = serde_json::from_str(&input)?;
    match crate::weather::weather(req.lat, req.lon) {
        Some(r) => Ok(serde_json::to_string(&r)?),
        None => Ok(String::new()),
    }
});

host_fn!(pub weather_alerts(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    ctx.lock().unwrap().require("weather_alerts")?;
    let req: WeatherQuery = serde_json::from_str(&input)?;
    Ok(serde_json::to_string(&crate::weather::alerts(req.lat, req.lon))?)
});

host_fn!(pub weatherlink_current(ud: HostCtx; _input: String) -> String {
    let ctx = ud.get()?;
    let db = {
        let ctx = ctx.lock().unwrap();
        ctx.require("weatherlink_current")?;
        ctx.db.clone()
    };
    let configured = |key: &str, env: &str| {
        db.config_get_blocking(key)
            .ok()
            .flatten()
            .or_else(|| std::env::var(env).ok())
    };
    let result = crate::weatherlink::current(
        configured(crate::weatherlink::API_KEY_CONFIG, "RUSTJEEVES_WEATHERLINK_API_KEY"),
        configured(crate::weatherlink::API_SECRET_CONFIG, "RUSTJEEVES_WEATHERLINK_API_SECRET"),
        configured(crate::weatherlink::STATION_ID_CONFIG, "RUSTJEEVES_WEATHERLINK_STATION_ID"),
        configured(crate::weatherlink::STATION_NAME_CONFIG, "RUSTJEEVES_WEATHERLINK_STATION_NAME"),
    );
    Ok(serde_json::to_string(&result)?)
});

host_fn!(pub local_time(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    ctx.lock().unwrap().require("local_time")?;
    let req: LocalTimeQuery = serde_json::from_str(&input)?;
    let result = match req.local {
        Some(wall) => crate::local_time::local_time_at(&req.timezone, wall),
        None => crate::local_time::local_time(
            &req.timezone,
            req.unix_seconds.unwrap_or_else(now_secs),
        ),
    };
    match result {
        Some(r) => Ok(serde_json::to_string(&r)?),
        None => Ok(String::new()),
    }
});

host_fn!(pub web_search(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let db = {
        let ctx = ctx.lock().unwrap();
        ctx.require("web_search")?;
        ctx.db.clone()
    };
    let req: SearchQuery = serde_json::from_str(&input)?;
    let api_key = db.config_get_blocking(crate::search::API_KEY_CONFIG)?;
    Ok(serde_json::to_string(&crate::search::search(&req.query, api_key.as_deref()))?)
});

host_fn!(pub gif_search(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let db = {
        let ctx = ctx.lock().unwrap();
        ctx.require("gif_search")?;
        ctx.db.clone()
    };
    let req: GifSearchRequest = serde_json::from_str(&input)?;
    let key = db.config_get_blocking(crate::gif::API_KEY_CONFIG)?;
    Ok(serde_json::to_string(&crate::gif::search(
        &req.query,
        req.limit,
        key.as_deref(),
    ))?)
});

host_fn!(pub image_gen_submit(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let db = {
        let ctx = ctx.lock().unwrap();
        ctx.require("image_gen")?;
        ctx.db.clone()
    };
    let req: ImageGenSubmitRequest = serde_json::from_str(&input)?;
    let key = db.config_get_blocking(crate::gen::API_KEY_CONFIG)?;
    Ok(serde_json::to_string(&crate::gen::submit(
        &req.prompt,
        key.as_deref(),
    ))?)
});

host_fn!(pub image_gen_status(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let db = {
        let ctx = ctx.lock().unwrap();
        ctx.require("image_gen")?;
        ctx.db.clone()
    };
    let req: ImageGenStatusRequest = serde_json::from_str(&input)?;
    let key = db.config_get_blocking(crate::gen::API_KEY_CONFIG)?;
    Ok(serde_json::to_string(&crate::gen::status(
        &req.job_id,
        key.as_deref(),
    ))?)
});

host_fn!(pub dictionary_lookup(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    ctx.lock().unwrap().require("dictionary_lookup")?;
    let req: DictionaryQuery = serde_json::from_str(&input)?;
    Ok(serde_json::to_string(&crate::dictionary::lookup(&req.word))?)
});

host_fn!(pub channel_members(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let db = {
        let ctx = ctx.lock().unwrap();
        ctx.require("channel_members")?;
        ctx.db.clone()
    };
    let req: Channel = serde_json::from_str(&input)?;
    let folded = db.irc_casefold(&req.server, &req.channel);
    Ok(serde_json::to_string(&crate::members::list(&req.server, &folded))?)
});

host_fn!(pub money_convert(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    ctx.lock().unwrap().require("money")?;
    let req: MoneyConvertRequest = serde_json::from_str(&input)?;
    Ok(serde_json::to_string(&crate::money::convert(&req))?)
});

host_fn!(pub crypto_quote(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    ctx.lock().unwrap().require("money")?;
    let req: CryptoQuoteRequest = serde_json::from_str(&input)?;
    Ok(serde_json::to_string(&crate::money::quote(&req))?)
});

host_fn!(pub animal_image(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    ctx.lock().unwrap().require("animal_image")?;
    let req: AnimalImageRequest = serde_json::from_str(&input)?;
    Ok(serde_json::to_string(&crate::animal::fetch(&req))?)
});

host_fn!(pub wikipedia_lookup(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    ctx.lock().unwrap().require("wikipedia_lookup")?;
    let req: WikipediaQuery = serde_json::from_str(&input)?;
    Ok(serde_json::to_string(&crate::wikipedia::lookup(&req.query))?)
});

host_fn!(pub trivia_fetch(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    ctx.lock().unwrap().require("trivia_fetch")?;
    let req: jeeves_abi::TriviaFetchRequest = serde_json::from_str(&input)?;
    Ok(serde_json::to_string(&crate::trivia::fetch(&req))?)
});

host_fn!(pub wikiquote(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    ctx.lock().unwrap().require("wikiquote")?;
    let req: WikiquoteQuery = serde_json::from_str(&input)?;
    Ok(serde_json::to_string(&crate::wikiquote::lookup(&req))?)
});

// Etymology shares the dictionary capability: same provider family, same kind of lookup.
host_fn!(pub etymology_lookup(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    ctx.lock().unwrap().require("dictionary_lookup")?;
    let req: DictionaryQuery = serde_json::from_str(&input)?;
    Ok(serde_json::to_string(&crate::dictionary::etymology(&req.word))?)
});

host_fn!(pub translate(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let db = {
        let ctx = ctx.lock().unwrap();
        ctx.require("translate")?;
        ctx.db.clone()
    };
    let req: TranslateQuery = serde_json::from_str(&input)?;
    let api_key = db.config_get_blocking(crate::deepl::API_KEY_CONFIG)?;
    Ok(serde_json::to_string(&crate::deepl::translate(&req, api_key.as_deref()))?)
});

host_fn!(pub link_title(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    ctx.lock().unwrap().require("link_title")?;
    let req: jeeves_abi::LinkTitleRequest = serde_json::from_str(&input)?;
    Ok(serde_json::to_string(&crate::link_title::fetch(&req.url))?)
});

/// Modules whose commands are never run on someone else's behalf.
const UNRUNNABLE_MODULES: &[&str] = &["admin", "operator", "data", "ai"];

host_fn!(pub run_command(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let req: jeeves_abi::RunCommandRequest = serde_json::from_str(&input)?;
    let (commands, senders, caller) = {
        let ctx = ctx.lock().unwrap();
        ctx.require("run_commands")?;
        (ctx.commands.clone(), ctx.senders.clone(), ctx.module.clone())
    };
    let respond = |error: &str| {
        serde_json::to_string(&jeeves_abi::RunCommandResponse {
            lines: Vec::new(),
            error: Some(error.into()),
        })
    };
    let text = req.text.trim().chars().take(400).collect::<String>();
    let Some(target) = text
        .split_whitespace()
        .next()
        .and_then(|token| commands.lock().unwrap().resolve(token))
    else {
        return Ok(respond("unknown_command")?);
    };
    let permitted = req.allowed.is_empty()
        || req
            .allowed
            .iter()
            .any(|name| name.eq_ignore_ascii_case(&target.canonical));
    if !permitted
        || target.module == caller
        || UNRUNNABLE_MODULES.contains(&target.module.as_str())
    {
        return Ok(respond("not_allowed")?);
    }
    let Some(sender) = senders.lock().unwrap().get(&target.module).cloned() else {
        return Ok(respond("unavailable")?);
    };
    let private = req.channel.is_none();
    let envelope = jeeves_abi::EventEnvelope {
        server: req.server.clone(),
        event: jeeves_abi::Event::Message(jeeves_abi::MessagePayload {
            user_id: req.user_id.clone(),
            nick: req.nick.clone(),
            display: if req.display.is_empty() { req.nick.clone() } else { req.display.clone() },
            target: req.channel.clone().unwrap_or_else(|| "*".into()),
            text,
            is_private: private,
            // Never an admin: someone else's command runs with no privileges at all.
            role: None,
            // Tells the target module who is asking, so it can stay quiet rather than answer
            // "nothing here" into a module's capture.
            tags: vec![(jeeves_abi::RUN_BY_TAG.into(), Some(caller.clone()))],
            ..jeeves_abi::MessagePayload::default()
        }),
    };
    let envelope = crate::commands::canonicalized_event(&envelope, &target);
    let (reply, lines) = std::sync::mpsc::sync_channel(1);
    if sender
        .try_send(super::WorkerMsg::Capture { envelope: std::sync::Arc::new(envelope), reply })
        .is_err()
    {
        return Ok(respond("unavailable")?);
    }
    Ok(match lines.recv_timeout(std::time::Duration::from_secs(15)) {
        Ok(lines) => serde_json::to_string(&jeeves_abi::RunCommandResponse { lines, error: None })?,
        Err(_) => respond("timeout")?,
    })
});

host_fn!(pub ai_chat(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let req: AiChatRequest = serde_json::from_str(&input)?;
    let (db, log, module, command_reference, tool_reference) = {
        let ctx = ctx.lock().unwrap();
        ctx.require("ai_chat")?;
        let command_reference = req
            .include_command_reference
            .then(|| ctx.commands.lock().unwrap().ai_reference());
        // Tools are described from the host's registry, never from caller-supplied text.
        let tool_reference = (!req.tools.is_empty())
            .then(|| ctx.commands.lock().unwrap().tool_reference(&req.tools));
        (ctx.db.clone(), ctx.log.clone(), ctx.module.clone(), command_reference, tool_reference)
    };
    let provider = db.config_get_blocking(crate::ai::PROVIDER_CONFIG)?
        .or_else(|| std::env::var("RUSTJEEVES_AI_PROVIDER").ok())
        .unwrap_or_else(|| crate::ai::DEFAULT_PROVIDER.into());
    let endpoint = db.config_get_blocking(crate::ai::ENDPOINT_CONFIG)?
        .or_else(|| std::env::var("RUSTJEEVES_AI_ENDPOINT").ok())
        .unwrap_or_else(|| crate::ai::DEFAULT_ENDPOINT.into());
    let model = db.config_get_blocking(crate::ai::MODEL_CONFIG)?
        .or_else(|| std::env::var("RUSTJEEVES_AI_MODEL").ok())
        .unwrap_or_else(|| crate::ai::DEFAULT_MODEL.into());
    let soul_path = db.config_get_blocking(crate::ai::SOUL_PATH_CONFIG)?
        .or_else(|| std::env::var("RUSTJEEVES_AI_SOUL_PATH").ok())
        .unwrap_or_else(|| crate::ai::DEFAULT_SOUL_PATH.into());
    let configured_key = db.config_get_blocking(crate::ai::API_KEY_CONFIG)?;
    let api_key = configured_key
        .filter(|key| !key.trim().is_empty())
        .or_else(|| std::env::var("RUSTJEEVES_AI_API_KEY").ok())
        .or_else(|| (provider == "openai").then(|| std::env::var("OPENAI_API_KEY").ok()).flatten());
    let config = crate::ai::AiConfig { provider, endpoint, model, soul_path, api_key };
    let response = crate::ai::chat(
        &req,
        &config,
        command_reference.as_deref(),
        tool_reference.as_deref(),
    );
    if let Some(error) = response.error.as_deref() {
        log.error(module, format!("ai_chat failed: {error}"));
    }
    Ok(serde_json::to_string(&response)?)
});

host_fn!(pub bot_nick(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let db = {
        let ctx = ctx.lock().unwrap();
        ctx.require("bot_nick")?;
        ctx.db.clone()
    };
    let req: ServerQuery = serde_json::from_str(&input)?;
    Ok(db.load_servers_blocking()?
        .into_iter()
        .find(|server| server.label == req.server)
        .map(|server| server.nick)
        .unwrap_or_default())
});

host_fn!(pub irc_casefold(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let db = {
        let ctx = ctx.lock().unwrap();
        ctx.require("irc_casefold")?;
        ctx.db.clone()
    };
    let req: IrcCasefold = serde_json::from_str(&input)?;
    Ok(db.irc_casefold(&req.server, &req.value))
});

host_fn!(pub youtube_lookup(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let db = {
        let ctx = ctx.lock().unwrap();
        ctx.require("youtube_lookup")?;
        ctx.db.clone()
    };
    let req: YoutubeLookup = serde_json::from_str(&input)?;
    let key = db.config_get_blocking(crate::youtube::API_KEY_CONFIG)?;
    Ok(serde_json::to_string(&crate::youtube::lookup(&req.ids, key.as_deref()))?)
});

host_fn!(pub youtube_search(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let db = {
        let ctx = ctx.lock().unwrap();
        ctx.require("youtube_search")?;
        ctx.db.clone()
    };
    let req: YoutubeSearch = serde_json::from_str(&input)?;
    let key = db.config_get_blocking(crate::youtube::API_KEY_CONFIG)?;
    Ok(serde_json::to_string(&crate::youtube::search(&req.query, key.as_deref()))?)
});

host_fn!(pub random_bytes(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    ctx.lock().unwrap().require("random_bytes")?;
    let req: RandomBytesRequest = serde_json::from_str(&input)?;
    let count = req.count.min(64);
    let mut bytes = vec![0u8; count];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes)
        .map_err(|_| anyhow::anyhow!("operating-system random generator failed"))?;
    Ok(serde_json::to_string(&RandomBytesResponse { bytes })?)
});

host_fn!(pub now(ud: HostCtx; _input: String) -> String {
    let ctx = ud.get()?;
    ctx.lock().unwrap().require("now")?;
    Ok(now_secs().to_string())
});

host_fn!(pub theme(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("theme")?;
    let req: ThemeReq = serde_json::from_str(&input)?;
    let mut store = ctx.theme.lock().unwrap();
    Ok(store.resolve(&ctx.module, &req.key, &req.default, &req.vars))
});

host_fn!(pub bot_reload(ud: HostCtx; _input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("bot_reload")?;
    ctx.log.log(Level::Info, Category::Command, ctx.module.clone(), "requested reload");
    let _ = ctx.control.try_send(Control::Reload);
    Ok(String::new())
});

host_fn!(pub bot_refresh(ud: HostCtx; _input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("bot_refresh")?;
    ctx.log.log(Level::Info, Category::Command, ctx.module.clone(), "requested refresh");
    let _ = ctx.control.try_send(Control::Refresh);
    Ok(String::new())
});

host_fn!(pub bot_shutdown(ud: HostCtx; _input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("bot_shutdown")?;
    ctx.log.log(Level::Info, Category::Command, ctx.module.clone(), "requested shutdown");
    let _ = ctx.control.try_send(Control::Shutdown);
    Ok(String::new())
});

host_fn!(pub commands_list(ud: HostCtx; _input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("commands_list")?;
    let snapshot = ctx.commands.lock().unwrap().snapshot();
    let info: Vec<CommandInfo> = snapshot
        .iter()
        .map(|rc| CommandInfo {
            module: rc.module.clone(),
            name: rc.name.clone(),
            description: rc.description.clone(),
            usage: rc.usage.clone(),
            aliases: rc.plain_aliases(),
            shortcuts: rc.shortcuts(),
        })
        .collect();
    Ok(serde_json::to_string(&info)?)
});

host_fn!(pub game_highlight(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("game_highlight")?;
    let mut req: jeeves_abi::GameHighlightExchange = serde_json::from_str(&input)?;
    anyhow::ensure!(req.highlight.content.module() == ctx.module, "highlight source does not match module");
    anyhow::ensure!(!req.server.is_empty() && req.server.len() <= 128 && !req.server.chars().any(char::is_control) && !req.channel.chars().any(char::is_control) && req.channel.starts_with('#') && req.channel.len() <= 200 && !req.highlight.profile_id.is_empty() && req.highlight.profile_id.len() <= 64, "invalid highlight scope/identity");
    let valid = |text: &str, max: usize| !text.is_empty() && text.chars().count() <= max && !text.chars().any(char::is_control);
    anyhow::ensure!(valid(&req.highlight.display_name, 64), "invalid highlight display name");
    match &req.highlight.content {
        jeeves_abi::GameHighlightContent::Fish { name, weight } => anyhow::ensure!(valid(name, 120) && weight.is_finite() && *weight >= 0.0, "invalid catch highlight"),
        jeeves_abi::GameHighlightContent::Photo { description, headline, publication } => anyhow::ensure!(valid(description, 200) && valid(headline, 160) && valid(publication, 80), "invalid photo highlight"),
    }
    let settings = ctx.settings.lock().unwrap();
    let senders = ctx.senders.lock().unwrap();
    let permitted = ["fishing", "exposure"].iter().all(|module| {
        senders.contains_key(*module)
            && super::operator_control::enabled(&ctx.db, module)
            && settings.effective(module, "enabled", Some(&req.server), Some(&req.channel)).is_none_or(|v| v == "true")
            && settings.effective(module, "crossover_enabled", Some(&req.server), Some(&req.channel)).is_some_and(|v| v == "true")
    });
    drop(senders); drop(settings);
    if !permitted || ctx.db.profile_is_ignored_blocking(&req.server, &req.highlight.profile_id)? {
        return Ok("[]".into());
    }
    req.channel = ctx.db.irc_casefold(&req.server, &req.channel);
    let candidates = ctx.recent.exchange_highlight(&req.server, &req.channel, req.highlight, now_secs(), req.sample);
    let mut allowed = Vec::new();
    for candidate in candidates {
        if !ctx.db.profile_is_ignored_blocking(&req.server, &candidate.profile_id)? { allowed.push(candidate); }
        else { ctx.recent.purge(&req.server, &candidate.profile_id, &[]); }
    }
    Ok(serde_json::to_string(&allowed)?)
});

#[cfg(test)]
mod tests {
    use super::{
        announcement_text, format_module_output, module_label, roman_rank,
        validate_channel_operator,
    };
    use jeeves_abi::{ChannelOperator, ChannelOperatorAction, ChannelOperatorMode};

    #[test]
    fn operator_actions_reject_protocol_injection() {
        let valid = ChannelOperator {
            server: "net".into(),
            channel: "#test".into(),
            action: ChannelOperatorAction::Mode {
                mode: ChannelOperatorMode::Ban,
                adding: true,
                target: "nick!*@*".into(),
            },
        };
        assert!(validate_channel_operator(&valid).is_ok());

        let injected = ChannelOperator {
            action: ChannelOperatorAction::Topic {
                topic: "normal\r\nOPER bad".into(),
            },
            ..valid
        };
        assert!(validate_channel_operator(&injected).is_err());
    }

    #[test]
    fn prestige_rank_omits_one_and_uses_roman_numerals_afterward() {
        assert_eq!(roman_rank(1), "");
        assert_eq!(roman_rank(2), "II");
        assert_eq!(roman_rank(49), "XLIX");
    }

    #[test]
    fn bundled_announcements_show_three_names_and_count_the_rest() {
        let mut pending = super::super::PendingAchievementAnnouncement {
            server: "net".into(),
            target: "#test".into(),
            display_name: "nick".into(),
            unlocks: vec!["One".into(), "Two".into(), "Three".into()],
            prestige: vec!["Master II".into(), "Master III".into()],
            completion: true,
        };
        let (key, _, names, more) = announcement_text(&mut pending);
        assert_eq!(key, "completion");
        assert_eq!(names, "One, Two, Three");
        assert_eq!(more, " and 2 more");
    }

    #[test]
    fn colored_module_label_keeps_a_plain_text_fallback() {
        assert_eq!(
            format_module_output("fishing", "blue", "You caught a carp.".into()),
            "\u{3}12[Fishing]\u{f} You caught a carp."
        );
        assert_eq!(
            format_module_output("fishing", "none", "You caught a carp.".into()),
            "You caught a carp."
        );
        assert_eq!(module_label("road_trip"), "Road Trip");
        assert_eq!(module_label("ai"), "AI");
    }
}

host_fn!(pub subwave_event(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("subwave")?;
    anyhow::ensure!(ctx.module == "subwave", "Subwave access is module-specific");
    let envelope = serde_json::from_str(&input)?;
    let lines = crate::subwave::handle(&ctx, envelope, now_secs())?;
    Ok(serde_json::to_string(&lines)?)
});

host_fn!(pub subwave_admin(ud: HostCtx; input: String) -> String {
    let ctx = ud.get()?;
    let ctx = ctx.lock().unwrap();
    ctx.require("subwave")?;
    anyhow::ensure!(ctx.module == "subwave", "Subwave access is module-specific");
    let lines = crate::subwave::admin(&ctx, serde_json::from_str(&input)?, now_secs())?;
    Ok(serde_json::to_string(&lines)?)
});
