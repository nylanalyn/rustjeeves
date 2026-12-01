//! The IRC actor: owns the `irc` client, drives connection + IRCv3 CAP/SASL negotiation, streams
//! server messages out as [`jeeves_abi::Event`]s, and executes [`TransportAction`]s.

use crate::action::{ChannelMode as OperatorChannelMode, TransportAction};
use crate::casemapping::{CaseMapping, CaseMappingRegistry};
use crate::config::ServerConfig;
use crate::log_bus::LogBus;
use anyhow::{anyhow, Context, Result};
use base64::Engine;
use futures_util::StreamExt;
use irc::client::prelude::{
    Capability, ChannelMode, Client, Command, Config, Mode, Prefix, Response,
};
use irc::proto::CapSubCommand;
use jeeves_abi::{Event, EventEnvelope, MessagePayload};
use std::collections::VecDeque;
use tokio::sync::mpsc;

mod proxy;

// Outbound rate-limit: burst of 4 messages, then 1 per 500 ms.
const RATE_BURST: f64 = 4.0;
const RATE_MS_PER_TOKEN: f64 = 500.0;
// Messages queued while rate-limited; overflow is dropped with an error log.
const MAX_PENDING: usize = 64;
// Maximum byte length for a PRIVMSG/NOTICE text after stripping control chars.
// IRC max message is 512 bytes total; 450 leaves generous room for the wire prefix.
const MAX_MSG_BYTES: usize = 450;
/// Wait before rejoining a channel that has kicked us. A kicked bot remains connected, so a
/// TCP reconnect alone would not restore it to the room.
const KICK_REJOIN_DELAY: std::time::Duration = std::time::Duration::from_secs(60);

/// Run the IRC actor until the connection ends or a fatal error occurs.
///
/// * `cfg` — connection settings.
/// * `log` — log bus for status/errors/messages.
/// * `actions` — inbound actions to execute against the connection.
/// * `events` — outbound IRC events (for the module host). May be a dropped receiver in headless
///   mode with no modules; sends are best-effort.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunExit {
    Disconnected,
    StopRequested,
}

pub async fn run(
    cfg: ServerConfig,
    log: LogBus,
    actions: &mut mpsc::Receiver<TransportAction>,
    events: mpsc::Sender<EventEnvelope>,
    casemappings: CaseMappingRegistry,
) -> Result<RunExit> {
    if cfg.host.is_empty() {
        return Err(anyhow!(
            "no IRC server configured — set one in the TUI (interactive mode) first"
        ));
    }
    // The protocol default applies independently to every new connection until 005 overrides it.
    casemappings.set(&cfg.label, CaseMapping::default());
    // Channel membership is rebuilt from the NAMES replies of this connection.
    crate::members::forget_network(&cfg.label);

    let mut irc_config = build_config(&cfg);
    log.info(
        "irc",
        format!(
            "[{}] connecting to {}:{} (tls={})",
            cfg.label, cfg.host, cfg.port, cfg.tls
        ),
    );

    // The IRC crate cannot separate the TCP destination from its TLS server name.
    // A connection-scoped loopback bridge terminates TLS using the real IRC hostname.
    let _proxy = if cfg.proxy_enabled {
        log.info(
            "irc",
            format!(
                "[{}] via TCP proxy {}:{}",
                cfg.label, cfg.proxy_host, cfg.proxy_port
            ),
        );
        Some(proxy::connect(&cfg, &mut irc_config, log.clone()).await?)
    } else {
        None
    };
    let mut client = Client::from_config(irc_config).await?;
    let mut stream = client.stream()?;
    let sender = client.sender();

    // Begin registration by requesting capabilities ourselves (so we control CAP END timing for
    // SASL). We request `account-tag` (for permission resolution) plus `sasl` when configured.
    let mut neg = Neg {
        sasl_pending: cfg.sasl_enabled(),
        retried: false,
        ended: false,
        channel_types: "#&".to_string(),
    };
    let mut caps = vec![Capability::AccountTag];
    if neg.sasl_pending {
        caps.push(Capability::Sasl);
    }
    log.info(
        "irc",
        format!(
            "[{}] negotiating caps{}",
            cfg.label,
            if neg.sasl_pending {
                " + SASL PLAIN"
            } else {
                ""
            }
        ),
    );
    sender.send_cap_req(&caps)?;
    sender.send(Command::NICK(cfg.nick.clone()))?;
    sender.send(Command::USER(
        cfg.username.clone(),
        "0".into(),
        cfg.realname.clone(),
    ))?;

    let mut pending: VecDeque<TransportAction> = VecDeque::new();
    let mut rate = RateLimiter::new(RATE_BURST, RATE_MS_PER_TOKEN);
    let mut pending_rejoins: Vec<(tokio::time::Instant, String)> = Vec::new();
    let mut rejoin_tick = tokio::time::interval(std::time::Duration::from_secs(1));
    let message_context = MessageContext {
        cfg: &cfg,
        sender: &sender,
        log: &log,
        events: &events,
        casemappings: &casemappings,
    };

    loop {
        tokio::select! {
            // Inbound actions. QUIT bypasses the rate limiter; everything else is queued or
            // sent immediately depending on token availability.
            maybe_action = actions.recv() => {
                match maybe_action {
                    Some(action) => {
                        if matches!(action, TransportAction::Quit(_)) {
                            execute(&sender, action, &log, &cfg.label);
                            // Give the writer task a brief opportunity to flush QUIT.
                            let _ = tokio::time::timeout(std::time::Duration::from_millis(100), stream.next()).await;
                            let _ = events.send(EventEnvelope {
                                server: cfg.label.clone(),
                                event: Event::Disconnected,
                            }).await;
                            return Ok(RunExit::StopRequested);
                        }
                        submit_action(
                            &sender,
                            action,
                            &mut pending,
                            &mut rate,
                            &log,
                            &cfg.label,
                        );
                    }
                    None => return Ok(RunExit::StopRequested),
                }
            }

            // Drain the pending queue when tokens are available.
            _ = tokio::time::sleep(rate.next_token_in()), if !pending.is_empty() => {
                while !pending.is_empty() {
                    if rate.try_consume() {
                        let action = pending.pop_front().unwrap();
                        execute(&sender, action, &log, &cfg.label);
                    } else {
                        break;
                    }
                }
            }

            // A KICK removes us from one channel but leaves the IRC connection alive. Rejoin
            // after a short cooling-off period instead of waiting for a full disconnect.
            _ = rejoin_tick.tick(), if !pending_rejoins.is_empty() => {
                let now = tokio::time::Instant::now();
                let mut due = Vec::new();
                pending_rejoins.retain(|(at, channel)| {
                    if *at <= now {
                        due.push(channel.clone());
                        false
                    } else {
                        true
                    }
                });
                for channel in due {
                    log.info("irc", format!("[{}] rejoining {channel} after kick", cfg.label));
                    submit_action(
                        &sender,
                        TransportAction::Join(channel),
                        &mut pending,
                        &mut rate,
                        &log,
                        &cfg.label,
                    );
                }
            }

            // Server messages.
            maybe_msg = stream.next() => {
                match maybe_msg {
                    Some(Ok(message)) => {
                        if let Some(action) =
                            handle_message(&message_context, &mut neg, &mut pending_rejoins, message).await
                        {
                            submit_action(
                                &sender,
                                action,
                                &mut pending,
                                &mut rate,
                                &log,
                                &cfg.label,
                            );
                        }
                    }
                    Some(Err(e)) => {
                        log.error("irc", format!("stream error: {e}"));
                        return Err(e.into());
                    }
                    None => {
                        log.error("irc", format!("[{}] disconnected", cfg.label));
                        return Ok(RunExit::Disconnected);
                    }
                }
            }
        }
    }
}

