//! Exposure: hide, photograph, sell, and purchase increasingly unreasonable cameras.
use extism_pdk::*;
use jeeves_abi::*;
use jeeves_guest::{
    encode, honorific, kv_list_prefix, kv_load, kv_save, no_highlight, reply, setting_i64, themed,
    timestamp, Entropy,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
mod content;

const CAMERAS: [&str; 7] = [
    "Cracked Phone",
    "Charity Shop Compact",
    "Secondhand DSLR",
    "Telephoto Menace",
    "Professional Liability",
    "Orbital Zoom System",
    "The Pulitzer Disqualifier",
];
const COSTS: [u64; 7] = [0, 500, 2500, 10000, 35000, 100000, 500000];
// Safe representational limit, not a gameplay reset. 10,000 complete ladders.
const MAX_TIER: u32 = 69_999;

#[host_fn]
extern "ExtismHost" {
    fn award_stats(input: String) -> String;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Assignment {
    ready: i64,
    #[serde(default)]
    started: Option<i64>,
    tier: u32,
    location: usize,
}
impl Assignment {
    fn started_at(&self) -> i64 {
        // Version-one assignments stored only the original 24-hour deadline.
        self.started
            .unwrap_or_else(|| self.ready.saturating_sub(86_400))
    }
    fn remaining(&self, now: i64, minimum: i64) -> i64 {
        self.started_at()
            .saturating_add(minimum)
            .saturating_sub(now)
            .max(0)
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PendingAward {
    sequence: u64,
    photos: u64,
    upgrades: u64,
    mythicals: u64,
}
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct Career {
    version: u32,
    balance: u64,
    earned: u64,
    tier: u32,
    photos: u64,
    mythicals: u64,
    sequence: u64,
    last_write: i64,
    #[serde(default)]
    display_name: String,
    assignment: Option<Assignment>,
    discoveries: BTreeSet<u16>,
    pending: Option<PendingAward>,
}

fn checked_add(a: u64, b: u64) -> Result<u64, Error> {
    a.checked_add(b)
        .ok_or_else(|| Error::msg("career numeric limit reached"))
}
fn scale(tier: u32) -> u64 {
    // Strong first-ladder upgrades keep a daily game moving during a temporary event.
    // Each later cycle starts just above the preceding top camera, without exponential money.
    const RUNG: [u64; 7] = [1, 2, 5, 15, 35, 75, 150];
    u64::from(tier / 7) * 150 + RUNG[tier as usize % 7]
}
fn next_price(tier: u32) -> Option<u64> {
    if tier >= MAX_TIER {
        return None;
    }
    let next = tier + 1;
    let rung = next as usize % CAMERAS.len();
    let cycle = next / CAMERAS.len() as u32;
    Some(
        750_000 * u64::from(cycle) * (u64::from(cycle) + 1) / 2
            + COSTS[rung] * (u64::from(cycle) + 1),
    )
}
fn camera(tier: u32) -> String {
    format!(
        "{} · cycle {}",
        CAMERAS[tier as usize % CAMERAS.len()],
        tier / 7 + 1
    )
}
fn key(server: &str, user: &str) -> String {
    format!("career:{}:{user}", encode(server))
}
fn parse(raw: &str) -> Result<Career, Error> {
    let c: Career = serde_json::from_str(raw)?;
    if c.version != 1
        || c.tier > MAX_TIER
        || c.balance > c.earned
        || c.mythicals > c.photos
        || c.display_name.chars().count() > 64
        || c.pending.as_ref().is_some_and(|p| {
            p.sequence != c.sequence || p.photos > 1 || p.upgrades > 1 || p.mythicals > p.photos
        })
        || c.discoveries.len() > content::CATALOG_SIZE
        || c.discoveries
            .iter()
            .any(|id| usize::from(*id) >= content::CATALOG_SIZE)
        || c.assignment
            .as_ref()
            .is_some_and(|a| a.tier > c.tier || a.location >= content::HIDES.len())
    {
        return Err(Error::msg("invalid Exposure career"));
    }
    Ok(c)
}
fn load(server: &str, user: &str) -> Result<Career, Error> {
    let raw = kv_load(&key(server, user))?;
    if raw.is_empty() {
        Ok(Career {
            version: 1,
            ..Career::default()
        })
    } else {
        parse(&raw)
    }
}
fn save(server: &str, user: &str, c: &Career) -> Result<(), Error> {
    kv_save(&key(server, user), &serde_json::to_string(c)?)
}

fn say(
    server: &str,
    msg: &MessagePayload,
    action: &str,
    default: &str,
    vars: &[(&str, &str)],
) -> FnResult<()> {
    let mut vars = vars.to_vec();
    vars.push(("honorific", honorific(msg)));
    reply(
        server,
        if msg.is_private {
            &msg.nick
        } else {
            &msg.target
        },
        &themed(&format!("exposure.{action}"), &[default], &vars)?,
    )?;
    Ok(())
}

#[plugin_fn]
pub fn commands(_: String) -> FnResult<String> {
    let commands = [
        (
            "hide",
            "Start an Exposure assignment; your first photograph is immediate.",
            "!hide",
        ),
        (
            "snap",
            "Sell the photograph from your ready assignment.",
            "!snap",
        ),
        (
            "exposure",
            "Your questionable photography career and camera shop.",
            "!exposure [stats|camera|shop|buy|album [page]|top|help]",
        ),
    ]
    .into_iter()
    .map(|(name, description, usage)| CommandSpec {
        name: name.into(),
        description: description.into(),
        usage: usage.into(),
        aliases: vec![],
        shortcuts: vec![],
    })
    .collect();
    Ok(serde_json::to_string(&CommandManifest {
        version: COMMAND_MANIFEST_VERSION,
        commands,
    })?)
}
#[plugin_fn]
pub fn settings(_: String) -> FnResult<String> {
    let settings = [
        (
            "minimum_wait_seconds",
            "Minimum wait before !snap; rarity improves with elapsed time up to 24 hours.",
            "3600",
            1,
            604800,
        ),
        (
            "cooldown_seconds",
            "Minimum interval between successful state-changing commands per user.",
            "3",
            0,
            3600,
        ),
    ]
    .into_iter()
    .map(|(key, description, default, min, max)| SettingSpec {
        key: key.into(),
        description: description.into(),
        default: default.into(),
        kind: SettingKind::DurationSeconds { min, max },
        scopes: vec![
            SettingScope::Global,
            SettingScope::Network,
            SettingScope::Channel,
        ],
        applies_immediately: true,
    })
    .chain(jeeves_guest::crossover_settings())
    .collect();
    Ok(serde_json::to_string(&SettingsManifest {
        version: SETTINGS_MANIFEST_VERSION,
        settings,
    })?)
}

fn stats() -> Vec<AchievementStat> {
    [
        ("photos", "Photographs sold"),
        ("upgrades", "Camera upgrades purchased"),
        ("mythicals", "Mythical photographs sold"),
    ]
    .into_iter()
    .map(|(id, description)| AchievementStat {
        id: id.into(),
        description: description.into(),
    })
    .collect()
}
#[plugin_fn]
pub fn achievements(_: String) -> FnResult<String> {
    let achievements = [
        (
            "orientation",
            "Questionable Credentials",
            "Sell your introductory photograph.",
            "photos",
            1,
        ),
        (
            "regular",
            "A Persistent Nuisance",
            "Sell 30 photographs.",
            "photos",
            30,
        ),
        (
            "upgrade",
            "Equipment Is Everything",
            "Buy a camera upgrade.",
            "upgrades",
            1,
        ),
        (
            "mythic_zone",
            "The Crack Transcends",
            "Buy Cracked Phone in cycle two.",
            "upgrades",
            7,
        ),
        (
            "mythical",
            "Beyond Editorial Standards",
            "Sell a mythical photograph.",
            "mythicals",
            1,
        ),
    ]
    .into_iter()
    .map(|(id, name, description, stat, threshold)| AchievementSpec {
        id: id.into(),
        name: name.into(),
        description: description.into(),
        stat: stat.into(),
        threshold,
        optional: false,
        secret: false,
    })
    .collect();
    Ok(serde_json::to_string(&AchievementManifest {
        version: ACHIEVEMENT_MANIFEST_VERSION,
        catalog_version: 1,
        stats: stats(),
        achievements,
        prestige: vec![PrestigeSpec {
            id: "career".into(),
            name: "Editorial Malpractice".into(),
            stat: "upgrades".into(),
            first_threshold: 14,
            every: 7,
        }],
    })?)
}
fn award_increments(p: &PendingAward) -> Vec<StatIncrement> {
    [
        ("photos", p.photos),
        ("upgrades", p.upgrades),
        ("mythicals", p.mythicals),
    ]
    .into_iter()
    .filter(|(_, amount)| *amount > 0)
    .map(|(stat, amount)| StatIncrement {
        stat: stat.into(),
        amount,
    })
    .collect()
}
fn flush_award(server: &str, msg: &MessagePayload, c: &mut Career) -> FnResult<()> {
    if let Some(p) = &c.pending {
        let increments = award_increments(p);
        if increments.is_empty() {
            // Ordinary hides advance domain state without earning an achievement.
            // Also recover zero-increment pending records written by older builds.
            c.pending = None;
            return Ok(save(server, &msg.user_id, c)?);
        }
        unsafe {
            award_stats(serde_json::to_string(&AwardStatsRequest {
                server: server.into(),
                profile_id: msg.user_id.clone(),
                display_name: msg.display.clone(),
                target: msg.target.clone(),
                increments,
                deduplication_id: Some(format!("exposure:{}:{}", msg.user_id, p.sequence)),
            })?)?;
        }
        c.pending = None;
        save(server, &msg.user_id, c)?;
    }
    Ok(())
}
fn commit(
    server: &str,
    msg: &MessagePayload,
    c: &mut Career,
    now: i64,
    photos: u64,
    upgrades: u64,
    mythicals: u64,
) -> FnResult<()> {
    c.sequence = checked_add(c.sequence, 1)?;
    c.last_write = now;
    c.display_name = msg.nick.chars().take(64).collect();
    c.pending = Some(PendingAward {
        sequence: c.sequence,
        photos,
        upgrades,
        mythicals,
    });
    save(server, &msg.user_id, c)?;
    flush_award(server, msg, c)
}
fn credit(c: &mut Career, amount: u64, id: u16, mythical: bool) -> FnResult<()> {
    c.balance = checked_add(c.balance, amount)?;
    c.earned = checked_add(c.earned, amount)?;
    c.photos = checked_add(c.photos, 1)?;
    c.mythicals = checked_add(c.mythicals, u64::from(mythical))?;
    c.discoveries.insert(id);
    Ok(())
}
fn purchase(c: &mut Career) -> Result<bool, Error> {
    let cost =
        next_price(c.tier).ok_or_else(|| Error::msg("camera representation limit reached"))?;
    if c.balance < cost {
        return Ok(false);
    }
    c.balance -= cost;
    c.tier += 1;
    Ok(true)
}

/// Resolve one photo and at most one affordable upgrade as a single domain-state write.
fn settle_photo(c: &mut Career, amount: u64, id: u16, mythical: bool) -> FnResult<Option<u64>> {
    credit(c, amount, id, mythical)?;
    c.assignment = None;
    let Some(price) = next_price(c.tier) else {
        return Ok(None);
    };
    Ok(purchase(c)?.then_some(price))
}

#[plugin_fn]
pub fn on_message(input: String) -> FnResult<()> {
    let env: EventEnvelope = serde_json::from_str(&input)?;
    let Event::Message(msg) = &env.event else {
        return Ok(());
    };
    if msg.is_action {
        return Ok(());
    }
    let mut words = msg.text.split_whitespace();
    let command = words.next().unwrap_or("");
    if !matches!(command, "!hide" | "!snap" | "!exposure") {
        return Ok(());
    }
    let server = &env.server;
    if msg.is_private {
        return say(
            server,
            msg,
            "channel_only",
            "Field assignments require a channel, {honorific}.",
            &[],
        );
    }
    if msg.user_id.is_empty() {
        return say(
            server,
            msg,
            "identity",
            "Your press credentials could not be verified, {honorific}. Please try again.",
            &[],
        );
    }
    if msg.text.len() > 160 {
        return say(
            server,
            msg,
            "input",
            "Please keep your instructions brief, {honorific}.",
            &[],
        );
    }
    let sub = if command == "!exposure" {
        words.next().unwrap_or("stats")
    } else {
        command
    };
    let args: Vec<_> = words.collect();
    let valid = match sub {
        "album" => {
            args.len() <= 1
                && args
                    .first()
                    .is_none_or(|v| v.parse::<usize>().is_ok_and(|n| n > 0))
        }
        "!hide" | "!snap" | "stats" | "camera" | "shop" | "buy" | "top" | "help" => args.is_empty(),
        _ => false,
    };
    if !valid || sub == "help" {
        return say(server, msg, "help", "Exposure: !hide → wait at least 1h (better rare odds up to 24h) → !snap → automatic camera upgrades on completed snaps (one per snap). !exposure buy is also available. First assignment pays immediately. !exposure stats | camera | shop | album [page] | top. Purchases upgrade the next assignment. All encounters are fictional; dollars are game points.", &[]);
    }
    let mut c = load(server, &msg.user_id)?;
    flush_award(server, msg, &mut c)?;
    let now = timestamp()?;
    if matches!(sub, "!hide" | "!snap" | "buy") {
        let cooldown = setting_i64("cooldown_seconds", server, Some(&msg.target), 3).clamp(0, 3600);
        if c.last_write > 0 && now.saturating_sub(c.last_write) < cooldown {
            return say(
                server,
                msg,
                "cooldown",
                "Please give the editorial desk a moment, {honorific}.",
                &[],
            );
        }
    }
    let minimum =
        setting_i64("minimum_wait_seconds", server, Some(&msg.target), 3600).clamp(1, 604800);
    match sub {
        "!hide" => {
            if let Some(a) = &c.assignment { return say(server, msg, "already_hidden", "You are already on assignment, {honorific}. Your photograph is ready in {seconds} seconds; use !snap.", &[("seconds", &a.remaining(now, minimum).to_string())]); }
            let mut entropy = Entropy::default();
            let location = entropy.below(content::HIDES.len() as u32)? as usize;
            let duration = setting_i64("minimum_wait_seconds", server, Some(&msg.target), 86400).clamp(1, 604800);
            c.assignment = Some(Assignment { ready: now.saturating_add(duration), started: Some(now), tier: c.tier, location });
            let intro = c.photos == 0;
            if intro { credit(&mut c, 75, 0, false)?; }
            commit(server, msg, &mut c, now, u64::from(intro), 0, 0)?;
            if intro { say(server, msg, "orientation", "Welcome to Jeeves Media Group, {honorific}. You photograph a man vaguely resembling George Clooney buying drain unblocker. Your introductory photograph earns $75. Your next assignment begins now.", &[])?; }
            let hide = content::hiding(location)?;
            say(server, msg, "hide", "{location} Your {camera} is ready. Use !snap after {seconds} seconds; rare odds improve until 24 hours, {honorific}.", &[("location", &hide), ("camera", &camera(c.tier)), ("seconds", &duration.to_string())])
        }
        "!snap" => {
            let Some(a) = c.assignment.as_ref() else { return say(server, msg, "no_assignment", "You have no assignment, {honorific}. Use !hide to begin.", &[]); };
            if a.remaining(now, minimum) > 0 { return say(server, msg, "too_early", "Remain inconspicuous, {honorific}. Your photograph is ready in {seconds} seconds.", &[("seconds", &a.remaining(now, minimum).to_string())]); }
            let photo = content::roll(&mut Entropy::default(), a.tier, now.saturating_sub(a.started_at()))?;
            let upgrade = settle_photo(&mut c, photo.value, photo.id, photo.rarity == 6)?;
            commit(server, msg, &mut c, now, 1, u64::from(upgrade.is_some()), u64::from(photo.rarity == 6))?;
            photo.announce(server, msg)?;
            if let Ok(content) = photo.highlight() {
                if let Ok(Some(highlight)) = jeeves_guest::crossover(server, &msg.target, &msg.user_id, &msg.nick, content) {
                    if let GameHighlightContent::Fish { name, weight } = highlight.content {
                        say(server, msg, "crossover_fish", "Bonus photograph: local fish expert {expert} proudly displaying their {weight} lb {fish}. A genuine catch; the editorial standards remain fictional.", &[("expert", &no_highlight(&highlight.display_name)), ("weight", &format!("{weight:.2}")), ("fish", &name)])?;
                    }
                }
            }
            if let Some(price) = upgrade {
                say(server, msg, "auto_upgrade", "You finally have the money for {camera}, {honorific}! You purchase it for ${price}. Balance: ${balance}. It applies to your next assignment.", &[("camera", &camera(c.tier)), ("price", &price.to_string()), ("balance", &c.balance.to_string())])?;
                if c.tier % 7 == 0 {
                    say(server, msg, "auto_mythic_zone", "You have entered the MYTHIC ZONE, {honorific}. Your {camera} is stronger than the previous cycle's top camera. The crack is now beyond human comprehension.", &[("camera", &camera(c.tier))])?;
                }
            }
            Ok(())
        }
        "buy" => {
            let Some(price) = next_price(c.tier) else { return say(server, msg, "limit", "Your camera exceeds the accounting department's comprehension, {honorific}.", &[]); };
            if !purchase(&mut c)? { return say(server, msg, "poor", "The next camera costs ${price}; you have ${balance}, {honorific}.", &[("price", &price.to_string()), ("balance", &c.balance.to_string())]); }
            commit(server, msg, &mut c, now, 0, 1, 0)?;
            if c.tier % 7 == 0 { say(server, msg, "mythic_zone", "You have entered the MYTHIC ZONE, {honorific}. Your equipment has been replaced with {camera}. The crack is now beyond human comprehension. Paid ${price}; balance ${balance}.", &[("camera", &camera(c.tier)), ("price", &price.to_string()), ("balance", &c.balance.to_string())]) }
            else { say(server, msg, "bought", "Your {camera} is approved for questionable journalism, {honorific}. Paid ${price}; balance ${balance}. It applies to your next assignment.", &[("camera", &camera(c.tier)), ("price", &price.to_string()), ("balance", &c.balance.to_string())]) }
        }
        "shop" => {
            let Some(price) = next_price(c.tier) else { return say(server, msg, "limit", "Your camera exceeds the accounting department's comprehension, {honorific}.", &[]); };
            say(server, msg, "shop", "Next: {camera} for ${price}. Balance ${balance}. Your next completed !snap buys one affordable upgrade automatically; !exposure buy also works, {honorific}. Equipment is permanent; there are no repair bills.", &[("camera", &camera(c.tier + 1)), ("price", &price.to_string()), ("balance", &c.balance.to_string())])
        }
        "album" => {
            let page = args.first().and_then(|s| s.parse::<usize>().ok()).unwrap_or(1);
            let pages = c.discoveries.len().div_ceil(5).max(1);
            if page > pages { return say(server, msg, "album_page", "Your album has {pages} pages, {honorific}.", &[("pages", &pages.to_string())]); }
            let entries = c.discoveries.iter().skip((page - 1) * 5).take(5).map(|id| content::description(*id)).collect::<Result<Vec<_>, _>>()?.join("; ");
            say(server, msg, "album", "Album {page}/{pages}: {entries}. Fictional encounters, questionable editorial standards.", &[("page", &page.to_string()), ("pages", &pages.to_string()), ("entries", &entries)])
        }
        "top" => {
            let prefix = format!("career:{}:", encode(server));
            let mut entries = kv_list_prefix(&prefix)?.into_iter().filter(|e| !e.value.is_empty()).map(|e| { let career = parse(&e.value)?; Ok((if career.display_name.is_empty() { e.key.trim_start_matches(&prefix).chars().take(8).collect() } else { career.display_name }, career.earned)) }).collect::<Result<Vec<_>, Error>>()?;
            entries.sort_by(|a,b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            // Names are presentation only; stable UUIDs own every career.
            let leaders = entries.iter().take(5).map(|(id, money)| format!("{}: ${money}", no_highlight(id))).collect::<Vec<_>>().join("; ");
            say(server, msg, "top", "Lifetime tabloid earnings: {leaders}.", &[("leaders", &leaders)])
        }
        _ => say(server, msg, "stats", "{honorific}: {camera}; cash ${balance}; lifetime ${earned}; {photos} photographs; {discoveries} discoveries. !exposure shop shows your next upgrade.", &[("camera", &camera(c.tier)), ("balance", &c.balance.to_string()), ("earned", &c.earned.to_string()), ("photos", &c.photos.to_string()), ("discoveries", &c.discoveries.len().to_string())]),
    }
}

fn subject_entries(request: &ModuleDataRequest) -> Result<Vec<(&ModuleKvEntry, Career)>, Error> {
    if request.version != DATA_LIFECYCLE_VERSION {
        return Err(Error::msg("unsupported lifecycle version"));
    }
    let mut owners = request.aliases.clone();
    owners.push(request.subject.profile_id.clone());
    request
        .entries
        .iter()
        .filter(|e| {
            !e.value.is_empty()
                && owners
                    .iter()
                    .any(|owner| e.key == key(&request.subject.server, owner))
        })
        .map(|e| Ok((e, parse(&e.value)?)))
        .collect()
}
#[plugin_fn]
pub fn data_export(input: String) -> FnResult<String> {
    let request: ModuleDataRequest = serde_json::from_str(&input)?;
    let careers: Vec<_> = subject_entries(&request)?
        .into_iter()
        .map(|(_, c)| c)
        .collect();
    Ok(serde_json::to_string(&ModuleDataResponse {
        version: DATA_LIFECYCLE_VERSION,
        data: if careers.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::json!({"careers": careers})
        },
    })?)
}
#[plugin_fn]
pub fn data_delete(input: String) -> FnResult<String> {
    let request: ModuleDataRequest = serde_json::from_str(&input)?;
    let mutations = subject_entries(&request)?
        .into_iter()
        .map(|(e, _)| ModuleKvMutation {
            key: e.key.clone(),
            value: None,
        })
        .collect();
    Ok(serde_json::to_string(&ModuleDataDeletePlan {
        version: DATA_LIFECYCLE_VERSION,
        mutations,
    })?)
}
#[plugin_fn]
pub fn achievement_backfill(input: String) -> FnResult<String> {
    let request: AchievementBackfillRequest = serde_json::from_str(&input)?;
    let prefix = format!("career:{}:", encode(&request.server));
    let mut values = Vec::new();
    for e in request.entries {
        let Some(profile_id) = e.key.strip_prefix(&prefix) else {
            continue;
        };
        if e.value.is_empty() {
            continue;
        }
        let c = parse(&e.value)?;
        let p = c.pending.unwrap_or(PendingAward {
            sequence: 0,
            photos: 0,
            upgrades: 0,
            mythicals: 0,
        });
        for (stat, value) in [
            ("photos", c.photos.saturating_sub(p.photos)),
            ("upgrades", u64::from(c.tier).saturating_sub(p.upgrades)),
            ("mythicals", c.mythicals.saturating_sub(p.mythicals)),
        ] {
            values.push(AchievementSetMax {
                profile_id: profile_id.into(),
                stat: stat.into(),
                value,
            });
        }
    }
    Ok(serde_json::to_string(&AchievementBackfillResponse {
        values,
    })?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snap_buys_only_one_camera_after_crediting_photo() {
        let mut c = Career {
            version: 1,
            balance: 425,
            earned: 425,
            ..Career::default()
        };
        assert_eq!(settle_photo(&mut c, 75, 0, false).unwrap(), Some(500));
        assert_eq!((c.tier, c.balance, c.earned, c.photos), (1, 0, 500, 1));
        c.balance = 2_000_000;
        c.earned = 2_000_000;
        assert_eq!(settle_photo(&mut c, 0, 1, false).unwrap(), Some(2500));
        assert_eq!(c.tier, 2);
        assert_eq!(c.balance, 1_997_500);
        assert_eq!(c.earned, 2_000_000);
    }
    #[test]
    fn automatic_purchase_handles_poor_cycle_and_final_tiers() {
        let mut c = Career {
            version: 1,
            ..Career::default()
        };
        assert_eq!(settle_photo(&mut c, 100, 1, false).unwrap(), None);
        assert_eq!(c.tier, 0);
        c.tier = 6;
        c.balance = 750_000;
        c.earned = 750_000;
        assert_eq!(settle_photo(&mut c, 0, 1, false).unwrap(), Some(750_000));
        assert_eq!(c.tier, 7);
        assert!(scale(7) > scale(6));
        c.tier = MAX_TIER;
        assert_eq!(settle_photo(&mut c, 100, 1, false).unwrap(), None);
        assert_eq!(c.tier, MAX_TIER);
        assert_eq!(c.balance, 100);
    }

    #[test]
    fn ordinary_hide_has_no_award_but_successful_operations_do() {
        let mut pending = PendingAward {
            sequence: 2,
            photos: 0,
            upgrades: 0,
            mythicals: 0,
        };
        assert!(award_increments(&pending).is_empty());
        pending.photos = 1;
        pending.mythicals = 1;
        let increments = award_increments(&pending);
        assert_eq!(increments.len(), 2);
        assert_eq!(increments[0].stat, "photos");
        assert_eq!(increments[1].stat, "mythicals");
        pending.photos = 0;
        pending.mythicals = 0;
        pending.upgrades = 1;
        assert_eq!(award_increments(&pending)[0].stat, "upgrades");
    }

    #[test]
    fn assignment_wait_includes_legacy_time_and_preserves_early_assignment() {
        let legacy: Assignment =
            serde_json::from_str(r#"{"ready":186400,"tier":0,"location":0}"#).unwrap();
        assert_eq!(legacy.started_at(), 100000);
        assert_eq!(legacy.remaining(103599, 3600), 1);
        assert_eq!(legacy.remaining(103600, 3600), 0);
        let current = Assignment {
            ready: 103600,
            started: Some(100000),
            tier: 0,
            location: 0,
        };
        assert_eq!(current.remaining(100000, 3600), 3600);
        assert_eq!(current.remaining(103600, 3600), 0);
    }

    #[test]
    fn purchases_cross_cycles_without_losing_progress() {
        let mut c = Career {
            version: 1,
            balance: 2_000_000,
            earned: 2_000_000,
            tier: 6,
            photos: 8,
            ..Career::default()
        };
        c.discoveries.insert(3);
        assert!(purchase(&mut c).unwrap());
        assert_eq!(c.tier, 7);
        assert_eq!(c.balance, 1_250_000);
        assert_eq!(c.earned, 2_000_000);
        assert_eq!(c.photos, 8);
        assert!(c.discoveries.contains(&3));
        assert!(camera(c.tier).contains("Cracked Phone"));
        assert!(scale(7) > scale(6));
    }
    #[test]
    fn broke_purchase_does_not_change_anything() {
        let mut c = Career::default();
        assert!(!purchase(&mut c).unwrap());
        assert_eq!(c.tier, 0);
        assert_eq!(c.balance, 0);
    }
    #[test]
    fn costs_and_values_remain_representable() {
        for tier in 0..MAX_TIER {
            assert!(next_price(tier).unwrap() > 0);
            assert!(100_000_u64.checked_mul(scale(tier)).is_some());
        }
        assert_eq!(next_price(MAX_TIER), None);
        assert!(checked_add(u64::MAX, 1).is_err());
    }
    #[test]
    fn lifecycle_is_scoped_and_rejects_malformed_relevant_state() {
        let mut req = ModuleDataRequest {
            version: DATA_LIFECYCLE_VERSION,
            subject: DataSubject {
                server: "net".into(),
                profile_id: "uuid".into(),
            },
            aliases: vec!["old".into()],
            entries: vec![ModuleKvEntry {
                key: key("other", "uuid"),
                value: "broken".into(),
            }],
        };
        assert!(subject_entries(&req).unwrap().is_empty());
        req.entries.push(ModuleKvEntry {
            key: key("net", "old"),
            value: "broken".into(),
        });
        assert!(subject_entries(&req).is_err());
        req.entries[1].value = serde_json::to_string(&Career {
            version: 1,
            ..Career::default()
        })
        .unwrap();
        assert_eq!(subject_entries(&req).unwrap().len(), 1);
        let entries = subject_entries(&req).unwrap();
        assert_eq!(entries[0].0.key, key("net", "old"));
    }
}
