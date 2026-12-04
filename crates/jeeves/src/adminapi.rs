//! Localhost HTTP admin API — the bot side of the shared Discord admin router
//! (`ircbot_core/discord_admin.py`). Implements the same contract used by the other bots:
//!
//! * `GET  /health`            -> component health JSON (no auth; 503 when degraded)
//! * `POST /v1/command`        -> `{"messages":[...]}`  (Bearer auth; body `{"command","args"}`)
//! * `GET  /v1/events?since=N` -> `{"events":[{"id","message"}]}` (Bearer auth)
//!
//! Runs on a dedicated thread (like the DB / module-host threads) and reaches the async runtime via
//! the shared [`ServerRegistry`] (for `say`/`join`/`part`) and a [`Control`] channel
//! (`reload`/`shutdown`). Enabled only when a token is configured; binds localhost by default.

use crate::action::{Control, TransportAction};
use crate::db::DbHandle;
use crate::log_bus::LogBus;
use crate::modules::{ModuleAdminHandle, ServerRegistry};
use jeeves_abi::ModuleAdminCommandRequest;
use std::collections::HashSet;
use std::io::Read;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tiny_http::{Header, Method, Request, Response, Server};
use tokio::sync::mpsc;

/// Ring buffer of events surfaced to Discord via `/v1/events`.
#[derive(Default)]
pub struct EventLog {
    items: Vec<(i64, String)>,
    next_id: i64,
}

impl EventLog {
    pub fn push(&mut self, message: String) {
        self.next_id += 1;
        self.items.push((self.next_id, message));
        let overflow = self.items.len().saturating_sub(500);
        if overflow > 0 {
            self.items.drain(0..overflow);
        }
    }

    fn since(&self, since: i64) -> Vec<(i64, String)> {
        self.items
            .iter()
            .filter(|(id, _)| *id > since)
            .cloned()
            .collect()
    }
}

/// Shared state the admin API needs to act on the running bot.
#[derive(Clone)]
pub struct AdminState {
    pub db: DbHandle,
    pub registry: ServerRegistry,
    pub connected_networks: Arc<Mutex<HashSet<String>>>,
    pub control: mpsc::Sender<Control>,
    pub modules: Arc<Mutex<Vec<String>>>,
    pub module_admin: Option<ModuleAdminHandle>,
    pub events: Arc<Mutex<EventLog>>,
}

/// Requests handled at once. Each runs on its own thread so a slow command (the module admin
/// bridge can wait 25 s) never stalls `/health`; beyond this the API answers 503.
const MAX_IN_FLIGHT: usize = 8;
/// Largest accepted `/v1/command` body; commands are a few words.
const MAX_BODY_BYTES: u64 = 64 * 1024;

/// One claimed slot of a bounded pool of request threads; released on drop, including when the
/// request outlives a caller's timeout.
pub(crate) struct InFlight(Arc<AtomicUsize>);

impl InFlight {
    pub(crate) fn acquire(counter: &Arc<AtomicUsize>, limit: usize) -> Option<Self> {
        counter
            .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                (current < limit).then_some(current + 1)
            })
            .ok()
            .map(|_| InFlight(counter.clone()))
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Tokens shorter than this still work, but the operator is warned to rotate them.
const MIN_RECOMMENDED_TOKEN_CHARS: usize = 16;

/// How a configured bearer token measures up.
#[derive(Debug, PartialEq, Eq)]
enum TokenStrength {
    /// Empty or whitespace: `Authorization: Bearer ` would match it. Never serve.
    Empty,
    Short,
    Ok,
}

fn token_strength(token: &str) -> TokenStrength {
    let token = token.trim();
    if token.is_empty() {
        TokenStrength::Empty
    } else if token.chars().count() < MIN_RECOMMENDED_TOKEN_CHARS {
        TokenStrength::Short
    } else {
        TokenStrength::Ok
    }
}