fn build_config(cfg: &ServerConfig) -> Config {
    let (channels, keys): (Vec<String>, std::collections::HashMap<String, String>) = {
        let mut chans = Vec::new();
        let mut keys = std::collections::HashMap::new();
        for (name, key) in &cfg.channels {
            chans.push(name.clone());
            if let Some(k) = key {
                keys.insert(name.clone(), k.clone());
            }
        }
        (chans, keys)
    };

    Config {
        nickname: Some(cfg.nick.clone()),
        username: Some(cfg.username.clone()),
        realname: Some(cfg.realname.clone()),
        server: Some(cfg.host.clone()),
        port: Some(cfg.port),
        use_tls: Some(cfg.tls),
        dangerously_accept_invalid_certs: Some(cfg.accept_invalid_certs),
        umodes: cfg.umodes.clone(),
        channels,
        channel_keys: keys,
        // Used by the crate's NickServ-message fallback (auto-IDENTIFY on end of MOTD).
        // Left as None when SASL is in use so we don't identify twice.
        nick_password: if cfg.sasl_enabled() {
            None
        } else {
            cfg.nick_password.clone()
        },
        ..Config::default()
    }
}

/// A nick or channel that is safe to put in a command's target slot: non-empty, bounded, and free
/// of whitespace, control characters, and commas (which would address several targets at once).
fn valid_target(target: &str) -> bool {
    !target.is_empty()
        && target.len() <= 100
        && !target.contains(',')
        && target
            .chars()
            .all(|ch| !ch.is_whitespace() && !ch.is_control())
}

/// A channel name for JOIN/PART. `JOIN 0` would leave every channel, so a channel prefix is required.
fn valid_channel(channel: &str) -> bool {
    valid_target(channel) && channel.starts_with(['#', '&', '+', '!'])
}

/// The target an action addresses, when it must be validated before it reaches the wire.
fn invalid_target(action: &TransportAction) -> Option<&str> {
    match action {
        TransportAction::Privmsg { target, .. } | TransportAction::Notice { target, .. } => {
            (!valid_target(target)).then_some(target.as_str())
        }
        TransportAction::Join(channel) | TransportAction::Part(channel) => {
            (!valid_channel(channel)).then_some(channel.as_str())
        }
        _ => None,
    }
}

