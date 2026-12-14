use extism_pdk::*;
use jeeves_abi::{
    AchievementManifest, CommandManifest, CommandShortcut, CommandSpec, Event, EventEnvelope,
    SettingKind, SettingScope, SettingSpec, SettingsManifest, SubwaveLine,
    ACHIEVEMENT_MANIFEST_VERSION, COMMAND_MANIFEST_VERSION, SETTINGS_MANIFEST_VERSION,
};
use jeeves_guest::{reply, themed};

#[host_fn]
extern "ExtismHost" {
    fn subwave_event(input: String) -> String;
    fn subwave_admin(input: String) -> String;
}

#[plugin_fn]
pub fn commands(_: String) -> FnResult<String> {
    Ok(serde_json::to_string(&CommandManifest {
        version: COMMAND_MANIFEST_VERSION,
        commands: vec![CommandSpec {
            name: "music".into(),
            description: "Browse the Subwave music-sharing archive.".into(),
            usage: "!music [tracks|artists|albums|genres|history|search|taste|favorite|discovery|forgotten|random|recommend]".into(),
            aliases: vec![],
            shortcuts: [
                ("toptracks", "tracks", "Rank recordings by shares."),
                ("topartists", "artists", "Rank artists by shares."),
                ("topalbums", "albums", "Rank releases by shares."),
                ("topgenres", "genres", "Rank genres by shares."),
                ("musicsearch", "search", "Search archived links and metadata."),
                ("randomtrack", "random", "Pick a random archived recording."),
            ].into_iter().map(|(name, subcommand, description)| {
                CommandShortcut::new(name, subcommand).described(description, &format!("!{name}"))
            }).collect(),
        }, CommandSpec {
            name: "radio".into(), description: "Control Subwave's scheduled music links.".into(),
            usage: "!radio [now|queue|start|stop|pause|resume|skip|mode|scope]".into(), aliases: vec![],
            shortcuts: [
                ("nowplaying", "now", "Show the active Subwave recording."),
                ("queue", "queue", "List or add to the Subwave queue."),
                ("skip", "skip", "Vote to skip Subwave's current recording."),
            ].into_iter().map(|(name, subcommand, description)| {
                CommandShortcut::new(name, subcommand).described(description, &format!("!{name}"))
            }).collect(),
        }],
    })?)
}

#[plugin_fn]
pub fn achievements(_: String) -> FnResult<String> {
    // Passive music sharing does not award milestones.
    Ok(serde_json::to_string(&AchievementManifest {
        version: ACHIEVEMENT_MANIFEST_VERSION,
        ..AchievementManifest::default()
    })?)
}

fn setting(key: &str, description: &str, default: &str, kind: SettingKind) -> SettingSpec {
    SettingSpec {
        key: key.into(),
        description: description.into(),
        default: default.into(),
        kind,
        scopes: vec![
            SettingScope::Global,
            SettingScope::Network,
            SettingScope::Channel,
        ],
        applies_immediately: true,
    }
}

fn integer(key: &str, description: &str, default: &str, min: i64, max: i64) -> SettingSpec {
    setting(key, description, default, SettingKind::Integer { min, max })
}