/// Start the admin API server on its own thread. No-op-with-error-log if the bind fails or the
/// token is empty (e.g. `RUSTJEEVES_ADMIN_TOKEN=` set but blank in an env file).
pub fn serve(bind: String, token: String, state: AdminState, log: LogBus) {
    match token_strength(&token) {
        TokenStrength::Empty => {
            log.error(
                "adminapi",
                "admin API disabled: the admin token is empty; set a long random token",
            );
            return;
        }
        TokenStrength::Short => log.error(
            "adminapi",
            format!(
                "admin token is shorter than {MIN_RECOMMENDED_TOKEN_CHARS} characters; \
                 rotate it to a long random value"
            ),
        ),
        TokenStrength::Ok => {}
    }
    let token = token.trim().to_string();
    if !bind_is_loopback(&bind) {
        log.error(
            "adminapi",
            format!(
                "admin API bound to non-loopback {bind}: plain HTTP carries the bearer token \
                 unencrypted; prefer 127.0.0.1 behind a TLS proxy"
            ),
        );
    }
    std::thread::Builder::new()
        .name("jeeves-adminapi".into())
        .spawn(move || {
            let server = match Server::http(&bind) {
                Ok(s) => s,
                Err(e) => {
                    log.error("adminapi", format!("failed to bind {bind}: {e}"));
                    return;
                }
            };
            log.info("adminapi", format!("admin API listening on http://{bind}"));
            let in_flight = Arc::new(AtomicUsize::new(0));
            for request in server.incoming_requests() {
                let Some(slot) = InFlight::acquire(&in_flight, MAX_IN_FLIGHT) else {
                    let _ = request.respond(json_response(503, r#"{"error":"busy"}"#));
                    continue;
                };
                let (token, state, log) = (token.clone(), state.clone(), log.clone());
                std::thread::spawn(move || {
                    let _slot = slot;
                    handle(request, &token, &state, &log);
                });
            }
        })
        .ok();
}

fn handle(mut req: Request, token: &str, state: &AdminState, log: &LogBus) {
    let (path, query) = split_url(req.url());

    // Health is unauthenticated.
    if req.method() == &Method::Get && path == "/health" {
        let (status, body) = health(state);
        let _ = req.respond(json_response(status, &body.to_string()));
        return;
    }

    if !authorized(&req, token) {
        let _ = req.respond(json_response(401, r#"{"error":"unauthorized"}"#));
        return;
    }

    match (req.method(), path.as_str()) {
        (&Method::Get, "/v1/events") => {
            let since = query_param(&query, "since")
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            let events = state.events.lock().unwrap().since(since);
            let body = serde_json::json!({
                "events": events.iter().map(|(id, m)| serde_json::json!({"id": id, "message": m})).collect::<Vec<_>>()
            });
            let _ = req.respond(json_response(200, &body.to_string()));
        }
        (&Method::Post, "/v1/command") => {
            let mut body = String::new();
            if req
                .as_reader()
                .take(MAX_BODY_BYTES + 1)
                .read_to_string(&mut body)
                .is_err()
            {
                let _ = req.respond(json_response(400, r#"{"error":"unreadable body"}"#));
                return;
            }
            if body.len() as u64 > MAX_BODY_BYTES {
                let _ = req.respond(json_response(413, r#"{"error":"body too large"}"#));
                return;
            }
            let parsed: serde_json::Value = match serde_json::from_str(&body) {
                Ok(v) => v,
                Err(_) => {
                    let _ = req.respond(json_response(400, r#"{"error":"invalid json"}"#));
                    return;
                }
            };
            let command = parsed
                .get("command")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let args = parsed
                .get("args")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if command.is_empty() {
                let _ = req.respond(json_response(400, r#"{"error":"command is required"}"#));
                return;
            }
            log.log(
                jeeves_abi::Level::Info,
                jeeves_abi::Category::Command,
                "adminapi",
                format!("discord: {command} {args}"),
            );
            let messages = dispatch(state, &command, &args);
            let body = serde_json::json!({ "messages": messages });
            let _ = req.respond(json_response(200, &body.to_string()));
        }
        _ => {
            let _ = req.respond(json_response(404, r#"{"error":"not found"}"#));
        }
    }
}

/// Route a command to bot actions and return human-readable result lines. Pure except for the
/// channel sends it triggers — unit-tested via a fake [`AdminState`].
pub fn dispatch(state: &AdminState, command: &str, args: &str) -> Vec<String> {
    match command.to_lowercase().as_str() {
        "help" => vec![
            "commands: status, modules, reload, refresh, shutdown, ignore, unignore, wordle, career, module,"
                .into(),
            "say <server> <target> <message>, join <server> <#chan>, part <server> <#chan>".into(),
            "ignore <server> <nick>, unignore <server> <nick>".into(),
            "wordle <server> <nick> new | wordle <server> <nick> chances <1-10>".into(),
            "career <server> status | fishing | exposure".into(),
            "module <name> status | enable | disable (all networks)".into(),
            "(<server> may be omitted when only one network is connected)".into(),
        ],
        "status" => {
            let nets = connected_network_list(state);
            let mods = state.modules.lock().unwrap();
            vec![
                format!("networks ({}): {}", nets.len(), join_or_none(&nets)),
                format!("modules ({}): {}", mods.len(), join_or_none(&mods)),
            ]
        }
        "modules" => {
            let mods = state.modules.lock().unwrap();
            vec![format!("modules ({}): {}", mods.len(), join_or_none(&mods))]
        }
        "reload" => {
            let _ = state.control.try_send(Control::Reload);
            vec!["reloading modules…".into()]
        }
        "refresh" => {
            let _ = state.control.try_send(Control::Refresh);
            vec!["reconnecting all networks…".into()]
        }
        "shutdown" | "kill" => {
            let _ = state.control.try_send(Control::Shutdown);
            vec!["shutting down. goodbye.".into()]
        }
        "ignore" => cmd_ignore(state, args, true),
        "unignore" => cmd_ignore(state, args, false),
        "say" => cmd_say(state, args),
        "join" => cmd_chan(state, args, true),
        "part" => cmd_chan(state, args, false),
        "wordle" => cmd_wordle(state, args),
        "career" => cmd_career(state, args),
        "module" => cmd_module(state, args),
        other => vec![format!("unknown command '{other}'. try 'help'.")],
    }
}

fn cmd_ignore(state: &AdminState, args: &str, ignored: bool) -> Vec<String> {
    let networks = network_list(state);
    let Some((server, rest)) = resolve_server(&networks, args) else {
        return vec![format!(
            "specify a network. connected: {}",
            join_or_none(&networks)
        )];
    };
    let nick = rest.trim();
    if nick.is_empty() || nick.split_whitespace().count() != 1 {
        return vec![format!(
            "usage: {} <server> <nick>",
            if ignored { "ignore" } else { "unignore" }
        )];
    }
    match state
        .db
        .profile_set_ignored_by_nick_blocking(&server, nick, ignored)
    {
        Ok(Some(true)) => {
            let verb = if ignored {
                "ignoring"
            } else {
                "no longer ignoring"
            };
            vec![format!("{verb} {nick} on {server}.")]
        }
        Ok(Some(false)) => {
            let state = if ignored {
                "already ignored"
            } else {
                "was not ignored"
            };
            vec![format!("{nick} on {server} {state}.")]
        }
        Ok(None) => vec![format!(
            "no known profile for {nick} on {server}; they must speak to the bot first"
        )],
        Err(error) => vec![format!(
            "{} command failed: {error}",
            if ignored { "ignore" } else { "unignore" }
        )],
    }
}

fn cmd_module(state: &AdminState, args: &str) -> Vec<String> {
    let words: Vec<_> = args.split_whitespace().collect();
    let (module, selected) = match words.as_slice() {
        [module, "status"] => (*module, None),
        [module, "enable"] => (*module, Some(true)),
        [module, "disable"] => (*module, Some(false)),
        _ => return vec!["usage: module <name> status | enable | disable (all networks)".into()],
    };
    let Some(admin) = &state.module_admin else {
        return vec!["module admin bridge is unavailable".into()];
    };
    match admin.module_switch_blocking(module, selected) {
        Ok(message) => vec![message],
        Err(error) => vec![format!("module control failed: {error}")],
    }
}

fn cmd_career(state: &AdminState, args: &str) -> Vec<String> {
    let Some((server, args)) = resolve_server(&network_list(state), args) else {
        return vec!["usage: career <server> status | fishing | exposure".into()];
    };
    let selected = match args.trim() {
        "" | "status" => None,
        "fishing" => Some("fishing".to_string()),
        "exposure" => Some("exposure".to_string()),
        _ => return vec!["usage: career <server> status | fishing | exposure".into()],
    };
    let Some(admin) = &state.module_admin else {
        return vec!["module admin bridge is unavailable".into()];
    };
    match admin.career_blocking(&server, selected) {
        Ok(message) => vec![message],
        Err(error) => vec![format!("career command failed: {error}")],
    }
}

fn cmd_wordle(state: &AdminState, args: &str) -> Vec<String> {
    let networks = network_list(state);
    let Some((server, args)) = resolve_server(&networks, args) else {
        return vec![format!(
            "specify a network. connected: {}",
            join_or_none(&networks)
        )];
    };
    if args.split_whitespace().count() < 2 {
        return vec![
            "usage: wordle <server> <nick> new | wordle <server> <nick> chances <1-10>".into(),
        ];
    }
    let Some(module_admin) = &state.module_admin else {
        return vec!["module admin bridge is unavailable".into()];
    };
    match module_admin.command_blocking("wordle", ModuleAdminCommandRequest { server, args }) {
        Ok(response) => response.messages,
        Err(error) => vec![format!("wordle admin command failed: {error}")],
    }
}

fn cmd_say(state: &AdminState, args: &str) -> Vec<String> {
    let nets = network_list(state);
    let Some((server, rest)) = resolve_server(&nets, args) else {
        return vec![format!(
            "specify a network. connected: {}",
            join_or_none(&nets)
        )];
    };
    let mut it = rest.trim().splitn(2, char::is_whitespace);
    let target = it.next().unwrap_or("").trim();
    let message = it.next().unwrap_or("").trim();
    if target.is_empty() || message.is_empty() {
        return vec!["usage: say <server> <target> <message>".into()];
    }
    match send_action(
        state,
        &server,
        TransportAction::Privmsg {
            target: target.into(),
            text: message.into(),
        },
    ) {
        Ok(()) => vec![format!("sent to {target} on {server}.")],
        Err(e) => vec![e],
    }
}

fn cmd_chan(state: &AdminState, args: &str, join: bool) -> Vec<String> {
    let nets = network_list(state);
    let Some((server, rest)) = resolve_server(&nets, args) else {
        return vec![format!(
            "specify a network. connected: {}",
            join_or_none(&nets)
        )];
    };
    let channel = rest.trim();
    if channel.is_empty() {
        return vec![format!(
            "usage: {} <server> <#channel>",
            if join { "join" } else { "part" }
        )];
    }
    let action = if join {
        TransportAction::Join(channel.into())
    } else {
        TransportAction::Part(channel.into())
    };
    let verb = if join { "joining" } else { "parting" };
    match send_action(state, &server, action) {
        Ok(()) => vec![format!("{verb} {channel} on {server}.")],
        Err(e) => vec![e],
    }
}

/// Split the leading `<server>` token from `args` when it names a connected network; otherwise, if
/// exactly one network is connected, use it and treat all of `args` as the remainder.
fn resolve_server(networks: &[String], args: &str) -> Option<(String, String)> {
    let mut it = args.trim().splitn(2, char::is_whitespace);
    let first = it.next().unwrap_or("");
    let rest = it.next().unwrap_or("");
    if networks.iter().any(|n| n == first) {
        Some((first.to_string(), rest.to_string()))
    } else if networks.len() == 1 {
        Some((networks[0].clone(), args.trim().to_string()))
    } else {
        None
    }
}

fn send_action(state: &AdminState, server: &str, action: TransportAction) -> Result<(), String> {
    let reg = state.registry.lock().unwrap();
    match reg.get(server) {
        Some(tx) => tx
            .try_send(action)
            .map_err(|_| format!("send queue full for '{server}'")),
        None => Err(format!("not connected to '{server}'")),
    }
}

fn network_list(state: &AdminState) -> Vec<String> {
    let mut nets: Vec<String> = state.registry.lock().unwrap().keys().cloned().collect();
    nets.sort();
    nets
}

fn connected_network_list(state: &AdminState) -> Vec<String> {
    let mut nets: Vec<String> = state
        .connected_networks
        .lock()
        .unwrap()
        .iter()
        .cloned()
        .collect();
    nets.sort();
    nets
}

fn join_or_none(items: &[String]) -> String {
    if items.is_empty() {
        "(none)".into()
    } else {
        items.join(", ")
    }
}

// ---- HTTP helpers ----

fn health(state: &AdminState) -> (u16, serde_json::Value) {
    let configured_networks = network_list(state);
    let connected_networks = connected_network_list(state);
    let modules = state.modules.lock().unwrap().clone();
    let ok = !configured_networks.is_empty()
        && connected_networks.len() == configured_networks.len()
        && !modules.is_empty();
    (
        if ok { 200 } else { 503 },
        serde_json::json!({
            "ok": ok,
            "networks": {
                "connected": connected_networks.len(),
                "configured": configured_networks.len(),
                "names": connected_networks,
            },
            "modules": { "count": modules.len(), "names": modules },
        }),
    )
}

fn authorized(req: &Request, token: &str) -> bool {
    let expected = format!("Bearer {token}");
    for h in req.headers() {
        if h.field
            .as_str()
            .as_str()
            .eq_ignore_ascii_case("authorization")
        {
            return constant_time_eq(h.value.as_str().as_bytes(), expected.as_bytes());
        }
    }
    false
}

/// Whether a bind address is loopback-only (`127.x`, `::1`, or `localhost`).
fn bind_is_loopback(bind: &str) -> bool {
    let host = bind
        .rsplit_once(':')
        .map_or(bind, |(host, _)| host)
        .trim_start_matches('[')
        .trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn split_url(url: &str) -> (String, String) {
    match url.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (url.to_string(), String::new()),
    }
}

fn query_param(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == key).then(|| v.to_string())
    })
}

fn json_response(status: u16, body: &str) -> Response<std::io::Cursor<Vec<u8>>> {
    let header = Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]).unwrap();
    Response::from_string(body)
        .with_status_code(status)
        .with_header(header)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn state_with(
        networks: &[&str],
    ) -> (
        AdminState,
        HashMap<String, mpsc::Receiver<TransportAction>>,
        mpsc::Receiver<Control>,
    ) {
        let mut registry = HashMap::new();
        let mut receivers = HashMap::new();
        for n in networks {
            let (tx, rx) = mpsc::channel(8);
            registry.insert(n.to_string(), tx);
            receivers.insert(n.to_string(), rx);
        }
        let (ctl_tx, ctl_rx) = mpsc::channel(8);
        let state = AdminState {
            db: DbHandle::open(":memory:").unwrap(),
            registry: Arc::new(Mutex::new(registry)),
            connected_networks: Arc::new(Mutex::new(
                networks.iter().map(|network| network.to_string()).collect(),
            )),
            control: ctl_tx,
            modules: Arc::new(Mutex::new(vec!["admin".into(), "users".into()])),
            module_admin: None,
            events: Arc::new(Mutex::new(EventLog::default())),
        };
        (state, receivers, ctl_rx)
    }

    #[test]
    fn module_control_requires_explicit_action_and_no_network_argument() {
        let (state, _rx, _ctl) = state_with(&[]);
        assert!(dispatch(&state, "module", "dice toggle")[0].contains("usage"));
        assert!(dispatch(&state, "module", "dice disable extra")[0].contains("usage"));
        assert!(dispatch(&state, "module", "dice disable")[0].contains("unavailable"));
        assert!(dispatch(&state, "module", "dice status")[0].contains("unavailable"));
        assert!(dispatch(&state, "module", "dice enable")[0].contains("unavailable"));
    }

    #[test]
    fn career_admin_requires_valid_scope_and_explicit_selection() {
        let (state, _rx, _ctl) = state_with(&["libera", "ergo"]);
        assert!(dispatch(&state, "career", "exposure")[0].contains("usage"));
        assert!(dispatch(&state, "career", "libera toggle")[0].contains("usage"));
        assert!(dispatch(&state, "career", "libera exposure")[0].contains("unavailable"));
        let (state, _rx, _ctl) = state_with(&["libera"]);
        assert!(dispatch(&state, "career", "status")[0].contains("unavailable"));
        assert!(dispatch(&state, "help", "")[0].contains("career"));
    }

    #[test]
    fn say_enqueues_privmsg_on_named_server() {
        let (state, mut rx, _ctl) = state_with(&["libera", "ergo"]);
        let out = dispatch(&state, "say", "ergo #chan hello there");
        assert!(out[0].contains("sent to #chan on ergo"), "{out:?}");
        match rx.get_mut("ergo").unwrap().try_recv().unwrap() {
            TransportAction::Privmsg { target, text } => {
                assert_eq!(target, "#chan");
                assert_eq!(text, "hello there");
            }
            other => panic!("expected privmsg, got {other:?}"),
        }
    }

    #[test]
    fn say_omits_server_when_single_network() {
        let (state, mut rx, _ctl) = state_with(&["only"]);
        let out = dispatch(&state, "say", "#room hi");
        assert!(out[0].contains("on only"), "{out:?}");
        assert!(matches!(
            rx.get_mut("only").unwrap().try_recv().unwrap(),
            TransportAction::Privmsg { .. }
        ));
    }

    #[test]
    fn say_requires_server_when_multiple() {
        let (state, _rx, _ctl) = state_with(&["a", "b"]);
        let out = dispatch(&state, "say", "#room hi");
        assert!(out[0].contains("specify a network"), "{out:?}");
    }

    #[test]
    fn wordle_requires_network_when_multiple_and_valid_arguments() {
        let (state, _rx, _ctl) = state_with(&["a", "b"]);
        let out = dispatch(&state, "wordle", "notziggy new");
        assert!(out[0].contains("specify a network"), "{out:?}");

        let (state, _rx, _ctl) = state_with(&["a"]);
        let out = dispatch(&state, "wordle", "notziggy");
        assert!(out[0].contains("usage:"), "{out:?}");
    }

    #[test]
    fn ignore_and_unignore_use_the_stable_profile() {
        let (state, _rx, _ctl) = state_with(&["libera"]);
        state
            .db
            .profile_ensure_blocking("libera", "Alice", 100)
            .unwrap();
        let profile = state
            .db
            .profile_get_blocking("libera", "Alice")
            .unwrap()
            .unwrap();

        assert!(dispatch(&state, "ignore", "libera Alice")[0].contains("ignoring Alice"));
        assert!(state
            .db
            .profile_is_ignored_blocking("libera", &profile.id)
            .unwrap());
        assert!(
            dispatch(&state, "unignore", "libera Alice")[0].contains("no longer ignoring Alice")
        );
        assert!(!state
            .db
            .profile_is_ignored_blocking("libera", &profile.id)
            .unwrap());
    }

    #[test]
    fn control_commands_signal() {
        let (state, _rx, mut ctl) = state_with(&["x"]);
        dispatch(&state, "reload", "");
        assert!(matches!(ctl.try_recv().unwrap(), Control::Reload));
        dispatch(&state, "shutdown", "");
        assert!(matches!(ctl.try_recv().unwrap(), Control::Shutdown));
    }

    #[test]
    fn status_lists_networks_and_modules() {
        let (state, _rx, _ctl) = state_with(&["libera"]);
        let out = dispatch(&state, "status", "");
        assert!(out.iter().any(|l| l.contains("libera")));
        assert!(out.iter().any(|l| l.contains("admin")));
    }

    #[test]
    fn health_reports_components_and_degrades_when_one_is_missing() {
        let (state, _rx, _ctl) = state_with(&["libera"]);
        let (status, body) = health(&state);
        assert_eq!(status, 200);
        assert_eq!(body["ok"], true);
        assert_eq!(body["networks"]["connected"], 1);
        assert_eq!(body["networks"]["names"][0], "libera");
        assert_eq!(body["modules"]["count"], 2);

        state.connected_networks.lock().unwrap().clear();
        let (status, body) = health(&state);
        assert_eq!(status, 503);
        assert_eq!(body["ok"], false);
    }

    #[test]
    fn unknown_command_is_friendly() {
        let (state, _rx, _ctl) = state_with(&["x"]);
        assert!(dispatch(&state, "frobnicate", "")[0].contains("unknown command"));
    }

    #[test]
    fn event_log_since() {
        let mut log = EventLog::default();
        log.push("a".into());
        log.push("b".into());
        let after_first = log.since(1);
        assert_eq!(after_first.len(), 1);
        assert_eq!(after_first[0].1, "b");
    }

    #[test]
    fn a_blank_token_never_enables_the_api() {
        assert_eq!(token_strength(""), TokenStrength::Empty);
        assert_eq!(token_strength("   "), TokenStrength::Empty);
        assert_eq!(token_strength("hunter2"), TokenStrength::Short);
        assert_eq!(
            token_strength("a-long-random-admin-token-value"),
            TokenStrength::Ok
        );
    }

    #[test]
    fn loopback_binds_are_recognised() {
        assert!(bind_is_loopback("127.0.0.1:9110"));
        assert!(bind_is_loopback("[::1]:9110"));
        assert!(bind_is_loopback("localhost:9110"));
        assert!(!bind_is_loopback("0.0.0.0:9110"));
        assert!(!bind_is_loopback("192.168.1.5:9110"));
    }

    #[test]
    fn in_flight_slots_are_bounded_and_released_on_drop() {
        let counter = Arc::new(AtomicUsize::new(0));
        let first = InFlight::acquire(&counter, 2).unwrap();
        let _second = InFlight::acquire(&counter, 2).unwrap();
        assert!(InFlight::acquire(&counter, 2).is_none(), "the pool is full");
        drop(first);
        assert!(
            InFlight::acquire(&counter, 2).is_some(),
            "a finished request frees its slot"
        );
    }
}