fn execute(sender: &irc::client::Sender, action: TransportAction, log: &LogBus, label: &str) {
    if let Some(target) = invalid_target(&action) {
        log.error(
            "irc",
            format!("[{label}] refused action with an invalid target {target:?}"),
        );
        return;
    }
    let result = match &action {
        TransportAction::Privmsg { target, text } => {
            let clean = sanitize_outbound(text, log, label);
            sender.send_privmsg(target.as_str(), clean.as_str())
        }
        TransportAction::Notice { target, text } => {
            let clean = sanitize_outbound(text, log, label);
            sender.send_notice(target.as_str(), clean.as_str())
        }
        TransportAction::Join(chan) => sender.send_join(chan),
        TransportAction::Part(chan) => sender.send_part(chan),
        TransportAction::ChannelMode {
            channel,
            mode,
            adding,
            target,
        } => {
            let mode = match mode {
                OperatorChannelMode::Ban => ChannelMode::Ban,
                OperatorChannelMode::Op => ChannelMode::Oper,
                OperatorChannelMode::Halfop => ChannelMode::Halfop,
                OperatorChannelMode::Voice => ChannelMode::Voice,
            };
            let change = if *adding {
                Mode::plus(mode, Some(target))
            } else {
                Mode::minus(mode, Some(target))
            };
            sender.send_mode(channel, &[change])
        }
        TransportAction::Kick {
            channel,
            nick,
            reason,
        } => sender.send_kick(channel, nick, reason),
        TransportAction::Topic { channel, topic } => sender.send_topic(channel, topic),
        TransportAction::Quit(msg) => sender.send_quit(msg.clone().unwrap_or_default()),
    };
    if let Err(e) = result {
        log.error(
            "irc",
            format!("[{label}] failed to execute {action:?}: {e}"),
        );
    }
}

fn submit_action(
    sender: &irc::client::Sender,
    action: TransportAction,
    pending: &mut VecDeque<TransportAction>,
    rate: &mut RateLimiter,
    log: &LogBus,
    label: &str,
) {
    let lines = split_action(action);
    if lines.len() > 1 {
        log.debug(
            "irc",
            format!(
                "[{label}] split long outbound message into {count} lines",
                count = lines.len()
            ),
        );
    }
    for action in lines {
        // Once anything is queued, preserve FIFO order instead of allowing a newer action to
        // consume a freshly-refilled token ahead of it.
        if pending.is_empty() && rate.try_consume() {
            execute(sender, action, log, label);
        } else if pending.len() < MAX_PENDING {
            pending.push_back(action);
        } else {
            log.error(
                "irc",
                format!("[{label}] outbound queue full; message dropped"),
            );
        }
    }
}

struct MessageContext<'a> {
    cfg: &'a ServerConfig,
    sender: &'a irc::client::Sender,
    log: &'a LogBus,
    events: &'a mpsc::Sender<EventEnvelope>,
    casemappings: &'a CaseMappingRegistry,
}