#[plugin_fn]
pub fn settings(_: String) -> FnResult<String> {
    use SettingKind::Boolean;
    Ok(serde_json::to_string(&SettingsManifest {
        version: SETTINGS_MANIFEST_VERSION,
        settings: vec![
            setting(
                "enabled",
                "Collect music links from messages in this channel.",
                "false",
                Boolean,
            ),
            setting("commands", "Allow Subwave commands here.", "true", Boolean),
            setting(
                "acknowledge",
                "Acknowledge newly archived links with a channel reply.",
                "false",
                Boolean,
            ),
            setting(
                "spotify",
                "Archive Spotify track and album links.",
                "true",
                Boolean,
            ),
            setting(
                "bandcamp",
                "Archive Bandcamp artist subdomain tracks and albums.",
                "true",
                Boolean,
            ),
            setting(
                "apple",
                "Archive Apple Music track and album links.",
                "true",
                Boolean,
            ),
            setting(
                "apple_lookup",
                "Enrich Apple Music links via the public iTunes catalog.",
                "false",
                Boolean,
            ),
            setting(
                "apple_search",
                "Allow manual external iTunes discovery queries.",
                "false",
                Boolean,
            ),
            setting(
                "apple_storefront",
                "Two-letter country for manual iTunes discovery.",
                "us",
                SettingKind::String { max_len: 2 },
            ),
            setting(
                "youtube",
                "Classify YouTube and YouTube Music links using the configured YouTube API key.",
                "false",
                Boolean,
            ),
            setting(
                "soundcloud",
                "Archive SoundCloud track permalinks.",
                "true",
                Boolean,
            ),
            setting(
                "deezer",
                "Archive Deezer track and album links.",
                "true",
                Boolean,
            ),
            setting(
                "hub",
                "Channel that defaults to the global archive.",
                "#music",
                SettingKind::String { max_len: 100 },
            ),
            setting(
                "scope",
                "Default view for this channel.",
                "auto",
                SettingKind::Choice {
                    options: ["auto", "here", "global"].map(str::to_owned).to_vec(),
                },
            ),
            setting(
                "global_stats",
                "Include this channel in global archive queries.",
                "true",
                Boolean,
            ),
            setting(
                "ai_stats",
                "Include AI submissions in archive statistics.",
                "false",
                Boolean,
            ),
            setting(
                "ai_recommendations",
                "Include AI submissions in recommendations.",
                "true",
                Boolean,
            ),
            setting(
                "result_limit",
                "Maximum rows per archive response.",
                "3",
                SettingKind::Integer { min: 1, max: 6 },
            ),
            setting(
                "timezone",
                "IANA timezone for calendar filters and After Hours.",
                "UTC",
                SettingKind::String { max_len: 64 },
            ),
            setting(
                "radio",
                "Allow link radio and jukebox activity here.",
                "false",
                Boolean,
            ),
            setting(
                "global_radio",
                "Allow this channel's submissions into wider radio selections.",
                "true",
                Boolean,
            ),
            setting(
                "ai_radio",
                "Include AI submissions in radio selections.",
                "true",
                Boolean,
            ),
            integer(
                "command_cooldown",
                "Seconds between profile writes or external discovery requests.",
                "5",
                0,
                120,
            ),
            integer(
                "fallback_duration",
                "Seconds to allocate to a track of unknown duration.",
                "210",
                15,
                3600,
            ),
            integer(
                "max_duration",
                "Maximum scheduled duration; skip longer known tracks.",
                "1200",
                30,
                14400,
            ),
            integer(
                "idle_seconds",
                "Suspend after this many seconds without radio interaction; zero disables.",
                "0",
                0,
                86400,
            ),
            integer(
                "queue_limit",
                "Maximum queued tracks per channel.",
                "30",
                1,
                100,
            ),
            integer(
                "user_queue_limit",
                "Maximum queued tracks per profile.",
                "4",
                1,
                20,
            ),
            integer(
                "queue_cooldown",
                "Seconds between queue additions by one profile.",
                "10",
                0,
                300,
            ),
            integer(
                "skip_votes",
                "Distinct votes needed to skip; zero restricts skipping to operators.",
                "3",
                0,
                20,
            ),
            integer(
                "repeat_window",
                "Number of recent radio selections to avoid repeating.",
                "10",
                0,
                100,
            ),
            integer(
                "weight_favorites",
                "Radio weight for community favorites.",
                "40",
                0,
                100,
            ),
            integer(
                "weight_discovery",
                "Radio weight for infrequently played tracks.",
                "25",
                0,
                100,
            ),
            integer(
                "weight_forgotten",
                "Radio weight for older shares.",
                "20",
                0,
                100,
            ),
            integer(
                "weight_wildcard",
                "Radio weight for random picks.",
                "15",
                0,
                100,
            ),
            setting(
                "links_per_message",
                "Maximum distinct music links collected per message.",
                "3",
                SettingKind::Integer { min: 1, max: 8 },
            ),
            setting(
                "ai_accounts",
                "Comma-separated authenticated IRC accounts marked as AI contributors.",
                "",
                SettingKind::String { max_len: 500 },
            ),
        ],
    })?)
}

#[plugin_fn]
pub fn on_message(input: String) -> FnResult<()> {
    let env: EventEnvelope = serde_json::from_str(&input)?;
    let Event::Message(msg) = env.event else {
        return Ok(());
    };
    if !msg.text.contains("://")
        && !msg.text.split_whitespace().next().is_some_and(|name| {
            name.eq_ignore_ascii_case("!music") || name.eq_ignore_ascii_case("!radio")
        })
    {
        return Ok(());
    }
    let target = if msg.is_private {
        &msg.nick
    } else {
        &msg.target
    };
    render(input, &env.server, target)
}

#[plugin_fn]
pub fn on_event(input: String) -> FnResult<()> {
    let env: EventEnvelope = serde_json::from_str(&input)?;
    let Event::Timer { channel, .. } = env.event else {
        return Ok(());
    };
    render(input, &env.server, &channel)
}

fn render(input: String, server: &str, target: &str) -> FnResult<()> {
    let lines: Vec<SubwaveLine> = serde_json::from_str(&unsafe { subwave_event(input)? })?;
    for line in lines {
        reply(server, target, &render_line(&line)?)?;
    }
    Ok(())
}

fn render_line(line: &SubwaveLine) -> Result<String, Error> {
    let vars = line
        .vars
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect::<Vec<_>>();
    themed(&line.key, &[&line.default], &vars)
}

#[plugin_fn]
pub fn admin_command(input: String) -> FnResult<String> {
    let lines: Vec<SubwaveLine> = serde_json::from_str(&unsafe { subwave_admin(input)? })?;
    let messages = lines
        .iter()
        .map(render_line)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(serde_json::to_string(
        &jeeves_abi::ModuleAdminCommandResponse { messages },
    )?)
}