async fn handle_message(
    context: &MessageContext<'_>,
    neg: &mut Neg,
    pending_rejoins: &mut Vec<(tokio::time::Instant, String)>,
    message: irc::proto::Message,
) -> Option<TransportAction> {
    let cfg = context.cfg;
    let sender = context.sender;
    let log = context.log;
    let events = context.events;
    let casemappings = context.casemappings;
    let (nick, user, host) = match &message.prefix {
        Some(Prefix::Nickname(n, u, h)) => (n.clone(), u.clone(), h.clone()),
        _ => (String::new(), String::new(), String::new()),
    };
    let fold = |value: &str| casemappings.fold(&cfg.label, value);
    match &message.command {
        // --- Capability negotiation ---
        // The acked capability list can land in either CAP field depending on whether it was sent
        // as a trailing (":sasl") parameter, so check both.
        Command::CAP(_, CapSubCommand::ACK, mid, trailing) => {
            if neg.sasl_pending && cap_acks_sasl(mid, trailing) {
                // Caps acked and we need SASL: begin it. CAP END happens after SASL completes.
                if let Err(e) = sender.send_sasl_plain() {
                    log.error("irc", format!("send AUTHENTICATE PLAIN failed: {e}"));
                }
            } else if !neg.sasl_pending {
                // Caps acked and there is no SASL to do — finish negotiation.
                end_caps(neg, sender);
            }
        }
        Command::CAP(_, CapSubCommand::NAK, _, _) => {
            if neg.sasl_pending && !neg.retried {
                // The combined REQ (account-tag + sasl) was rejected (likely account-tag
                // unsupported). Retry SASL alone so authentication still happens.
                neg.retried = true;
                log.debug(
                    "irc",
                    format!("[{}] cap REQ rejected; retrying SASL alone", cfg.label),
                );
                let _ = sender.send_cap_req(&[Capability::Sasl]);
            } else {
                neg.sasl_pending = false;
                end_caps(neg, sender);
            }
        }
        Command::AUTHENTICATE(data) if neg.sasl_pending => {
            if data == "+" {
                match sasl_plain_payload(cfg) {
                    Some(payload) => {
                        if let Err(e) = sender.send_sasl(payload) {
                            log.error("irc", format!("send SASL payload failed: {e}"));
                        }
                    }
                    None => log.error("irc", "SASL enabled but credentials missing"),
                }
            }
        }
        Command::Response(Response::RPL_SASLSUCCESS, _)
        | Command::Response(Response::RPL_LOGGEDIN, _) => {
            if neg.sasl_pending {
                log.info(
                    "irc",
                    format!("[{}] SASL authentication succeeded", cfg.label),
                );
                neg.sasl_pending = false;
                end_caps(neg, sender);
            }
        }
        Command::Response(Response::ERR_SASLFAIL, _) => {
            log.error(
                "irc",
                format!(
                    "[{}] SASL authentication failed; registering anyway",
                    cfg.label
                ),
            );
            neg.sasl_pending = false;
            end_caps(neg, sender);
        }

        // --- Server features ---
        Command::Response(Response::RPL_ISUPPORT, parameters) => {
            if let Some(value) = isupport_value(parameters, "CASEMAPPING") {
                match CaseMapping::parse(value) {
                    Some(mapping) => {
                        casemappings.set(&cfg.label, mapping);
                        log.info(
                            "irc",
                            format!("[{}] nickname casemapping: {}", cfg.label, mapping.name()),
                        );
                    }
                    None => log.error(
                        "irc",
                        format!(
                            "[{}] unsupported CASEMAPPING={value}; retaining {}",
                            cfg.label,
                            casemappings.get(&cfg.label).name()
                        ),
                    ),
                }
            }
            if let Some(value) = isupport_value(parameters, "CHANTYPES") {
                if value.is_empty() {
                    log.error(
                        "irc",
                        format!(
                            "[{}] empty CHANTYPES; retaining {}",
                            cfg.label, neg.channel_types
                        ),
                    );
                } else {
                    neg.channel_types = value.to_string();
                    log.info(
                        "irc",
                        format!("[{}] channel types: {}", cfg.label, neg.channel_types),
                    );
                }
            }
        }

        // --- Registration complete ---
        Command::Response(Response::RPL_WELCOME, _) => {
            log.info("irc", format!("[{}] registered with server", cfg.label));
            emit(events, &cfg.label, Event::Connected).await;
        }

        // --- Channel lifecycle (the crate auto-joins configured channels) ---
        Command::Response(Response::RPL_NAMREPLY, parameters) => {
            // [me, symbol, channel, "nick1 @nick2 +nick3"]
            if let [.., channel, names] = parameters.as_slice() {
                for entry in names.split_whitespace() {
                    crate::members::add(
                        &cfg.label,
                        channel,
                        crate::members::strip_prefixes(entry),
                        fold,
                    );
                }
            }
        }
        Command::QUIT(_) => crate::members::quit(&cfg.label, &nick, fold),
        Command::JOIN(chan, account, _) => {
            crate::members::add(&cfg.label, chan, &nick, fold);
            if casemappings.get(&cfg.label).equivalent(&nick, &cfg.nick) {
                log.info("irc", format!("[{}] joined {chan}", cfg.label));
                emit(
                    events,
                    &cfg.label,
                    Event::Joined {
                        channel: chan.clone(),
                    },
                )
                .await;
            } else {
                emit(
                    events,
                    &cfg.label,
                    Event::UserJoined {
                        channel: chan.clone(),
                        nick: nick.clone(),
                        account: account.clone().filter(|account| account != "*"),
                    },
                )
                .await;
            }
        }
        Command::PART(chan, _) => {
            crate::members::remove(&cfg.label, chan, &nick, fold);
            if casemappings.get(&cfg.label).equivalent(&nick, &cfg.nick) {
                crate::members::forget_channel(&cfg.label, chan, fold);
                emit(
                    events,
                    &cfg.label,
                    Event::Parted {
                        channel: chan.clone(),
                    },
                )
                .await;
            }
        }
        Command::KICK(channel, kicked, _) => {
            crate::members::remove(&cfg.label, channel, kicked, fold);
            if casemappings.get(&cfg.label).equivalent(kicked, &cfg.nick) {
                crate::members::forget_channel(&cfg.label, channel, fold);
                log.info(
                    "irc",
                    format!(
                        "[{}] kicked from {channel}; rejoining in {}s",
                        cfg.label,
                        KICK_REJOIN_DELAY.as_secs()
                    ),
                );
                emit(
                    events,
                    &cfg.label,
                    Event::Parted {
                        channel: channel.clone(),
                    },
                )
                .await;
                // A second KICK for the same channel replaces rather than multiplies retries.
                pending_rejoins.retain(|(_, queued)| {
                    !casemappings.get(&cfg.label).equivalent(queued, channel)
                });
                pending_rejoins.push((
                    tokio::time::Instant::now() + KICK_REJOIN_DELAY,
                    channel.clone(),
                ));
            }
        }
        Command::NICK(new_nick) => {
            let account = message
                .tags
                .as_ref()
                .and_then(|tags| tags.iter().find(|t| t.0 == "account"))
                .and_then(|t| t.1.clone())
                .filter(|a| !a.is_empty() && a != "*");
            if !nick.is_empty() {
                crate::members::rename(&cfg.label, &nick, new_nick, fold);
                emit(
                    events,
                    &cfg.label,
                    Event::NickChanged {
                        old_nick: nick,
                        new_nick: new_nick.clone(),
                        account,
                    },
                )
                .await;
            }
        }

        // --- Messages ---
        Command::PRIVMSG(target, text) => {
            // Intercept CTCP before forwarding to modules; a `/me` action goes on as a message.
            let (text, is_action) = match inbound_text(text) {
                Ok(inbound) => inbound,
                Err(ctcp) => return handle_ctcp(&nick, &ctcp, &cfg.label, log),
            };
            let is_private = !is_channel(target, &neg.channel_types);
            if is_action {
                log.message("irc", format!("[{}] * {nick} [{target}] {text}", cfg.label));
            } else {
                log.message("irc", format!("[{}] <{nick}> [{target}] {text}", cfg.label));
            }
            let payload = MessagePayload {
                user_id: String::new(),
                display: nick.clone(),
                nick,
                user,
                host,
                target: target.clone(),
                text,
                is_private,
                tags: message
                    .tags
                    .as_ref()
                    .map(|tags| tags.iter().map(|t| (t.0.clone(), t.1.clone())).collect())
                    .unwrap_or_default(),
                role: None,
                honorific: String::new(),
                is_action,
            };
            emit(events, &cfg.label, Event::Message(payload)).await;
        }

        // --- Everything else: forward as raw, log at debug ---
        other => {
            let rendered = message.to_string();
            let rendered = rendered.trim();
            log.debug("irc", format!("[{}] {rendered}", cfg.label));
            emit(
                events,
                &cfg.label,
                Event::Raw {
                    command: format!("{other:?}"),
                    args: vec![rendered.to_string()],
                },
            )
            .await;
        }
    }
    None
}

async fn emit(events: &mpsc::Sender<EventEnvelope>, server: &str, event: Event) {
    let _ = events
        .send(EventEnvelope {
            server: server.to_string(),
            event,
        })
        .await;
}

/// Capability-negotiation state for one connection.
struct Neg {
    /// We still intend to authenticate via SASL.
    sasl_pending: bool,
    /// We already retried the CAP REQ with SASL alone (after a combined-REQ NAK).
    retried: bool,
    /// CAP END has been sent.
    ended: bool,
    /// Channel-prefix characters advertised through RPL_ISUPPORT.
    channel_types: String,
}

/// Send `CAP END` exactly once to finish negotiation and let registration proceed.
fn end_caps(neg: &mut Neg, sender: &irc::client::Sender) {
    if !neg.ended {
        neg.ended = true;
        let _ = sender.send(Command::CAP(None, CapSubCommand::END, None, None));
    }
}

/// base64( authzid \0 authcid \0 passwd ) for SASL PLAIN. authzid is left empty.
fn sasl_plain_payload(cfg: &ServerConfig) -> Option<String> {
    let account = cfg.sasl_account.as_ref()?;
    let password = cfg.sasl_password.as_ref()?;
    let raw = format!("\0{account}\0{password}");
    Some(base64::engine::general_purpose::STANDARD.encode(raw.as_bytes()))
}

fn is_channel(target: &str, channel_types: &str) -> bool {
    target
        .chars()
        .next()
        .is_some_and(|prefix| channel_types.contains(prefix))
}

/// Whether a `CAP ... ACK` acknowledges the `sasl` capability. The acked capability list can land
/// in either CAP parameter field depending on whether the server sent it as a trailing (`:sasl`)
/// parameter, so check both. (Regression guard: ergo sends it in the middle field.)
fn cap_acks_sasl(mid: &Option<String>, trailing: &Option<String>) -> bool {
    mid.as_deref().unwrap_or("").contains("sasl")
        || trailing.as_deref().unwrap_or("").contains("sasl")
}

fn isupport_value<'a>(parameters: &'a [String], key: &str) -> Option<&'a str> {
    parameters.iter().find_map(|parameter| {
        let (candidate, value) = parameter.split_once('=')?;
        candidate.eq_ignore_ascii_case(key).then_some(value)
    })
}

// ---------------------------------------------------------------------------
// Token-bucket rate limiter
// ---------------------------------------------------------------------------

struct RateLimiter {
    tokens: f64,
    burst: f64,
    ms_per_token: f64,
    last: std::time::Instant,
}

impl RateLimiter {
    fn new(burst: f64, ms_per_token: f64) -> Self {
        Self {
            tokens: burst,
            burst,
            ms_per_token,
            last: std::time::Instant::now(),
        }
    }

    fn refill(&mut self) {
        let now = std::time::Instant::now();
        let elapsed_ms = now.duration_since(self.last).as_secs_f64() * 1000.0;
        self.last = now;
        self.tokens = (self.tokens + elapsed_ms / self.ms_per_token).min(self.burst);
    }

    fn try_consume(&mut self) -> bool {
        self.refill();
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    /// How long until we have at least one token.
    fn next_token_in(&mut self) -> std::time::Duration {
        self.refill();
        if self.tokens >= 1.0 {
            std::time::Duration::ZERO
        } else {
            let ms_needed = (1.0 - self.tokens) * self.ms_per_token;
            std::time::Duration::from_millis(ms_needed.ceil() as u64)
        }
    }
}

// ---------------------------------------------------------------------------
// Output sanitisation and splitting
// ---------------------------------------------------------------------------

/// Strip CR/LF and hard-truncate to at most [`MAX_MSG_BYTES`] bytes at a UTF-8 boundary. The
/// last-resort backstop; ordinary outbound text goes through [`split_outbound`] instead.
fn sanitize_outbound(text: &str, log: &LogBus, label: &str) -> String {
    let clean: String = text.chars().filter(|&c| c != '\r' && c != '\n').collect();
    if clean.len() <= MAX_MSG_BYTES {
        return clean;
    }
    let mut end = MAX_MSG_BYTES;
    while !clean.is_char_boundary(end) {
        end -= 1;
    }
    log.error(
        "irc",
        format!("[{label}] outbound message truncated to {end} bytes"),
    );
    clean[..end].to_string()
}

/// Strip CR/LF and split into at-most-[`MAX_MSG_BYTES`]-byte chunks so an over-long message is
/// sent as several lines instead of being cut off. Breaks at the last whitespace inside each
/// window (falling back to a hard cut for a single word longer than the limit) and always at
/// UTF-8 boundaries. Text within the limit passes through as one chunk.
fn split_outbound(text: &str) -> Vec<String> {
    let clean: String = text.chars().filter(|&c| c != '\r' && c != '\n').collect();
    if clean.len() <= MAX_MSG_BYTES {
        return vec![clean];
    }
    let mut chunks: Vec<String> = Vec::new();
    let mut start = 0;
    while start < clean.len() {
        let rest = &clean[start..];
        if rest.len() <= MAX_MSG_BYTES {
            chunks.push(rest.to_string());
            break;
        }
        // Byte cut within the window, backed off to a character boundary.
        let mut end = MAX_MSG_BYTES;
        while !clean.is_char_boundary(start + end) {
            end -= 1;
        }
        // Prefer a whitespace break so words aren't severed mid-word.
        if let Some(space) = rest[..end].rfind(char::is_whitespace) {
            if space > 0 {
                end = space;
            }
        }
        let chunk = rest[..end].trim_end().to_string();
        if !chunk.is_empty() {
            chunks.push(chunk);
        }
        start += end;
        // Step over the whitespace at the break so the next chunk starts on a word.
        while start < clean.len() && clean.as_bytes()[start].is_ascii_whitespace() {
            start += 1;
        }
    }
    chunks
}

/// Expand a Privmsg/Notice whose text exceeds the wire limit into several single-line actions so
/// each line is rate-limited and queued on its own. Other actions pass through unchanged.
fn split_action(action: TransportAction) -> Vec<TransportAction> {
    match action {
        TransportAction::Privmsg { target, text } => split_outbound(&text)
            .into_iter()
            .map(|chunk| TransportAction::Privmsg {
                target: target.clone(),
                text: chunk,
            })
            .collect(),
        TransportAction::Notice { target, text } => split_outbound(&text)
            .into_iter()
            .map(|chunk| TransportAction::Notice {
                target: target.clone(),
                text: chunk,
            })
            .collect(),
        other => vec![other],
    }
}

// ---------------------------------------------------------------------------
// CTCP
// ---------------------------------------------------------------------------

/// Extract the CTCP payload from `\x01COMMAND[ args]\x01`, or return `None`.
fn parse_ctcp(text: &str) -> Option<String> {
    let inner = text.strip_prefix('\x01')?.strip_suffix('\x01')?;
    Some(inner.to_string())
}

/// A PRIVMSG's text for modules and whether it was a `/me` action, or `Err` with any other CTCP
/// payload (which the bot answers itself or ignores).
fn inbound_text(text: &str) -> Result<(String, bool), String> {
    match parse_ctcp(text) {
        Some(ctcp) => match ctcp.strip_prefix("ACTION ") {
            Some(action) if !action.trim().is_empty() => Ok((action.to_string(), true)),
            _ => Err(ctcp),
        },
        None => Ok((text.to_string(), false)),
    }
}

/// Handle a decoded CTCP payload: reply to VERSION and PING; silently ignore others.
fn handle_ctcp(nick: &str, ctcp: &str, label: &str, log: &LogBus) -> Option<TransportAction> {
    let (cmd, param) = ctcp.split_once(' ').unwrap_or((ctcp, ""));
    let text = match cmd {
        "VERSION" => Some("\x01VERSION rustjeeves 0.1\x01".to_string()),
        "PING" => Some(format!("\x01PING {param}\x01")),
        other => {
            log.debug(
                "irc",
                format!("[{label}] CTCP {other} from {nick} (ignored)"),
            );
            None
        }
    }?;
    Some(TransportAction::Notice {
        target: nick.to_string(),
        text,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        cap_acks_sasl, handle_ctcp, is_channel, isupport_value, parse_ctcp, sanitize_outbound,
        split_action, split_outbound, MAX_MSG_BYTES,
    };
    use crate::action::TransportAction;
    use crate::log_bus::LogBus;

    pub(super) fn dummy_log() -> LogBus {
        LogBus::new(16)
    }

    #[test]
    fn detects_sasl_ack_in_either_cap_field() {
        assert!(cap_acks_sasl(&Some("sasl".into()), &None));
        assert!(cap_acks_sasl(&None, &Some("sasl".into())));
        assert!(cap_acks_sasl(&None, &Some("sasl message-tags".into())));
        assert!(!cap_acks_sasl(&Some("message-tags".into()), &None));
        assert!(!cap_acks_sasl(&None, &None));
    }

    #[test]
    fn extracts_casemapping_from_isupport_parameters() {
        let parameters = vec![
            "Jeeves".into(),
            "CHANTYPES=#&".into(),
            "CASEMAPPING=strict-rfc1459".into(),
            "are supported by this server".into(),
        ];
        assert_eq!(
            isupport_value(&parameters, "CASEMAPPING"),
            Some("strict-rfc1459")
        );
    }

    #[test]
    fn channel_detection_uses_negotiated_prefixes() {
        assert!(is_channel("#rust", "#&"));
        assert!(is_channel("!safe", "!+#"));
        assert!(!is_channel("!safe", "#&"));
        assert!(!is_channel("Jeeves", "#&"));
    }

    #[test]
    fn parse_ctcp_extracts_payload() {
        assert_eq!(parse_ctcp("\x01VERSION\x01").as_deref(), Some("VERSION"));
        assert_eq!(
            parse_ctcp("\x01PING 12345\x01").as_deref(),
            Some("PING 12345")
        );
        assert!(parse_ctcp("hello").is_none());
        assert!(parse_ctcp("\x01noeol").is_none());
    }

    #[test]
    fn me_actions_reach_modules_and_other_ctcp_does_not() {
        use super::inbound_text;
        assert_eq!(
            inbound_text("\x01ACTION waves\x01"),
            Ok(("waves".to_string(), true))
        );
        assert_eq!(inbound_text("hello"), Ok(("hello".to_string(), false)));
        assert_eq!(inbound_text("\x01VERSION\x01"), Err("VERSION".to_string()));
        assert_eq!(inbound_text("\x01ACTION \x01"), Err("ACTION ".to_string()));
    }

    #[test]
    fn ctcp_reply_is_returned_as_a_rate_limited_action() {
        let log = dummy_log();
        let action = handle_ctcp("alice", "PING 12345", "test", &log).unwrap();
        assert!(matches!(
            action,
            TransportAction::Notice { target, text }
                if target == "alice" && text == "\x01PING 12345\x01"
        ));
        assert!(handle_ctcp("alice", "TIME", "test", &log).is_none());
    }

    #[test]
    fn targets_are_validated_before_reaching_the_wire() {
        use super::invalid_target;
        let msg = |target: &str| TransportAction::Privmsg {
            target: target.into(),
            text: "hi".into(),
        };
        assert!(invalid_target(&msg("#chan")).is_none());
        assert!(invalid_target(&msg("Alice")).is_none());
        for bad in ["", "#a,#b", "a b", "#chan\r\nQUIT", "\u{1}x"] {
            assert!(invalid_target(&msg(bad)).is_some(), "{bad:?} accepted");
        }
        assert!(invalid_target(&TransportAction::Join("#games".into())).is_none());
        assert!(
            invalid_target(&TransportAction::Join("0".into())).is_some(),
            "JOIN 0 parts all"
        );
        assert!(invalid_target(&TransportAction::Part("Alice".into())).is_some());
    }

    #[test]
    fn sanitize_outbound_strips_crlf() {
        let log = dummy_log();
        assert_eq!(
            sanitize_outbound("hello\r\nworld", &log, "test"),
            "helloworld"
        );
    }

    #[test]
    fn sanitize_outbound_truncates_long_message() {
        let log = dummy_log();
        let long = "a".repeat(MAX_MSG_BYTES + 100);
        let out = sanitize_outbound(&long, &log, "test");
        assert_eq!(out.len(), MAX_MSG_BYTES);
    }

    #[test]
    fn sanitize_outbound_truncates_at_utf8_boundary() {
        let log = dummy_log();
        // Each '€' is 3 bytes; build a string where a naive byte-cut would land mid-char.
        let s = "€".repeat(160); // 480 bytes > 450
        let out = sanitize_outbound(&s, &log, "test");
        assert!(out.len() <= MAX_MSG_BYTES);
        // Must be valid UTF-8 (String::from_utf8 would panic on invalid).
        assert!(std::str::from_utf8(out.as_bytes()).is_ok());
    }

    #[test]
    fn split_outbound_keeps_short_text_as_one_chunk_and_strips_crlf() {
        assert_eq!(split_outbound("hello world"), vec!["hello world"]);
        // Empty input still yields one (empty) chunk, matching the old always-send behaviour.
        assert_eq!(split_outbound(""), vec![""]);
        assert_eq!(split_outbound("hello\r\nworld"), vec!["helloworld"]);
    }

    #[test]
    fn split_outbound_breaks_long_text_into_bounded_word_aligned_chunks() {
        let text = format!("{} end", "alpha ".repeat(120)); // ~720 bytes of words
        let chunks = split_outbound(&text);
        assert!(chunks.len() > 1);
        for chunk in &chunks {
            assert!(chunk.len() <= MAX_MSG_BYTES);
        }
        // Every word survives the trip across the lines.
        let rejoined = chunks.join(" ");
        assert_eq!(
            text.split_whitespace().collect::<Vec<_>>(),
            rejoined.split_whitespace().collect::<Vec<_>>()
        );
        // With whitespace present, no chunk severs a word: each ends on "alpha" or "end".
        for chunk in &chunks {
            assert!(chunk.ends_with("alpha") || chunk.ends_with("end"));
        }
    }

    #[test]
    fn split_outbound_handles_multibyte_and_giant_words() {
        // 160 '€' is 480 bytes: two chunks, valid UTF-8, no character severed.
        let chunks = split_outbound(&"€".repeat(160));
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks.iter().map(|c| c.chars().count()).sum::<usize>(), 160);
        for chunk in &chunks {
            assert!(chunk.len() <= MAX_MSG_BYTES);
            assert!(std::str::from_utf8(chunk.as_bytes()).is_ok());
        }

        // A single 1000-byte word has no whitespace to break on: hard-cut but never lost.
        let chunks = split_outbound(&"x".repeat(1000));
        assert_eq!(chunks.iter().map(|c| c.len()).sum::<usize>(), 1000);
        assert!(chunks.len() >= 3);
        for chunk in &chunks {
            assert!(chunk.len() <= MAX_MSG_BYTES);
        }
    }

    #[test]
    fn split_action_expands_long_messages_and_passes_everything_else_through() {
        let actions = split_action(TransportAction::Privmsg {
            target: "#chat".into(),
            text: "w ".repeat(600), // 1200 bytes → several lines
        });
        assert!(actions.len() >= 3);
        assert!(actions
            .iter()
            .all(|a| matches!(a, TransportAction::Privmsg { target, .. } if target == "#chat")));

        let short = split_action(TransportAction::Notice {
            target: "#chat".into(),
            text: "hi".into(),
        });
        assert_eq!(short.len(), 1);

        assert_eq!(split_action(TransportAction::Join("#chat".into())).len(), 1);
        assert_eq!(
            split_action(TransportAction::Quit(Some("bye".into()))).len(),
            1
        );
    }

    #[tokio::test]
    async fn quit_action_writes_quit_before_connection_closes() {
        use crate::casemapping::CaseMappingRegistry;
        use crate::config::ServerConfig;
        use tokio::io::AsyncReadExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let cfg = ServerConfig {
            id: 0,
            label: "test".into(),
            enabled: true,
            kind: crate::config::ConnectionKind::Irc,
            fluxer: None,
            host: "127.0.0.1".into(),
            port,
            tls: false,
            proxy_enabled: false,
            proxy_host: String::new(),
            proxy_port: 6697,
            nick: "jeeves".into(),
            username: "jeeves".into(),
            realname: "rustjeeves".into(),
            sasl_account: None,
            sasl_password: None,
            nick_password: None,
            channels: Vec::new(),
            accept_invalid_certs: false,
            umodes: None,
        };

        let (action_tx, mut action_rx) = tokio::sync::mpsc::channel::<TransportAction>(8);
        let (event_tx, _event_rx) = tokio::sync::mpsc::channel::<super::EventEnvelope>(16);
        let log = dummy_log();
        let casemappings = CaseMappingRegistry::default();

        let actor = tokio::spawn(async move {
            super::run(cfg, log, &mut action_rx, event_tx, casemappings).await
        });

        // Accept the loopback connection so the actor is connected and entering its select loop
        // when the quit is requested below.
        let (mut sock, _addr) = listener.accept().await.unwrap();

        action_tx
            .send(TransportAction::Quit(Some("orderly departure".into())))
            .await
            .unwrap();

        // Read every wire byte the actor writes until it closes the connection. The QUIT frame
        // must reach the peer before EOF; the previous sleep-based flush never polled the
        // ClientStream, so the peer observed a bare disconnect.
        let mut buf = Vec::new();
        let read = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            sock.read_to_end(&mut buf),
        )
        .await;
        assert!(
            read.is_ok(),
            "peer read timed out waiting for connection close"
        );
        let text = String::from_utf8(buf).expect("wire bytes must be UTF-8");
        assert!(
            text.contains("QUIT :orderly departure\r\n"),
            "missing QUIT frame in wire bytes: {text:?}"
        );

        let exit = actor.await.unwrap().unwrap();
        assert_eq!(exit, super::RunExit::StopRequested);
    }
}
